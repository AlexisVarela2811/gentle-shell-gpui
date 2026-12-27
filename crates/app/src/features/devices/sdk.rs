//! The platform tools behind the device hub: the Android SDK (emulator, adb)
//! and Xcode's `simctl`. The hub drives them; the app only finds them, puts
//! the SDK on the agents' PATH and lists AVDs the hub hasn't seen yet.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long a listed set of AVDs is reused: the list is read on every poll,
/// and listing spawns the emulator binary.
const AVDS_TTL: Duration = Duration::from_secs(60);

/// How long the emulator may take to answer a query before it gets killed.
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);

static AVDS: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn sdk_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for key in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(dir) = std::env::var_os(key).filter(|dir| !dir.is_empty()) {
            roots.push(PathBuf::from(dir));
        }
    }
    let home = dirs::home_dir().unwrap_or_default();
    roots.push(home.join("Library").join("Android").join("sdk"));
    roots.push(home.join("Android").join("Sdk"));
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        roots.push(PathBuf::from(local).join("Android").join("Sdk"));
    }
    roots.push(PathBuf::from("/usr/local/share/android-sdk"));
    roots.push(PathBuf::from(
        "/opt/homebrew/share/android-commandlinetools",
    ));
    roots.dedup();
    roots
}

/// The first Android SDK folder that has adb or the emulator.
pub(crate) fn android_sdk() -> Option<PathBuf> {
    sdk_roots().into_iter().find(|dir| {
        dir.join("platform-tools").join(exe("adb")).is_file()
            || dir.join("emulator").join(exe("emulator")).is_file()
    })
}

/// The SDK's `emulator` and `platform-tools` folders, for the agents' (and
/// the hub's) PATH: Android Studio installs them (on Windows under
/// `%LOCALAPPDATA%\Android\Sdk`) without putting either on the PATH.
pub(crate) fn android_tool_dirs() -> Vec<PathBuf> {
    android_sdk()
        .map(|sdk| vec![sdk.join("emulator"), sdk.join("platform-tools")])
        .unwrap_or_default()
}

/// Every AVD `emulator -list-avds` knows; empty without the SDK. Reused for
/// [`AVDS_TTL`] unless [`forget_avds`] runs.
pub(super) fn avds() -> Vec<String> {
    let cached = AVDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, avds)) = cached.as_ref()
        && at.elapsed() < AVDS_TTL
    {
        return avds.clone();
    }
    drop(cached);
    let avds = list_avds();
    *AVDS.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), avds.clone()));
    avds
}

/// The next [`avds`] lists again (an explicit refresh, a boot).
pub(super) fn forget_avds() {
    *AVDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

fn list_avds() -> Vec<String> {
    // `-list-avds` answers on stdout; its stderr stays out because
    // `parse_avd_list` takes every plain line for an AVD name and can't
    // tell stderr noise apart from one.
    query_emulator("-list-avds", Stdio::null())
        .map(|out| gentle_core::devices::parse_avd_list(&out))
        .unwrap_or_default()
}

/// Whether the SDK's emulator can show a picture as its camera
/// (`-camera-back imagefile:<png>`), which the hub passes on every Android
/// boot. Emulators before 36 lack the mode and exit at once when given it.
/// A 36 or later counts as having it even when its help is worded in a way
/// the check doesn't read, so a working camera is never turned off.
/// `None` when there is no emulator or it didn't answer; asking it boots
/// nothing.
pub(super) fn emulator_has_image_camera() -> Option<bool> {
    let listed = query_emulator("-help-camera-back", Stdio::piped())
        .map(|out| gentle_core::devices::camera_help_lists_image(&out))?;
    if listed {
        return Some(true);
    }
    let major = query_emulator("-version", Stdio::piped())
        .and_then(|out| gentle_core::devices::emulator_major_version(&out))?;
    Some(major >= 36)
}

/// The SDK's emulator, from the SDK folder or the PATH.
fn emulator_path() -> Option<PathBuf> {
    android_sdk()
        .map(|sdk| sdk.join("emulator").join(exe("emulator")))
        .filter(|path| path.is_file())
        .or_else(|| pi_rpc::find_program("emulator"))
}

/// Run the SDK's emulator with one query flag and collect what it prints,
/// stdout first, then stderr: emulators on some platforms put the version
/// banner on stderr, so both streams are read together. `None` without an
/// emulator, or when it fails to start or takes over 10 s.
fn query_emulator(flag: &str, stderr: Stdio) -> Option<String> {
    let emulator = emulator_path()?;
    run_query(pi_rpc::command(&emulator).arg(flag), stderr)
}

/// Run a prepared command and collect what it prints (stdout lines before
/// stderr ones); `None` when it can't be started or runs over 10 s. Both
/// pipes are drained on threads while the child runs, so a child that
/// writes a lot to either one can't fill its buffer and block.
fn run_query(command: &mut Command, stderr: Stdio) -> Option<String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr);
    let mut child = command.spawn().ok()?;
    let mut drains = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        drains.push(std::thread::spawn(move || read_all(stdout)));
    }
    if let Some(stderr) = child.stderr.take() {
        drains.push(std::thread::spawn(move || read_all(stderr)));
    }
    let finished = wait_or_kill(&mut child, QUERY_TIMEOUT);
    let mut out = String::new();
    for drain in drains {
        if let Ok(part) = drain.join() {
            out.push_str(&part);
        }
    }
    if finished { Some(out) } else { None }
}

