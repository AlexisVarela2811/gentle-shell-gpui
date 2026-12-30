//! `login_open`, `login_input` and `login_close`: a client signs in to model
//! providers on this machine, as the app's Sign in does on its own: this
//! server starts this machine's sign-in helper (`pi_rpc::LoginHelper`, the
//! same `login-helper.mjs` the app runs, for the Gentle Shell it starts
//! agents with and under its homes; and the machine's own Claude and
//! Antigravity), gives it the client's requests and
//! relays what it writes. So credentials land in this machine's
//! `auth.json`, or in its Claude or Antigravity, never the client's. Nothing here logs a request or what a
//! helper writes: they carry API keys, codes and sign-in links.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use pi_rpc::remote::Connection;
use pi_rpc::remote::relay::{self as wire, LOGIN_HELPERS_LIMIT};
use pi_rpc::{LoginHelper, LoginRequest};
use serde_json::Value;

const NO_HELPER: &str = "there is no such sign-in helper";

/// The sign-in helpers running for clients.
pub struct Logins {
    open: Mutex<Vec<Open>>,
    /// Numbers each helper, so one that ends never takes a newer one by
    /// the same id with it.
    serial: AtomicU64,
    /// How long a helper runs with nothing from its client.
    idle: Duration,
}

/// One helper, open for client `client` as `id`.
struct Open {
    client: u64,
    id: String,
    serial: u64,
    helper: Arc<LoginHelper>,
    /// Each request from its client restarts its idle time; dropped with
    /// it, which ends that wait.
    touch: mpsc::Sender<()>,
}

impl Default for Logins {
    fn default() -> Self {
        Self {
            open: Mutex::default(),
            serial: AtomicU64::default(),
            idle: Duration::from_millis(wire::LOGIN_IDLE_MS),
        }
    }
}

impl Logins {
    /// Start this machine's sign-in helper for client `client` as `id`,
    /// answering on `connection`: `login_opened`, then each message it
    /// writes (`login_message`), and `login_closed` once it ends. `harness`
    /// is where Claude and Antigravity run from, and `changed` hears that
    /// somebody signed in to one of them, or installed it. Why not,
    /// when the client has one by that id, has as many as it may, or the
    /// helper can't start here.
    pub fn open(
        self: &Arc<Self>,
        client: u64,
        id: &str,
        connection: Arc<Connection>,
        harness: PathBuf,
        changed: impl Fn() + Send + 'static,
    ) -> Result<(), String> {
        // As agents start here: the account's home, the server's
        // `gentle-shell` and its homes.
        self.open_with(client, id, connection, changed, || {
            let home = crate::host::folder("~")?;
            let spec = pi_rpc::resolve_backend(&home);
            let homes = pi_rpc::resolve_homes();
            Ok(LoginHelper::spawn_relayed(spec, &homes, harness))
        })
    }

    /// [`Self::open`], with the helper `spawn` starts.
    fn open_with(
        self: &Arc<Self>,
        client: u64,
        id: &str,
        connection: Arc<Connection>,
        changed: impl Fn() + Send + 'static,
        spawn: impl FnOnce() -> Result<(LoginHelper, async_channel::Receiver<Value>), String>,
    ) -> Result<(), String> {
        {
            let open = self.open.lock().unwrap();
            let theirs = || open.iter().filter(|o| o.client == client);
            if theirs().any(|o| o.id == id) {
                return Err("a sign-in helper by that id is open".into());
            }
            if theirs().count() >= LOGIN_HELPERS_LIMIT {
                return Err(format!(
                    "at most {LOGIN_HELPERS_LIMIT} sign-in helpers may be open at once"
                ));
            }
        }
        // Each client's messages are handled one at a time, so no other
        // open of its can pass the checks above meanwhile.
        let (helper, messages) = spawn()?;
        let serial = self.serial.fetch_add(1, Ordering::SeqCst);
        let (touch, touched) = mpsc::channel();
        self.open.lock().unwrap().push(Open {
            client,
            id: id.to_string(),
            serial,
            helper: Arc::new(helper),
            touch,
        });
        // Before anything it writes.
        let _ = connection.send(&wire::login_opened(id));
        let (logins, id) = (self.clone(), id.to_string());
        let relayed = std::thread::Builder::new()
            .name("login-relay".into())
            .spawn(move || {
                while let Ok(message) = messages.recv_blocking() {
                    let _ = connection.send(&wire::login_message(&id, &message));
                    let provider = message["provider"].as_str().unwrap_or_default();
                    if message["type"] == "done" && wire::Agent::of_provider(provider).is_some() {
                        changed();
                    }
                }
                // It exited, or was stopped: gone either way.
                drop(logins.remove(|o| o.serial == serial));
                let _ = connection.send(&wire::login_closed(&id));
            });
        let (logins, idle) = (Arc::downgrade(self), self.idle);
        let watched = relayed.and_then(|_| {
            std::thread::Builder::new()
                .name("login-idle".into())
                .spawn(move || {
                    if idles(|idle| touched.recv_timeout(idle), idle)
                        && let Some(logins) = logins.upgrade()
                    {
                        eprintln!(
                            "a sign-in helper stopped after {} minutes without its client",
                            idle.as_secs() / 60
                        );
                        drop(logins.remove(|o| o.serial == serial));
                    }
                })
        });
        if let Err(error) = watched {
            drop(self.remove(|o| o.serial == serial));
            return Err(format!("could not start the sign-in helper: {error}"));
        }
        Ok(())
    }

