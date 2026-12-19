//! Local Git runs with a deadline and an output limit (#843): a status on a
//! huge work tree (a home folder over WSL's `/mnt/c`) may never end or may
//! print more than fits in memory. Unlike `Command::output`, a run that
//! can't start or whose output is too large is an error, never a panic, and
//! a stopped run takes what it started with it.

use std::io::Read as _;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Why a bounded run has no result ([`capture`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stop {
    /// It couldn't start, be read or be waited for, or a signal ended it.
    Failed,
    /// It, or a descendant still holding its output, ran past the deadline.
    Deadline,
    /// It printed more than the limit.
    OverLimit,
}

/// `command`'s exit code and stdout when it ended within `timeout` and
/// printed at most `limit` bytes. Otherwise it is killed with everything it
/// started (its process group on Unix, its job on Windows).
pub(super) fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> Result<(i32, Vec<u8>), Stop> {
    let deadline = Instant::now() + timeout;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        use windows::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        command.creation_flags((CREATE_NO_WINDOW | CREATE_SUSPENDED).0);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Stop::Failed)?;
    // Dropping the job ends any descendant left once the command is done.
    #[cfg(windows)]
    let result = pi_rpc::child_job(&child)
        .map_err(|_| Stop::Failed)
        .and_then(|_job| {
            resume(&child).ok_or(Stop::Failed)?;
            collect(&mut child, deadline, limit)
        });
    #[cfg(unix)]
    let result = collect(&mut child, deadline, limit);
    let (code, bytes) = result.inspect_err(|_| pi_rpc::kill_tree(&mut child))?;
    // The leader is not reaped yet, so its pid and process group are still
    // ours: one a signal ended takes what it started with it.
    let Some(code) = code else {
        pi_rpc::kill_tree(&mut child);
        return Err(Stop::Failed);
    };
    child.wait().map_err(|_| Stop::Failed)?;
    Ok((code, bytes))
}

/// Its output once it and the leader have ended, with the leader's exit
/// code (`None` when a signal ended it). On Unix the leader is left
/// unreaped for [`capture`] to reap.
fn collect(
    child: &mut Child,
    deadline: Instant,
    limit: usize,
) -> Result<(Option<i32>, Vec<u8>), Stop> {
    // Don't reap the leader until EOF: a descendant can inherit the pipe,
    // and the process group must still be ours if that read times out.
    let stdout = child.stdout.take().ok_or(Stop::Failed)?;
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let mut bytes = Vec::new();
            // One byte past the limit tells "over" from "exactly at it";
            // reading stops there, so the command gets a broken pipe.
            let read = stdout.take(limit as u64 + 1).read_to_end(&mut bytes);
            let _ = tx.send(match read {
                Ok(_) if bytes.len() <= limit => Ok(bytes),
                Ok(_) => Err(Stop::OverLimit),
                Err(_) => Err(Stop::Failed),
            });
        })
        .map_err(|_| Stop::Failed)?;
    let left = deadline
        .checked_duration_since(Instant::now())
        .ok_or(Stop::Deadline)?;
    let bytes = match rx.recv_timeout(left) {
        Ok(read) => read?,
        Err(RecvTimeoutError::Timeout) => return Err(Stop::Deadline),
        Err(RecvTimeoutError::Disconnected) => return Err(Stop::Failed),
    };
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .ok_or(Stop::Deadline)?;
        if let Some(code) = ended(child)? {
            return Ok((code, bytes));
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

/// `None` while the leader runs; once it ended, its exit code (`None` when
/// a signal ended it). It is left a zombie, so its pid isn't reused yet.
#[cfg(unix)]
fn ended(child: &Child) -> Result<Option<Option<i32>>, Stop> {
    let pid = libc::id_t::try_from(child.id()).map_err(|_| Stop::Failed)?;
    // SAFETY: an all-zero siginfo_t is valid, and stays so (si_pid 0) when
    // WNOHANG finds the leader still running.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let options = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: info is a valid out-parameter for the call.
    if unsafe { libc::waitid(libc::P_PID, pid, &mut info, options) } != 0 {
        return Err(Stop::Failed);
    }
    // SAFETY: waitid filled info for a child's state change, or left it zero.
    let (from, status) = unsafe { (info.si_pid(), info.si_status()) };
    Ok((from != 0).then_some((info.si_code == libc::CLD_EXITED).then_some(status)))
}

/// `None` while the leader runs; once it ended, its exit code. A Windows
/// handle keeps its pid from reuse, so it is reaped here.
#[cfg(windows)]
fn ended(child: &mut Child) -> Result<Option<Option<i32>>, Stop> {
    let status = child.try_wait().map_err(|_| Stop::Failed)?;
    Ok(status.map(|status| status.code()))
}

/// `Command` keeps the process handle but closes the initial thread handle.
/// Find that thread while the process is still suspended, now in its job.
#[cfg(windows)]
fn resume(child: &Child) -> Option<()> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::Threading::{
        GetProcessIdOfThread, OpenThread, ResumeThread, THREAD_QUERY_LIMITED_INFORMATION,
        THREAD_SUSPEND_RESUME,
    };

    let mut entry = THREADENTRY32 {
        dwSize: size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    // SAFETY: entry advertises its actual size; both handles are closed
    // after their last use, including on enumeration or resume failure.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).ok()?;
        let mut found = Thread32First(snapshot, &mut entry).is_ok();
        while found && entry.th32OwnerProcessID != child.id() {
            found = Thread32Next(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
        if !found {
            return None;
        }
        let access = THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION;
        let thread = OpenThread(access, false, entry.th32ThreadID).ok()?;
        let resumed = GetProcessIdOfThread(thread) == child.id() && ResumeThread(thread) == 1;
        let _ = CloseHandle(thread);
        resumed.then_some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(windows: &str, unix: &str) -> Command {
        if cfg!(windows) {
            let mut cmd = pi_rpc::command("cmd");
            cmd.args(["/d", "/c", windows]);
            cmd
        } else {
            let mut cmd = pi_rpc::command("sh");
            cmd.args(["-c", unix]);
            cmd
        }
    }

    #[test]
    fn accepts_exact_limit_and_preserves_exit_code() {
        let mut cmd = shell("echo hello", "printf 'hello\\r\\n'");
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(5), 7),
            Ok((0, b"hello\r\n".to_vec()))
        );
        let mut cmd = shell("exit /b 1", "exit 1");
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(5), 7),
            Ok((1, Vec::new()))
        );
    }

    /// Over the limit is told from a failure, even when the command then
    /// fails: the diff viewer says the patch is too large, not that git
    /// failed.
    #[test]
    fn overflow_rejects_the_entire_output() {
        let mut cmd = shell("echo hello", "printf 'hello\\r\\n'");
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(5), 6),
            Err(Stop::OverLimit)
        );
        let mut cmd = shell("echo hello& exit /b 1", "printf 'hello\\r\\n'; exit 1");
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(5), 6),
            Err(Stop::OverLimit)
        );
    }

    #[test]
    fn endless_output_is_stopped_at_the_limit_not_the_deadline() {
        let mut cmd = shell("for /l %i in () do @echo 843", "yes 843");
        let start = Instant::now();
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(30), 4096),
            Err(Stop::OverLimit)
        );
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn a_command_that_cannot_start_failed() {
        let mut cmd = pi_rpc::command("gentle-shell-no-such-program-843");
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(5), 1024),
            Err(Stop::Failed)
        );
    }

    #[test]
    fn deadline_includes_waiting_for_descendants_holding_stdout() {
        let mut cmd = shell("start /b ping -n 6 127.0.0.1", "sleep 5 &");
        let start = Instant::now();
        assert_eq!(
            capture(&mut cmd, Duration::from_millis(500), 4096),
            Err(Stop::Deadline)
        );
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[cfg(unix)]
    #[test]
    fn a_run_past_its_deadline_is_killed_with_what_it_started() {
        let pids = std::env::temp_dir().join(format!(
            "gs-git-bounded-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // The shell and a child of its own, as git under wsl.exe would be.
        let script = format!("sleep 30 & echo $$ $! > '{}'; wait", pids.display());
        let mut cmd = shell("", &script);
        let start = Instant::now();
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(2), 1024),
            Err(Stop::Deadline)
        );
        assert!(start.elapsed() < Duration::from_secs(10));
        let written = std::fs::read_to_string(&pids).unwrap();
        let _ = std::fs::remove_file(&pids);
        let written: Vec<&str> = written.split_whitespace().collect();
        assert_eq!(written.len(), 2, "the shell and its child: {written:?}");
        for pid in written {
            assert!(gone(pid), "process {pid} survived the deadline");
        }
    }

    /// Whether `pid` is gone within a few seconds: a killed orphan answers
    /// `kill -0` until whoever adopted it reaps it.
    #[cfg(unix)]
    fn gone(pid: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let alive = Command::new("kill")
                .args(["-0", pid])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            if !alive {
                return true;
            }
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_run_a_signal_ended_is_killed_with_what_it_started() {
        let pid = std::env::temp_dir().join(format!(
            "gs-git-bounded-signal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        // The child closed its output, so only the leader's end is waited for.
        let script = format!(
            "sleep 30 >/dev/null & echo $! > '{}'; kill -KILL $$",
            pid.display()
        );
        let mut cmd = shell("", &script);
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(10), 1024),
            Err(Stop::Failed)
        );
        let written = std::fs::read_to_string(&pid).unwrap();
        let _ = std::fs::remove_file(&pid);
        let child = written.trim();
        assert!(gone(child), "process {child} survived its leader's signal");
    }

    #[cfg(unix)]
    #[test]
    fn a_run_that_closed_its_output_is_kept_only_if_it_ends_in_time() {
        let mut cmd = shell("", "exec >&-; sleep 30");
        let start = Instant::now();
        assert_eq!(
            capture(&mut cmd, Duration::from_millis(500), 1024),
            Err(Stop::Deadline)
        );
        assert!(start.elapsed() < Duration::from_secs(5));
        let mut cmd = shell("", "printf hi; exec >&-; sleep 0.2");
        assert_eq!(
            capture(&mut cmd, Duration::from_secs(5), 1024),
            Ok((0, b"hi".to_vec()))
        );
    }
}
