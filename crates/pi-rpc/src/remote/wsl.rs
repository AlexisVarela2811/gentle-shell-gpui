//! Reaching the server inside a WSL distro, the one that owns the agents of
//! the tabs that run there: this computer runs `wsl.exe -d <distro>` with
//! `gentle-shell-server stdio`, which joins the person's server in the
//! distro (starting it when none runs) and passes bytes both ways, as over
//! SSH but without it. The bridge joins the server's owner-only local
//! socket, so the server counts this app as a client on its own machine
//! and lets it choose how an agent starts.
//!
//! Both ends open with the same `hello` as a paired host ([`super::plain`]).

use super::connection::Stream;
use super::plain::{check_hello, first_message, hello};
use super::ssh::SERVER_PROGRAM;
use super::{Connection, Unreachable};
use anyhow::{Result, anyhow, bail};
use serde_json::Value;
use std::io::Read as _;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The command run in the distro: the bridge from the PATH, else from
/// `~/.local/bin`, where its installer puts it (a non-login `sh` often
/// lacks it on its PATH).
///
/// It runs with no controlling terminal (`setsid -w`, where the system has
/// it), as `gentle_core::backend::path_probe` does: `wsl.exe --exec` leaves
/// one, and the server's PATH probe (an interactive login shell) would
/// fight the bridge for it until Linux stops both. `-w` waits, so the
/// bridge keeps this stdin and stdout.
const BRIDGE: &str = "if setsid -w true </dev/null >/dev/null 2>&1; then s='setsid -w'; else s=; fi; \
                      command -v gentle-shell-server >/dev/null 2>&1 && exec $s gentle-shell-server \
                      stdio || exec $s \"$HOME/.local/bin/gentle-shell-server\" stdio";

/// How long starting the distro, the server and its `hello` may take.
pub const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// The most of the bridge's stderr kept to say why it failed.
const STDERR_LIMIT: usize = 8 * 1024;

/// The argv that runs the bridge in `distro`.
pub fn argv(distro: &str) -> Vec<String> {
    ["wsl.exe", "-d", distro, "--exec", "sh", "-c", BRIDGE]
        .map(str::to_string)
        .to_vec()
}

/// What names the distro's server in the app: its connection's label and
/// the machine its sessions belong to.
pub fn label(distro: &str) -> String {
    format!("wsl://{distro}")
}

/// Connect to the server in WSL `distro`, with the server's `hello`.
pub fn connect(distro: &str) -> Result<(Connection, Value)> {
    if distro.is_empty() || distro.starts_with('-') {
        bail!("{distro:?} is not a WSL distro");
    }
    let argv = argv(distro);
    let mut command = crate::command(&argv[0]);
    command
        .args(&argv[1..])
        // wsl.exe's own messages in UTF-8 on current WSL; `said` reads
        // UTF-16 too.
        .env("WSL_UTF8", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Out of the terminal's process group: Ctrl+C in a terminal that
    // started the app doesn't reach it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|error| {
        anyhow!(Unreachable(format!(
            "could not start wsl.exe for {distro}: {error}"
        )))
    })?;
    // Bytes, read as text once whole: a read can split a character.
    let written = Arc::new(Mutex::new(Vec::new()));
    let stderr = child.stderr.take().map(|mut stderr| {
        let written = written.clone();
        std::thread::Builder::new()
            .name("wsl-stderr".into())
            .spawn(move || {
                let mut chunk = [0u8; 1024];
                while let Ok(read) = stderr.read(&mut chunk) {
                    if read == 0 {
                        break;
                    }
                    let mut written = written.lock().unwrap();
                    if written.len() < STDERR_LIMIT {
                        written.extend_from_slice(&chunk[..read]);
                    }
                }
            })
    });
    // Without its reader, wsl.exe is stopped here: nothing else owns it yet.
    let stderr = match stderr.transpose() {
        Ok(stderr) => stderr,
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!(Unreachable(format!(
                "could not read wsl.exe's errors for {distro}: {error}"
            ))));
        }
    };
    // A bridge that can't start (its own threads) leaves the distro's server
    // unreachable, as every other failure here does; `start` stops wsl.exe.
    let connection = Connection::plain(Stream::Child(child), label(distro)).map_err(|error| {
        anyhow!(Unreachable(format!(
            "could not start the bridge to WSL {distro}: {error:#}"
        )))
    })?;
    let asked = std::time::Instant::now();
    let reply = connection
        .send(&hello())
        .ok()
        .and_then(|()| first_message(&connection, HELLO_DEADLINE));
    match reply {
        Some(reply) => {
            check_hello(&reply)?;
            Ok((connection, reply))
        }
        None => {
            // Kills wsl.exe, so its stderr ends.
            drop(connection);
            if let Some(stderr) = stderr {
                let _ = stderr.join();
            }
            let said = said(&written.lock().unwrap());
            Err(failure(
                distro,
                said.trim(),
                asked.elapsed() >= HELLO_DEADLINE,
            ))
        }
    }
}