/// Wait for the child, killing it once it ran over `timeout`; `false` when
/// it had to be killed.
fn wait_or_kill(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn read_all<R>(mut pipe: R) -> String
where
    R: std::io::Read,
{
    let mut text = String::new();
    let _ = pipe.read_to_string(&mut text);
    text
}

/// Xcode's `simctl`. `xcode-select` may point at the Command Line Tools,
/// which have no simctl, so developer folders are tried directly.
pub(crate) fn simctl_path() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    // Xcode does not usually move while the app runs; resolve it once.
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(resolve_simctl).clone()
}

fn resolve_simctl() -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = std::env::var_os("DEVELOPER_DIR").filter(|dir| !dir.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    roots.push(PathBuf::from("/Applications/Xcode.app/Contents/Developer"));
    // `xcode-select -p` is the last resort because it runs a process.
    if let Ok(output) = Command::new("xcode-select").arg("-p").output()
        && output.status.success()
    {
        let dir = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !dir.is_empty() {
            roots.push(PathBuf::from(dir));
        }
    }
    roots
        .into_iter()
        .map(|dir| dir.join("usr").join("bin").join("simctl"))
        .find(|path| path.is_file())
        // A PATH that already has simctl (Homebrew, a wrapper) is fine too.
        .or_else(|| pi_rpc::find_program("simctl"))
}

/// Xcode's developer folder when `xcode-select` points at the Command Line
/// Tools (which have no simctl) while Xcode is installed: tools that call
/// `xcrun simctl` (Maestro, the hub) need it as `DEVELOPER_DIR` to see the
/// simulators.
pub(crate) fn xcode_developer_dir() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let found = Command::new("xcrun")
        .args(["--find", "simctl"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if found {
        return None;
    }
    // `<Developer>/usr/bin/simctl`
    simctl_path()?
        .ancestors()
        .nth(3)
        .filter(|dir| dir.ends_with("Developer"))
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A portable child that runs one shell line, so tests can steer which
    /// stream the output goes to (`1>&2` sends it to stderr) on Windows and
    /// Unix alike.
    fn shell(script: &str) -> Command {
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            command.arg("/C").arg(script);
            command
        }
        #[cfg(not(windows))]
        {
            let mut command = Command::new("sh");
            command.arg("-c").arg(script);
            command
        }
    }

    #[test]
    fn run_query_reads_stderr_when_stdout_is_quiet() {
        let out = run_query(&mut shell("echo err-banner 1>&2"), Stdio::piped()).unwrap();
        assert!(out.contains("err-banner"), "stderr lost: {out:?}");
    }

    #[test]
    fn run_query_keeps_both_streams_stdout_first() {
        #[cfg(windows)]
        let script = "echo out-line& echo err-line 1>&2";
        #[cfg(not(windows))]
        let script = "echo out-line; echo err-line 1>&2";
        let out = run_query(&mut shell(script), Stdio::piped()).unwrap();
        let out_at = out.find("out-line").unwrap();
        let err_at = out.find("err-line").unwrap();
        assert!(out_at < err_at, "streams mixed: {out:?}");
    }

    #[test]
    fn run_query_discards_stderr_when_it_is_null() {
        let out = run_query(&mut shell("echo err-banner 1>&2"), Stdio::null()).unwrap();
        assert!(!out.contains("err-banner"), "stderr leaked: {out:?}");
        assert!(out.trim().is_empty());
    }

    #[test]
    fn version_banner_on_stderr_is_still_parsed() {
        let script = "echo Android emulator version 36.1.9.0 1>&2";
        let out = run_query(&mut shell(script), Stdio::piped()).unwrap();
        assert_eq!(gentle_core::devices::emulator_major_version(&out), Some(36));
    }

    #[test]
    fn run_query_is_none_when_the_child_cannot_start() {
        assert!(
            run_query(
                &mut Command::new("no-such-program-for-tests"),
                Stdio::piped()
            )
            .is_none()
        );
    }

    #[test]
    fn a_hung_child_is_killed_in_time() {
        #[cfg(windows)]
        let mut child = Command::new("ping")
            .args(["-n", "3600", "127.0.0.1"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let mut child = Command::new("sleep")
            .arg("3600")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(!wait_or_kill(&mut child, Duration::from_millis(150)));
        // Killed and reaped, not left running.
        assert!(child.try_wait().unwrap().is_some());
    }
}
