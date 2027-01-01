//! Reaching this machine's own server, the one that runs this account's
//! agents, local tabs included: the app runs the `gentle-shell-server` it
//! ships with as `stdio`, which joins the server (starting it when none
//! runs) and passes bytes both ways, as over SSH but without it. A server
//! older than the app, or one with Windows' RedirectionGuard when the app
//! has none, is stopped and started again from the app's own program: its
//! sessions come back with their conversations.

use super::connection::Stream;
use super::plain::{check_hello, first_message, hello, redirection_guarded};
use super::{Connection, Unreachable};
use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long starting the server and its `hello` may take.
const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// How long an older server has to stop its agents and exit.
const STOP_DEADLINE: Duration = Duration::from_secs(60);

/// The most of the bridge's stderr kept to say why it failed.
const STDERR_LIMIT: usize = 8 * 1024;

/// How long the server program may take to say its version.
const VERSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Connect to this machine's server through `program stdio`, with `env`
/// added to its environment (its state folder, for an isolated app), with
/// the server's `hello`. A server older than `version`, or one this app
/// would start without RedirectionGuard ([`replace`]), is replaced first,
/// unless `program` is no newer than it.
pub fn connect(
    program: &Path,
    env: &[(String, OsString)],
    version: &str,
) -> Result<(Connection, Value)> {
    let (connection, hello) = attempt(program, env)?;
    let guarded = crate::redirection_guard();
    // What would start is `program`: left by an update that couldn't replace
    // it, it may be no newer, and the agents would stop for nothing.
    if !replace(&hello, version, guarded)
        || program_version(program).is_some_and(|its| !replace(&hello, &its, guarded))
    {
        return Ok((connection, hello));
    }
    // Its agents stop and the next one brings them back (`sessions.json`).
    connection.send(&json!({"type": "stop_server"}))?;
    while first_message(&connection, STOP_DEADLINE).is_some() {}
    drop(connection);
    let mut last = None;
    for _ in 0..5 {
        match attempt(program, env) {
            Ok(reached) => return Ok(reached),
            Err(error) => last = Some(error),
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(last.unwrap_or_else(|| anyhow!("the server did not start again")))
}

/// Whether the running server whose `hello` this is gives way to one this
/// app starts: it is older than `version`, or it has Windows'
/// RedirectionGuard and this app (`guarded`) doesn't, so the one it starts
/// won't either. That server was started by an app its installer started,
/// and it outlived that app: without this, opening the app again from the
/// Start menu would leave every agent unable to follow pnpm's junctions.
fn replace(hello: &Value, version: &str, guarded: bool) -> bool {
    let running = hello["server"].as_str().unwrap_or_default();
    older(running, version) || (redirection_guarded(hello) && !guarded)
}

/// Whether the server `program` is of a version before `version`: an update
/// brought the app and could not replace it.
pub fn older_program(program: &Path, version: &str) -> bool {
    program_version(program).is_some_and(|its| older(&its, version))
}

/// The version `program version` prints; none when it can't be read.
fn program_version(program: &Path) -> Option<String> {
    let mut command = crate::command(program);
    command.arg("version").stdin(Stdio::null());
    let (_, said) = crate::output_within(&mut command, VERSION_TIMEOUT)?;
    said.split_whitespace().last().map(str::to_string)
}

/// Whether version `running` comes before `ours` (dotted numbers; one that
/// isn't is never older, so two apps don't replace each other's server).
pub fn older(running: &str, ours: &str) -> bool {
    let parse = |version: &str| -> Option<Vec<u64>> {
        version
            .split(['.', '-', '+'])
            .take(3)
            .map(|part| part.parse().ok())
            .collect()
    };
    match (parse(running), parse(ours)) {
        (Some(running), Some(ours)) => running < ours,
        _ => false,
    }
}

/// Run `program stdio`: the connection past `hello` and the server's
/// `hello`, or why not.
fn attempt(program: &Path, env: &[(String, OsString)]) -> Result<(Connection, Value)> {
    let mut command = crate::command(program);
    command
        .arg("stdio")
        .envs(env.iter().map(|(key, value)| (key, value)))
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
            "could not start {}: {error}",
            program.display()
        )))
    })?;
    let said = Arc::new(Mutex::new(String::new()));
    let stderr = child.stderr.take().map(|mut stderr| {
        let said = said.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 1024];
            while let Ok(read) = stderr.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                let mut said = said.lock().unwrap();
                if said.len() < STDERR_LIMIT {
                    said.push_str(&String::from_utf8_lossy(&chunk[..read]));
                }
            }
        })
    });
    let connection = Connection::plain(Stream::Child(child), "this machine".into())?;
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
            drop(connection);
            if let Some(stderr) = stderr {
                let _ = stderr.join();
            }
            let said = said.lock().unwrap().trim().to_string();
            let last = said.lines().last().unwrap_or("it said nothing");
            Err(anyhow!(Unreachable(format!(
                "this machine's gentle-shell-server did not answer: {last}"
            ))))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for the server program of version `version`, in front of a
    /// running server that says `running` until it is asked to stop, and the
    /// program's version from then on: `stops` in its folder says it was.
    #[cfg(unix)]
    fn stand_in(name: &str, version: &str, running: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("gsg-local-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("running"), running).unwrap();
        let program = dir.join("gentle-shell-server");
        let script = format!(
            r#"#!/bin/sh
cd "$(dirname "$0")"
if [ "$1" = version ]; then echo "gentle-shell-server {version}"; exit; fi
while IFS= read -r line; do
  case "$line" in
    *'"hello"'*) printf '{{"type":"hello","version":1,"server":"%s"}}\n' "$(cat running)" ;;
    *stop_server*) echo {version} > running; echo stop >> stops; exit ;;
  esac
done
"#
        );
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    /// #703: an update that couldn't replace the server's file leaves a
    /// program that would bring the same old server back: the one running,
    /// and the turns of its agents, are left alone.
    #[cfg(unix)]
    #[test]
    fn a_server_is_stopped_only_for_a_program_that_is_newer() {
        for (name, program, running, now, stops) in [
            ("updated", "0.1.41", "0.1.40", "0.1.41", true),
            ("left", "0.1.40", "0.1.40", "0.1.40", false),
            ("current", "0.1.41", "0.1.41", "0.1.41", false),
        ] {
            let program = stand_in(name, program, running);
            let (_connection, hello) = connect(&program, &[], "0.1.41").unwrap();
            assert_eq!(hello["server"], now, "{name}");
            let dir = program.parent().unwrap();
            assert_eq!(dir.join("stops").exists(), stops, "{name}");
            assert_eq!(older_program(&program, "0.1.41"), name == "left");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_guarded_server_gives_way_only_to_an_app_without_the_guard() {
        let guarded = json!({"server": "0.1.38", "redirectionGuard": true});
        let clean = json!({"server": "0.1.38"});
        // Started by an app its installer started; this one was opened from
        // the Start menu, so the server it starts has no guard.
        assert!(replace(&guarded, "0.1.38", false));
        // This app has it too: the server it would start would, so the
        // running one and its agents are left alone.
        assert!(!replace(&guarded, "0.1.38", true));
        assert!(!replace(&clean, "0.1.38", false));
        assert!(!replace(&clean, "0.1.38", true));
        // An older server is replaced either way.
        assert!(replace(&json!({"server": "0.1.37"}), "0.1.38", true));
    }

    #[test]
    fn only_an_older_dotted_version_is_replaced() {
        assert!(older("0.1.29", "0.1.30"));
        assert!(older("0.1.30", "0.2.0"));
        assert!(!older("0.1.30", "0.1.30"));
        assert!(!older("0.2.0", "0.1.30"));
        // One that can't be read is left alone.
        assert!(!older("", "0.1.30"));
        assert!(!older("dev", "0.1.30"));
        assert!(older("0.1.30-rc.1", "0.1.31"));
    }
}