    /// Give client `client`'s helper `id` `request`; why not when it has
    /// none by that id, or the helper no longer reads.
    pub fn input(&self, client: u64, id: &str, request: &LoginRequest) -> Result<(), String> {
        let helper = {
            let open = self.open.lock().unwrap();
            let found = open
                .iter()
                .find(|o| o.client == client && o.id == id)
                .ok_or(NO_HELPER)?;
            let _ = found.touch.send(());
            found.helper.clone()
        };
        helper
            .request(request)
            .map_err(|_| "the sign-in helper stopped".to_string())
    }

    /// Stop client `client`'s helper `id` (`login_closed` follows); why
    /// not when it has none by that id.
    pub fn close(&self, client: u64, id: &str) -> Result<(), String> {
        let closed = self.remove(|o| o.client == client && o.id == id);
        if closed.is_empty() {
            return Err(NO_HELPER.into());
        }
        Ok(())
    }

    /// Stop every helper of client `client`: its connection closed.
    pub fn detach(&self, client: u64) {
        drop(self.remove(|o| o.client == client));
    }

    /// Take the helpers `which` names out of the list, stopped once the
    /// caller drops them (outside the lock: stopping one waits for it).
    fn remove(&self, which: impl Fn(&Open) -> bool) -> Vec<Open> {
        let mut open = self.open.lock().unwrap();
        let (gone, kept) = std::mem::take(&mut *open).into_iter().partition(which);
        *open = kept;
        gone
    }
}