/// The text of the bridge's stderr: UTF-8, or the UTF-16 (little-endian)
/// a wsl.exe that ignores `WSL_UTF8` writes to a pipe, told apart by its
/// NULs.
fn said(written: &[u8]) -> String {
    if !written.contains(&0) {
        return String::from_utf8_lossy(written).into_owned();
    }
    let units: Vec<u16> = written
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units).replace('\u{feff}', "")
}

/// Why the bridge in `distro` ended before the server said `hello`, from
/// what `wsl.exe` and the distro's shell wrote to stderr, and whether it
/// ran out of [`HELLO_DEADLINE`] or closed first.
fn failure(distro: &str, said: &str, timed_out: bool) -> anyhow::Error {
    let last = said.lines().last().unwrap_or_default();
    if ["not found", "No such file"]
        .iter()
        .any(|sign| said.contains(sign))
    {
        return anyhow!(Unreachable(format!(
            "{SERVER_PROGRAM} is not installed in WSL {distro}, or not on its PATH nor in \
             ~/.local/bin"
        )));
    }
    if said.is_empty() && timed_out {
        anyhow!(Unreachable(format!(
            "WSL {distro} did not answer as a {SERVER_PROGRAM} within {HELLO_DEADLINE:?}"
        )))
    } else if said.is_empty() {
        anyhow!(Unreachable(format!(
            "WSL {distro} closed before its {SERVER_PROGRAM} said hello"
        )))
    } else {
        anyhow!(Unreachable(format!(
            "could not reach the {SERVER_PROGRAM} in WSL {distro}: {last}"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_runs_in_the_distro_without_a_login_shell() {
        let argv = argv("Ubuntu-26.04");
        assert_eq!(
            argv[..6],
            ["wsl.exe", "-d", "Ubuntu-26.04", "--exec", "sh", "-c"]
        );
        assert!(argv[6].contains("$HOME/.local/bin/gentle-shell-server\" stdio"));
        assert_eq!(label("Ubuntu-26.04"), "wsl://Ubuntu-26.04");
    }

    #[test]
    fn the_bridge_runs_without_a_controlling_terminal_where_setsid_exists() {
        let script = &argv("Ubuntu")[6];
        // `wsl.exe --exec` leaves a terminal the server's PATH probe would
        // fight the bridge for: `setsid -w` drops it and keeps stdio.
        assert!(script.contains("if setsid -w true </dev/null >/dev/null 2>&1"));
        assert!(script.contains("exec $s gentle-shell-server stdio"));
        assert!(script.contains("exec $s \"$HOME/.local/bin/gentle-shell-server\" stdio"));
    }

    #[test]
    fn wsl_failures_say_why_in_plain_words() {
        let missing = failure(
            "Ubuntu",
            "sh: 1: exec: /home/me/.local/bin/gentle-shell-server: not found",
            false,
        );
        assert!(missing.is::<Unreachable>());
        assert!(
            missing
                .to_string()
                .contains("is not installed in WSL Ubuntu")
        );
        // wsl.exe's own message, in UTF-16 as it reaches a pipe.
        let utf16: Vec<u8> = "There is no distribution with the supplied name."
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let unknown = failure("Nope", &said(&utf16), false);
        assert!(
            unknown
                .to_string()
                .ends_with("There is no distribution with the supplied name.")
        );
        assert!(
            failure("Ubuntu", "", true)
                .to_string()
                .contains("did not answer")
        );
        // A bridge that ends at once, saying nothing, didn't run out of time.
        let closed = failure("Ubuntu", "", false).to_string();
        assert!(closed.contains("closed before"), "{closed}");
        assert!(!closed.contains("within"), "{closed}");
    }

    #[test]
    fn the_bridge_s_stderr_keeps_non_ascii_words_in_either_encoding() {
        // wsl.exe's UTF-16 (an older wsl.exe, or one that ignores
        // `WSL_UTF8`), and UTF-8 from current WSL and the distro's shell.
        let utf16: Vec<u8> = "中文 no existe"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(said(&utf16), "中文 no existe");
        assert_eq!(
            said("sh: Ñandú: not found".as_bytes()),
            "sh: Ñandú: not found"
        );
        // A 1024-byte read can split a character: the text is read whole.
        let mut split = vec![b'x'; 1023];
        split.extend_from_slice("é".as_bytes());
        assert!(said(&split).ends_with('é'));
    }

    #[test]
    fn an_option_is_never_taken_for_a_distro() {
        assert!(connect("-d").is_err());
        assert!(connect("").is_err());
    }
}