/// Wait while `heard` (one wait for the client, of the time it is given)
/// hears from it, each time for the whole `idle` again: `true` once it
/// doesn't, `false` once its helper is gone (the sender dropped).
fn idles(
    mut heard: impl FnMut(Duration) -> Result<(), mpsc::RecvTimeoutError>,
    idle: Duration,
) -> bool {
    loop {
        match heard(idle) {
            Ok(()) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => return true,
            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::RecvTimeoutError::{Disconnected, Timeout};

    use super::*;

    /// Each word from the client restarts the whole idle time; quiet for
    /// all of it, the helper idles; gone, it isn't waited on. What the
    /// client says is scripted, so no clock can make it flaky.
    #[test]
    fn a_helper_idles_only_once_its_client_goes_quiet() {
        let idle = Duration::from_secs(30 * 60);
        let run = |said: Vec<Result<(), mpsc::RecvTimeoutError>>| {
            let mut said = said.into_iter();
            let mut waits = Vec::new();
            let idled = idles(
                |wait| {
                    waits.push(wait);
                    said.next().expect("asked past the script")
                },
                idle,
            );
            (idled, waits)
        };
        assert_eq!(
            run(vec![Ok(()), Ok(()), Ok(()), Err(Timeout)]),
            (true, vec![idle; 4]),
            "quiet past the idle time, after each touch restarted it"
        );
        assert_eq!(run(vec![Ok(()), Err(Disconnected)]), (false, vec![idle; 2]));
        assert_eq!(run(vec![Err(Disconnected)]), (false, vec![idle]));
    }

    /// A helper whose client says nothing for the idle time is stopped:
    /// its process ends, the client hears `login_closed` once, and the id
    /// names no helper any more.
    #[cfg(unix)]
    #[test]
    fn an_idle_helper_is_stopped_and_closed_once() {
        use std::net::{TcpListener, TcpStream};
        use std::time::Instant;

        use pi_rpc::remote::Stream;
        use serde_json::json;

        let dir = std::env::temp_dir().join(format!("gss-login-idle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // gentle-pi's launcher, and a stand-in Pi package with no providers
        // that writes its pid to `helper.pid` in its agent dir.
        let gentle_pi = dir.join("gp");
        let pi = gentle_pi.join("node_modules/@earendil-works/pi-coding-agent");
        let agent = dir.join("agent");
        for folder in [pi.join("dist"), gentle_pi.join("bin"), agent.clone()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(gentle_pi.join("package.json"), r#"{"name":"gentle-pi"}"#).unwrap();
        std::fs::write(gentle_pi.join("bin/gentle-shell.mjs"), "").unwrap();
        std::fs::write(
            pi.join("package.json"),
            r#"{"name":"@earendil-works/pi-coding-agent","type":"module"}"#,
        )
        .unwrap();
        let pid_file = agent.join("helper.pid");
        std::fs::write(
            pi.join("dist/index.js"),
            format!(
                r#"import {{ writeFileSync }} from "node:fs";
export const getAgentDir = () => {agent};
writeFileSync({pid_file}, String(process.pid));
export class SettingsManager {{ static create() {{ return {{}}; }} }}
export class ModelRuntime {{
  static async create() {{ return new ModelRuntime(); }}
  getProviders() {{ return []; }}
}}
"#,
                agent = json!(agent),
                pid_file = json!(pid_file),
            ),
        )
        .unwrap();
        let launcher = gentle_pi.join("bin/gentle-shell.mjs");
        let spec = pi_rpc::LaunchSpec {
            program: launcher.clone(),
            args: Vec::new(),
            cwd: dir.clone(),
            env: Vec::new(),
            launcher,
            bundled: None,
        };
        let homes = pi_rpc::Homes {
            agent: agent.clone(),
            config: dir.join("config"),
        };

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (server, _) = listener.accept().unwrap();
        let client = Connection::plain(Stream::Tcp(client), "server".into()).unwrap();
        // Held, as the server holds its client's connection.
        let server = Arc::new(Connection::plain(Stream::Tcp(server), "client".into()).unwrap());

        // Short: until Node says it is ready, however long it takes, the
        // test keeps touching the helper as its client would, so the idle
        // time that counts starts at the last touch, never at the spawn.
        let idle = Duration::from_secs(1);
        let logins = Arc::new(Logins {
            idle,
            ..Logins::default()
        });
        logins
            .open_with(
                1,
                "s1",
                server.clone(),
                || {},
                || {
                    let harness = dir.join("harness");
                    Ok(LoginHelper::spawn_relayed(Ok(spec), &homes, harness))
                },
            )
            .unwrap();
        let incoming = client.incoming();
        // The next message within `within`, `meanwhile` run while none came.
        let next = |within: Duration, meanwhile: &mut dyn FnMut()| {
            let deadline = Instant::now() + within;
            loop {
                if let Ok(message) = incoming.try_recv() {
                    return Some(message);
                }
                if Instant::now() >= deadline {
                    return None;
                }
                meanwhile();
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let mut touched = Instant::now();
        let mut touch = || {
            touched = Instant::now();
            for open in logins.open.lock().unwrap().iter() {
                let _ = open.touch.send(());
            }
        };
        let within = Duration::from_secs(10);
        assert_eq!(next(within, &mut touch), Some(wire::login_opened("s1")));
        assert_eq!(
            next(within, &mut touch),
            Some(wire::login_message("s1", &json!({"type": "ready"})))
        );
        let quiet_since = touched;
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert_eq!(next(within, &mut || {}), Some(wire::login_closed("s1")));
        assert!(
            quiet_since.elapsed() >= idle,
            "stopped before its idle time"
        );
        assert_eq!(
            next(Duration::from_millis(500), &mut || {}),
            None,
            "closed once"
        );
        assert_eq!(
            logins.input(1, "s1", &LoginRequest::List),
            Err(NO_HELPER.to_string())
        );
        // Stopping it waits for it to end: gone by the time it is closed.
        let alive = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(!alive, "helper {pid} still runs after it idled");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
