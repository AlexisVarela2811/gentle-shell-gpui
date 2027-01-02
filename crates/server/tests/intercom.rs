//! Two servers linked by a client of both, as the app does it, with a
//! stand-in for `gentle-shell` named by `GENTLE_SHELL_BIN` (its agents and
//! its `intercom` commands) and one for `tailscale`.
#![cfg(unix)]

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use pi_rpc::remote::intercom::{self, Ask, LinkState, State};
use pi_rpc::remote::{Connection, Stream, plain, relay};
use serde_json::{Value, json};

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// The intercom's stores are files in `$GS_HOME`: `peers/<name>`,
/// `devices/<id>` (the holder's name) and `trusted/<name>`. Its agents write
/// what `session_intercom` asked them to `asked` and keep their alias in
/// `alias-<pid>`; `by-hand` makes an agent start already reachable. Files
/// named `old`, `slow-help`, `fail-serve`, `dies`, `theirs`, `stuck`, `check`,
/// `slow-on`, `hold-on`, `fail-off` and `old-agent` change how it answers. An
/// agent asked to turn on empties `hold-on` and answers once it is gone.
const STAND_IN: &str = r#"#!/bin/sh
folder=${PWD%/project}; folder=${folder##*/}
cd "$GS_HOME"
printf '%s\n' "$*" >> argv
said() { printf '%s\n' "$1"; }
if [ "$1" = intercom ]; then
  shift
  case "$1" in
    --help)
      [ -f slow-help ] && sleep 2
      [ -f old ] && { said 'gentle-shell intercom: expected serve, pair' >&2; exit 2; }
      said 'gentle-shell intercom: expected serve, pair, link, unlink, peers, devices, revoke, trust or untrust' >&2; exit 2 ;;
    serve)
      [ -f theirs ] && { said 'gentle-shell intercom: An intercom daemon is already listening on '"$PWD/theirs.sock" >&2; exit 1; }
      [ -f fail-serve ] && { said 'gentle-shell intercom: boom' >&2; exit 1; }
      said "$$" >> serve.pids; said "$PPID" > server.pid
      port=${3##*:}
      trap 'said stopped >> serve.log; exit 0' TERM
      said "{\"host\":\"x\",\"port\":$port,\"fingerprint\":\"fp-$GS_NAME\",\"pid\":$$}"
      [ -f dies ] && exit 1
      while :; do sleep .1; done ;;
    pair)
      id="dev_$$"
      for old in devices/*; do [ -f "$old" ] && [ "$(cat "$old")" = "$3" ] && rm "$old"; done
      said "$3" > "devices/$id"; rm -f "trusted/$3"
      said "{\"token\":\"gss_topsecret_$GS_NAME\",\"fingerprint\":\"fp-$GS_NAME\",\"device\":{\"id\":\"$id\"}}" ;;
    link)
      IFS= read -r token
      case "$token" in gss_topsecret_*) ;; *) said 'no token' >&2; exit 2 ;; esac
      said "$3" > "peers/$2"
      said '{"replaced":false}' ;;
    peers)
      reason=null; ok=true
      [ -f check ] && { reason="\"$(cat check)\""; ok=false; }
      list=
      for peer in peers/*; do
        [ -f "$peer" ] || continue
        list="$list${list:+,}{\"name\":\"${peer#peers/}\",\"reachable\":$ok,\"reason\":$reason}"
      done
      said "{\"peers\":[$list]}" ;;
    devices)
      [ -f stuck ] && { said 'devices file could not be read' >&2; exit 1; }
      list=
      for device in devices/*; do
        [ -f "$device" ] || continue
        list="$list${list:+,}{\"id\":\"${device#devices/}\",\"name\":\"$(cat "$device")\"}"
      done
      said "{\"devices\":[$list]}" ;;
    trust)
      said yes > "trusted/$2"
      credential=null; peer=null
      for device in devices/*; do [ -f "$device" ] && [ "$(cat "$device")" = "$2" ] && credential='"d"'; done
      [ -f "peers/$2" ] && peer='"p"'
      said "{\"trusted\":true,\"credential\":$credential,\"peer\":$peer}" ;;
    untrust) rm -f "trusted/$2"; said '{}' ;;
    revoke) rm -f "devices/$2"; said '{}' ;;
    unlink) rm -f "peers/$2"; said '{}' ;;
  esac
  exit 0
fi
[ -f by-hand ] && cat by-hand > "alias-$$"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  data='{}'
  case "$line" in
    *'"type":"get_state"'*) data='{"isStreaming":false}' ;;
    *'"type":"name"'*) printf '{"type":"session_info_changed","name":"Auth fixes"}\n' ;;
    *session_intercom*)
      request=$(printf '%s' "$line" | sed -n 's/.*\\"requestId\\":\\"\([^\\]*\)\\".*/\1/p')
      alias=$(printf '%s' "$line" | sed -n 's/.*\\"alias\\":\\"\([^\\]*\)\\".*/\1/p')
      ok=true; error=
      case "$line" in
        *'\"action\":\"on\"'*)
          if [ -s slow-on ]; then wait=$(cat slow-on); : > slow-on; sleep "$wait"; fi
          if [ -s hold-on ]; then : > hold-on; while [ -f hold-on ]; do sleep .1; done; fi
          if [ -s "alias-$$" ] && [ "$(cat "alias-$$")" != "$alias" ]; then
            ok=false; error=session_intercom_refused
          else
            said "$alias" > "alias-$$"; said "on $alias" >> asked; said "$alias" > "called-$folder"
          fi ;;
        *'\"action\":\"off\"'*) if [ -f fail-off ]; then rm fail-off; ok=false; error=internal
          else rm -f "alias-$$"; said off >> asked; fi ;;
      esac
      [ -f old-agent ] && { ok=false; error=unsupported_method; }
      on=false; called=null; [ -s "alias-$$" ] && { on=true; called="\\\"act-$$\\\""; }
      printf '{"type":"extension_ui_request","id":"d","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"requestId\\":\\"%s\\",\\"ok\\":%s,\\"data\\":{\\"on\\":%s,\\"activationId\\":%s},\\"error\\":{\\"code\\":\\"%s\\"}}"]}\n' "$request" "$ok" "$on" "$called" "$error" ;;
  esac
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":%s}\n' "$id" "$data"
done
rm -f "alias-$$"
"#;

/// A machine: its server's state, its Gentle Shell and its tailnet address.
struct Machine {
    dir: PathBuf,
    address: IpAddr,
}

impl Machine {
    fn new(test: &str, name: &str, address: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gsi-{test}-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["home/peers", "home/devices", "home/trusted", "project"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let status = json!({"BackendState": "Running",
            "Self": {"UserID": 7, "TailscaleIPs": [address], "DNSName": format!("{name}.tail1.ts.net.")},
            "User": {"7": {"LoginName": "me@example.com"}}});
        std::fs::write(dir.join("status.json"), status.to_string()).unwrap();
        for (file, text) in [
            ("gentle-shell", STAND_IN.to_string()),
            (
                "tailscale",
                format!("#!/bin/sh\ncat {}/status.json\n", dir.display()),
            ),
        ] {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::write(dir.join(file), text).unwrap();
            std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(0o755))
                .unwrap();
        }
        Self {
            dir,
            address: address.parse().unwrap(),
        }
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.dir.join("state"))
            .env("GENTLE_SHELL_BIN", self.dir.join("gentle-shell"))
            .env("GENTLE_SHELL_TAILSCALE", self.dir.join("tailscale"))
            // The profiles it reads are never the user's: one that runs on
            // Claude would start the real one.
            .env("GENTLE_PI_CONFIG_HOME", self.dir.join("gentle-ai"))
            .env("GS_HOME", self.dir.join("home"))
            .env("GS_NAME", self.dir.file_name().unwrap());
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    fn client(&self) -> Connection {
        let child = self
            .command("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        assert!(intercom::supports(&hello), "{hello}");
        connection
    }

    fn stop(&self) {
        let stopped = self.command("stop").output().unwrap();
        assert!(stopped.status.success(), "{stopped:?}");
    }

    fn put(&self, file: &str, text: &str) {
        std::fs::write(self.dir.join("home").join(file), text).unwrap();
    }

    fn take(&self, file: &str) {
        std::fs::remove_file(self.dir.join("home").join(file)).unwrap();
    }

    fn read(&self, file: &str) -> String {
        std::fs::read_to_string(self.dir.join("home").join(file)).unwrap_or_default()
    }

    /// What its Gentle Shell keeps about other machines.
    fn kept(&self) -> Vec<String> {
        let mut kept: Vec<String> = ["peers", "devices", "trusted"]
            .iter()
            .flat_map(|folder| {
                std::fs::read_dir(self.dir.join("home").join(folder))
                    .unwrap()
                    .map(move |entry| {
                        let path = entry.unwrap().path();
                        if *folder == "devices" {
                            let name = std::fs::read_to_string(path).unwrap();
                            format!("devices/{}", name.trim())
                        } else {
                            format!("{folder}/{}", path.file_name().unwrap().to_str().unwrap())
                        }
                    })
            })
            .collect();
        kept.sort();
        kept
    }

    /// What the sessions in the folders `n0/project` to `n5/project` were last
    /// called.
    fn reached(&self) -> Vec<String> {
        (0..6)
            .map(|n| self.read(&format!("called-n{n}")).trim().to_string())
            .collect()
    }

    /// Whether any file of its server holds `text`.
    fn server_holds(&self, text: &str) -> bool {
        fn holds(folder: &Path, text: &str) -> bool {
            std::fs::read_dir(folder).unwrap().any(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    return holds(&path, text);
                }
                std::fs::read(&path)
                    .is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(text))
            })
        }
        holds(&self.dir.join("state"), text)
    }

    fn open(&self, client: &Connection) -> String {
        self.open_in(client, "project")
    }

    fn open_in(&self, client: &Connection, folder: &str) -> String {
        std::fs::create_dir_all(self.dir.join(folder)).unwrap();
        let cwd = std::fs::canonicalize(self.dir.join(folder)).unwrap();
        client
            .send(&relay::open("o1", cwd.to_str().unwrap()))
            .unwrap();
        answer(client, |message| message["type"] == "opened")["session"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn answer(client: &Connection, mut wanted: impl FnMut(&Value) -> bool) -> Value {
    loop {
        let message =
            plain::first_message(client, Duration::from_secs(20)).expect("an answer in time");
        if wanted(&message) {
            return message;
        }
    }
}

fn ask(client: &Connection, ask: Ask) -> Value {
    client.send(&ask.message("i1")).unwrap();
    answer(client, |message| message["id"] == "i1")
}

fn state(client: &Connection) -> State {
    State::parse(&ask(client, Ask::State)).unwrap()
}

fn done(client: &Connection, step: Ask) -> State {
    let message = ask(client, step);
    State::parse(&message).unwrap_or_else(|| panic!("{message}"))
}

/// `holder` gets a credential of `giver`.
fn give(giver: (&Machine, &Connection), holder: (&Machine, &Connection)) -> Value {
    let (at, to) = (done(giver.1, Ask::Start), done(holder.1, Ask::Start));
    let invited = ask(
        giver.1,
        Ask::Invite {
            address: holder.0.address,
            name: to.name,
        },
    );
    let (token, fingerprint) = intercom::invitation(&invited).expect("a credential");
    ask(
        holder.1,
        Ask::Accept {
            address: giver.0.address,
            port: at.port,
            name: at.name,
            token,
            fingerprint,
        },
    )
}

fn turn_on(a: (&Machine, &Connection), b: (&Machine, &Connection)) {
    for (giver, holder) in [(b, a), (a, b)] {
        let accepted = give(giver, holder);
        assert!(State::parse(&accepted).is_some(), "{accepted}");
    }
    for (one, other) in [(a, b), (b, a)] {
        let now = done(
            one.1,
            Ask::Finish {
                address: other.0.address,
            },
        );
        assert_eq!(now.links[0].address, other.0.address);
        assert_eq!(now.links[0].state, LinkState::On);
    }
}

fn until(what: &str, holds: impl Fn() -> bool) {
    until_in(25, what, holds);
}

fn until_in(seconds: u64, what: &str, holds: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while !holds() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn two(test: &str) -> (Machine, Machine) {
    (
        Machine::new(test, "one", "127.0.0.1"),
        Machine::new(test, "two", "::1"),
    )
}

#[test]
fn a_switch_links_both_machines_and_its_off_leaves_nothing() {
    let (a, b) = two("on");
    let (on_a, on_b) = (a.client(), b.client());
    assert_eq!(state(&on_a).links, []);
    assert_eq!(a.read("argv"), "", "asking how it stands starts nothing");
    let first = a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));

    assert_eq!(
        a.kept(),
        ["devices/two.app", "peers/two.app", "trusted/two.app"]
    );
    assert_eq!(
        b.kept(),
        ["devices/one.app", "peers/one.app", "trusted/one.app"]
    );
    // Only on its own tailnet address, and once however often it is asked.
    let served: Vec<String> = a
        .read("argv")
        .lines()
        .filter(|line| line.starts_with("intercom serve"))
        .map(str::to_string)
        .collect();
    assert_eq!(served, ["intercom serve --bind 127.0.0.1:47473 --json"]);
    assert!(b.read("argv").contains("--bind [::1]:47473"));
    // The token is in no argument, file or line of either server.
    for machine in [&a, &b] {
        assert!(!machine.read("argv").contains("topsecret"));
        assert!(!machine.server_holds("topsecret"));
        use std::os::unix::fs::PermissionsExt as _;
        let saved = std::fs::metadata(machine.dir.join("state/intercom.json")).unwrap();
        assert_eq!(saved.permissions().mode() & 0o777, 0o600);
    }

    // The session there already, and a new one.
    until("reached", || a.read("asked") == "on project\n");
    a.open(&on_a);
    until("the new one", || {
        a.read("asked").ends_with("on project 2\n")
    });
    // Another title: turning it off for another alias would lose what waits
    // to be read, so it keeps the one it has.
    on_a.send(&relay::attach(&first)).unwrap();
    on_a.send(&relay::request(&first, "n", json!({"type": "name"})))
        .unwrap();
    answer(&on_a, |message| {
        message["type"] == "sessions" && message.to_string().contains("Auth fixes")
    });
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(a.read("asked"), "on project\non project 2\n");

    for (client, other) in [(&on_a, &b), (&on_b, &a)] {
        let now = done(
            client,
            Ask::Stop {
                address: other.address,
            },
        );
        assert_eq!(now.links, []);
    }
    assert!(a.kept().is_empty() && b.kept().is_empty());
    // Once its sessions are off, which is not waited for.
    until("stopped", || a.read("serve.log") == "stopped\n");
    assert_eq!(
        a.read("asked")
            .lines()
            .filter(|line| *line == "off")
            .count(),
        2
    );
    // Again, off already: nothing to undo and no error.
    done(&on_a, Ask::Stop { address: b.address });
}

/// The app draws a message to the card of the session its Gentle Shell names:
/// the list says what linked machines call each one while they reach it.
#[test]
fn the_list_says_what_linked_machines_call_a_session() {
    let (a, b) = two("called");
    let (on_a, on_b) = (a.client(), b.client());
    let session = a.open(&on_a);
    let lists = |wanted: &dyn Fn(&Value) -> bool| {
        on_a.send(&json!({"type": "list"})).unwrap();
        let list = answer(&on_a, |message| {
            message["type"] == "sessions" && wanted(&message["sessions"][0])
        });
        list["sessions"][0].clone()
    };
    let unsaid = |listed: &Value| listed.get("activationId").is_none();
    assert!(unsaid(&lists(&|_| true)), "nobody reaches it");
    turn_on((&a, &on_a), (&b, &on_b));
    let first = lists(&|listed| !unsaid(listed))["activationId"].clone();
    assert!(first.as_str().unwrap().starts_with("act-"), "{first}");

    let cwd = std::fs::canonicalize(a.dir.join("project")).unwrap();
    let again = relay::restart(&session, cwd.to_str().unwrap(), None, None);
    on_a.send(&again).unwrap();
    lists(&unsaid);
    let second = lists(&|listed| !unsaid(listed))["activationId"].clone();
    assert_ne!(first, second, "another agent, another name");

    on_a.send(&relay::hibernate(&session)).unwrap();
    assert!(unsaid(&lists(&|listed| listed["hibernated"] == true)));
    on_a.send(&relay::attach(&session)).unwrap();
    assert!(unsaid(&lists(&|listed| listed["hibernated"] != true)));
    let third = lists(&|listed| !unsaid(listed))["activationId"].clone();
    assert_ne!(second, third);

    done(&on_a, Ask::Stop { address: b.address });
    lists(&unsaid);
}

#[test]
fn every_client_sees_the_switch_and_no_token() {
    let (a, b) = two("seen");
    let (on_a, on_b, watcher) = (a.client(), b.client(), a.client());
    state(&watcher);
    turn_on((&a, &on_a), (&b, &on_b));
    let mut seen = Vec::new();
    answer(&watcher, |message| {
        seen.push(message.to_string());
        State::parse(message)
            .is_some_and(|state| state.links.iter().any(|link| link.state == LinkState::On))
    });
    assert!(!seen.concat().contains("topsecret"), "{seen:?}");
}

#[test]
fn a_restart_brings_the_switch_and_the_sessions_back() {
    let (a, b) = two("back");
    let (on_a, on_b) = (a.client(), b.client());
    for n in 0..6 {
        a.open_in(&on_a, &format!("n{n}/project"));
    }
    turn_on((&a, &on_a), (&b, &on_b));
    let names = ["", " 2", " 3", " 4", " 5", " 6"].map(|end| format!("project{end}"));
    until("reached, in order", || a.reached() == names);
    drop(on_a);
    a.stop();
    assert_eq!(a.read("serve.log"), "stopped\n");
    let on_a = a.client();
    assert_eq!(state(&on_a).links[0].state, LinkState::On);
    until("again", || a.read("asked").lines().count() == 12);
    assert_eq!(a.reached(), names, "under the same names");
    assert_eq!(a.read("serve.pids").lines().count(), 2);
}

#[test]
fn a_link_left_halfway_is_undone() {
    let (a, b) = two("half");
    let (on_a, on_b) = (a.client(), b.client());
    let accepted = give((&b, &on_b), (&a, &on_a));
    assert!(State::parse(&accepted).is_some(), "{accepted}");
    assert_eq!(a.kept(), ["peers/two.app"]);
    drop(on_a);
    until("undone when who began it left", || a.kept().is_empty());
    until("and its intercom stopped", || {
        a.read("serve.log") == "stopped\n"
    });
    // The other's server stopped halfway: undone when it is back.
    assert_eq!(b.kept(), ["devices/one.app"]);
    let pid = std::fs::read_to_string(b.dir.join("state/server.log")).unwrap();
    assert!(!pid.contains("topsecret"));
    b.stop();
    let on_b = b.client();
    until("undone after a restart", || b.kept().is_empty());
    until("and said", || state(&on_b).links.is_empty());
}

#[test]
fn each_failure_is_said_by_its_code() {
    let (a, b) = two("fail");
    let (on_a, on_b) = (a.client(), b.client());
    let code = |message: &Value| intercom::failure(message).map(|(code, _)| code.to_string());

    a.put("old", "");
    assert_eq!(code(&ask(&on_a, Ask::Start)).as_deref(), Some("old_shell"));
    a.take("old");
    a.put("fail-serve", "");
    assert_eq!(
        code(&ask(&on_a, Ask::Start)).as_deref(),
        Some("not_running")
    );
    a.take("fail-serve");
    a.put("check", "timeout");
    let accepted = give((&b, &on_b), (&a, &on_a));
    assert_eq!(code(&accepted).as_deref(), Some("firewall"));
    // It can't be finished as if it had worked with nothing given.
    let stranger = Ask::Finish {
        address: "100.64.0.9".parse().unwrap(),
    };
    assert_eq!(code(&ask(&on_a, stranger)).as_deref(), Some("broken"));
    done(&on_a, Ask::Stop { address: b.address });
    assert!(a.kept().is_empty());

    std::fs::write(a.dir.join("status.json"), r#"{"BackendState":"Stopped"}"#).unwrap();
    assert_eq!(code(&ask(&on_a, Ask::Start)).as_deref(), Some("no_tailnet"));
    assert_eq!(state(&on_a).address, None);
}

#[test]
fn an_intercom_that_dies_comes_back_a_few_times_and_then_says_so() {
    let (a, b) = two("dies");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));
    until("reached", || a.read("asked") == "on project\n");
    let kill = || {
        let pids = a.read("serve.pids");
        let pid = pids.lines().last().unwrap();
        assert!(
            Command::new("kill")
                .args(["-9", pid])
                .status()
                .unwrap()
                .success()
        );
    };
    kill();
    until("served again", || a.read("serve.pids").lines().count() == 2);
    until("reached again", || {
        a.read("asked") == "on project\non project\n"
    });
    a.put("fail-serve", "");
    kill();
    until("said", || {
        state(&on_a).failed.as_deref() == Some("not_running")
    });
    let tried = a.read("argv").matches("intercom serve").count();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(a.read("argv").matches("intercom serve").count(), tried);
    // It is still on: starting it again is all it takes.
    a.take("fail-serve");
    assert_eq!(done(&on_a, Ask::Start).failed, None);
}

#[test]
fn an_intercom_that_listens_and_dies_is_not_restarted_for_ever() {
    let (a, b) = two("loops");
    let (on_a, on_b) = (a.client(), b.client());
    a.put("dies", "");
    turn_on((&a, &on_a), (&b, &on_b));
    until("said", || {
        state(&on_a).failed.as_deref() == Some("not_running")
    });
    let served = || a.read("serve.pids").lines().count();
    let tried = served();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(served(), tried, "it gave up");
    assert!(tried <= 6, "{tried}");
    // It is still on: starting it again is all it takes.
    a.take("dies");
    assert_eq!(done(&on_a, Ask::Start).failed, None);
}

/// The intercom a person started on `machine`, as others see it: its socket
/// and, where the server would have its own, its port.
struct Theirs {
    _socket: std::os::unix::net::UnixListener,
    port: Option<std::net::TcpListener>,
}

impl Theirs {
    fn start(machine: &Machine) -> Self {
        machine.put("theirs", "");
        // Any free port: a fixed one may be some other connection's.
        let listener = std::net::TcpListener::bind((machine.address, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::create_dir_all(machine.dir.join("state")).unwrap();
        let saved = json!({"port": port, "machines": []}).to_string();
        std::fs::write(machine.dir.join("state/intercom.json"), saved).unwrap();
        let socket = machine.dir.join("home/theirs.sock");
        Self {
            _socket: std::os::unix::net::UnixListener::bind(socket).unwrap(),
            port: Some(listener),
        }
    }
}

/// `machine`'s server ends with no chance to stop anything: its intercom's
/// process, which lives on.
fn hard_stop(machine: &Machine) -> String {
    let server = machine.read("server.pid");
    kill("-9", server.trim());
    until("the server is gone", || !alive(server.trim()));
    let pids = machine.read("serve.pids");
    let orphan = pids.lines().last().unwrap().to_string();
    assert!(alive(&orphan));
    orphan
}

fn kill(signal: &str, pid: &str) {
    let killed = Command::new("kill").args([signal, pid]).status().unwrap();
    assert!(killed.success());
}

fn alive(pid: &str) -> bool {
    let asked = Command::new("kill").args(["-0", pid]).output().unwrap();
    asked.status.success()
}

#[test]
fn an_intercom_left_by_a_hard_stop_is_known_as_its_own() {
    let (a, b) = two("orphan");
    let (on_a, on_b) = (a.client(), b.client());
    turn_on((&a, &on_a), (&b, &on_b));
    drop(on_a);
    let orphan = hard_stop(&a);
    let on_a = a.client();
    until("its own again", || {
        a.read("serve.pids").lines().count() == 2
    });
    assert!(!alive(&orphan));
    until("on", || state(&on_a).links.len() == 1);
    assert!(!state(&on_a).by_hand);
    done(&on_a, Ask::Stop { address: b.address });
    let last = a.read("serve.pids");
    until("stopped", || !alive(last.lines().last().unwrap()));
}

#[test]
fn a_process_that_may_not_be_its_own_is_left_alone() {
    let (a, b) = two("doubt");
    let (on_a, on_b) = (a.client(), b.client());
    turn_on((&a, &on_a), (&b, &on_b));
    drop(on_a);
    let orphan = hard_stop(&a);
    // The number is the one it had, and the process began at another time.
    let file = a.dir.join("state/intercom.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["serve"]["pid"].to_string(), orphan);
    saved["serve"]["since"] = json!("another time");
    std::fs::write(&file, saved.to_string()).unwrap();
    a.put("theirs", "");
    let on_a = a.client();
    until("taken as a person's", || state(&on_a).by_hand);
    done(&on_a, Ask::Stop { address: b.address });
    std::thread::sleep(Duration::from_millis(500));
    let left = alive(&orphan);
    kill("-9", &orphan);
    assert!(left);
}

#[test]
fn what_a_person_turned_on_by_hand_stays() {
    let (a, b) = two("hand");
    let _theirs = Theirs::start(&a);
    // Even under the name this server would give it.
    a.put("by-hand", "project\n");
    a.put("peers/two", "by hand\n");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));
    assert!(state(&on_a).by_hand);
    until("asked", || a.read("argv").contains("trust two.app"));
    std::thread::sleep(Duration::from_millis(800));
    done(&on_a, Ask::Stop { address: b.address });
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(a.read("asked"), "", "its alias is its own");
    assert_eq!(a.read("serve.log"), "", "and so is its intercom");
    assert_eq!(a.kept(), ["peers/two"]);
}

#[test]
fn an_unreadable_switch_is_off_and_says_so() {
    let (a, b) = two("torn");
    let (on_a, on_b) = (a.client(), b.client());
    turn_on((&a, &on_a), (&b, &on_b));
    a.put("peers/two", "by hand\n");
    drop(on_a);
    a.stop();
    std::fs::write(a.dir.join("state/intercom.json"), "{torn").unwrap();
    let served = a.read("serve.pids").lines().count();
    let on_a = a.client();
    let now = state(&on_a);
    assert!(now.unreadable && now.links.is_empty(), "{now:?}");
    until("what it linked is gone", || a.kept() == ["peers/two"]);
    assert_eq!(a.read("serve.pids").lines().count(), served);
}

#[test]
fn unreadable_links_are_taken_back_before_anything_else() {
    let (a, b) = two("stuck");
    let (on_a, on_b) = (a.client(), b.client());
    turn_on((&a, &on_a), (&b, &on_b));
    drop(on_a);
    a.stop();
    let file = a.dir.join("state/intercom.json");
    std::fs::write(&file, "{torn").unwrap();
    a.put("stuck", "");
    let served = a.read("serve.pids").lines().count();
    let on_a = a.client();
    for step in [
        Ask::Start,
        Ask::Invite {
            address: b.address,
            name: "two".into(),
        },
        Ask::Stop { address: b.address },
    ] {
        let refused = ask(&on_a, step);
        assert_eq!(
            intercom::failure(&refused).map(|(code, _)| code),
            Some("broken")
        );
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{torn");
    assert_eq!(a.read("serve.pids").lines().count(), served);
    assert_eq!(a.kept().len(), 3);
    // Once they can be, a new link starts from nothing.
    a.take("stuck");
    done(&on_a, Ask::Start);
    assert!(a.kept().is_empty());
}

#[test]
fn a_machine_under_the_name_of_another_takes_its_place_whole() {
    let (a, b) = two("same");
    let (on_a, on_b) = (a.client(), b.client());
    turn_on((&a, &on_a), (&b, &on_b));
    let other: IpAddr = "100.64.0.9".parse().unwrap();
    let invite = |address| Ask::Invite {
        address,
        name: "two".into(),
    };
    // What can't be taken back isn't forgotten.
    a.put("stuck", "");
    assert!(intercom::failure(&ask(&on_a, invite(other))).is_some());
    let links = state(&on_a).links;
    assert_eq!((links.len(), links[0].address), (1, b.address));
    assert!(a.kept().contains(&"devices/two.app".to_string()));
    a.take("stuck");
    let links = done(&on_a, invite(other)).links;
    assert_eq!((links.len(), links[0].address), (1, other));
    assert_eq!(a.kept(), ["devices/two.app"]);
}

#[test]
fn who_leaves_while_it_starts_leaves_nothing_open() {
    let (a, _b) = two("gone");
    let on_a = a.client();
    a.put("slow-help", "");
    on_a.send(&Ask::Start.message("i1")).unwrap();
    until("asked", || a.read("argv").contains("--help"));
    drop(on_a);
    std::thread::sleep(Duration::from_millis(3500));
    let served = a.read("serve.pids").lines().count();
    let stopped = a.read("serve.log").lines().count();
    assert_eq!(served, stopped, "it still listens");
}

#[test]
fn a_server_that_stops_while_it_closes_its_intercom_waits_for_it() {
    let (a, _b) = two("closing");
    let on_a = a.client();
    done(&on_a, Ask::Start);
    // Its leaving closes it, at the same time as the server's own stop.
    drop(on_a);
    a.stop();
    let left = alive(a.read("serve.pids").trim());
    if left {
        kill("-9", a.read("serve.pids").trim());
    }
    assert!(!left, "it was left running");
}

#[test]
fn an_intercom_that_ends_while_a_session_answers_is_asked_again() {
    let (a, b) = two("while");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    a.put("slow-on", "3");
    turn_on((&a, &on_a), (&b, &on_b));
    until("asking", || a.read("slow-on").is_empty());
    kill("-9", a.read("serve.pids").trim());
    until("asked again", || {
        a.read("asked") == "on project\non project\n"
    });
}

#[test]
fn an_agent_that_answers_too_late_is_still_known_as_its_own() {
    let (a, b) = two("late");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    a.put("slow-on", "32");
    turn_on((&a, &on_a), (&b, &on_b));
    until_in(60, "asked", || a.read("asked").contains("on project\n"));
    // Past the next try.
    std::thread::sleep(Duration::from_secs(7));
    done(&on_a, Ask::Stop { address: b.address });
    until("turned off", || a.read("asked").ends_with("off\n"));
}

/// An agent that fails to turn itself off is asked again, and the intercom
/// stops after it.
#[test]
fn a_session_that_could_not_be_turned_off_is_asked_again() {
    let (a, b) = two("off");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));
    until("reached", || a.read("asked") == "on project\n");
    a.put("fail-off", "");
    done(&on_a, Ask::Stop { address: b.address });
    until("turned off", || a.read("asked") == "on project\noff\n");
    until("stopped", || a.read("serve.log") == "stopped\n");
}

/// Turned off while its agent is still turning on, a session is turned off
/// once it answers, and the intercom stops after it.
#[test]
fn a_session_still_turning_on_is_turned_off() {
    let (a, b) = two("turning");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    a.put("slow-on", "2");
    turn_on((&a, &on_a), (&b, &on_b));
    until("asking", || a.read("slow-on").is_empty());
    done(&on_a, Ask::Stop { address: b.address });
    until("turned off", || a.read("asked") == "on project\noff\n");
    until("stopped", || a.read("serve.log") == "stopped\n");
}

/// A session whose turning off got no thread is asked again, and the intercom
/// stops after it. Root has no such limit.
#[cfg(target_os = "linux")]
#[test]
fn a_session_the_system_gave_no_thread_is_asked_again() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let (a, b) = two("thread");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    a.put("hold-on", "yes");
    turn_on((&a, &on_a), (&b, &on_b));
    until("asking", || a.read("hold-on").is_empty());
    done(&on_a, Ask::Stop { address: b.address });
    let limit = NoThreads::for_server(&a);
    a.take("hold-on");
    let log = a.dir.join("state/server.log");
    until("got no thread", || {
        std::fs::read_to_string(&log).is_ok_and(|log| log.contains("intercom: session"))
    });
    drop(limit);
    until("turned off", || a.read("asked") == "on project\noff\n");
    until("stopped", || a.read("serve.log") == "stopped\n");
}

/// While it lives, a server can't start a thread or a process.
#[cfg(target_os = "linux")]
struct NoThreads {
    server: i32,
    had: u64,
}

#[cfg(target_os = "linux")]
impl NoThreads {
    fn for_server(machine: &Machine) -> Self {
        let server = machine.read("server.pid").trim().parse().unwrap();
        let had = limit_threads(server, 0).unwrap();
        Self { server, had }
    }
}

#[cfg(target_os = "linux")]
impl Drop for NoThreads {
    fn drop(&mut self) {
        let _ = limit_threads(self.server, self.had);
    }
}

/// Let `pid` start no thread or process past `most` of its user's; what it
/// had.
#[cfg(target_os = "linux")]
fn limit_threads(pid: i32, most: u64) -> std::io::Result<u64> {
    let mut limit = libc::rlimit64 {
        rlim_cur: 0,
        rlim_max: 0,
    };
    let kind = libc::RLIMIT_NPROC;
    // SAFETY: `limit` outlives both calls, which only fill or read it.
    let failed = unsafe {
        libc::prlimit64(pid, kind, std::ptr::null(), &mut limit) != 0 || {
            let had = std::mem::replace(&mut limit.rlim_cur, most);
            let failed = libc::prlimit64(pid, kind, &limit, std::ptr::null_mut()) != 0;
            limit.rlim_cur = had;
            failed
        }
    };
    if failed {
        return Err(std::io::Error::last_os_error());
    }
    Ok(limit.rlim_cur)
}

/// A machine whose access couldn't be taken away is cut off at once, without
/// waiting for a session that is still turning on.
#[test]
fn a_machine_that_may_still_have_access_is_cut_off_at_once() {
    let (a, b) = two("access");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    a.put("slow-on", "5");
    turn_on((&a, &on_a), (&b, &on_b));
    until("asking", || a.read("slow-on").is_empty());
    a.put("stuck", "");
    let stop = || ask(&on_a, Ask::Stop { address: b.address });
    let failed = intercom::failure(&stop()).map(|(code, _)| code.to_string());
    assert_eq!(failed.as_deref(), Some("broken"));
    assert_eq!(a.read("serve.log"), "stopped\n");
    assert_eq!(a.read("asked"), "", "the session is still turning on");
    until("turned off", || a.read("asked") == "on project\noff\n");
    // Asking again takes the rest away.
    a.take("stuck");
    assert_eq!(State::parse(&stop()).unwrap().links, []);
    assert!(a.kept().is_empty());
}

/// Turned on again before its agent turned off, a session is asked again: the
/// intercom it was in was cut off.
#[test]
fn a_session_of_an_intercom_cut_off_is_asked_again() {
    let (a, b) = two("again");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));
    until("reached", || a.read("asked") == "on project\n");
    a.put("stuck", "");
    a.put("fail-off", "");
    let stopped = ask(&on_a, Ask::Stop { address: b.address });
    assert!(intercom::failure(&stopped).is_some(), "{stopped}");
    assert_eq!(a.read("serve.log"), "stopped\n");
    until("refused", || !a.dir.join("home/fail-off").exists());
    a.take("stuck");
    turn_on((&a, &on_a), (&b, &on_b));
    until("asked again", || {
        let asked = a.read("asked");
        asked.lines().filter(|line| *line == "on project").count() == 2
    });
}

/// An off that couldn't be saved is saved by the next one: a restart would
/// bring the link back otherwise.
#[test]
fn an_off_that_could_not_be_saved_is_saved_by_the_next() {
    let (a, b) = two("unsaved");
    // A person's intercom, which isn't stopped, so nothing else saves it.
    let _theirs = Theirs::start(&a);
    let (on_a, on_b) = (a.client(), b.client());
    turn_on((&a, &on_a), (&b, &on_b));
    let file = a.dir.join("state/intercom.json");
    let on = std::fs::read_to_string(&file).unwrap();
    // Nothing takes the place of a folder.
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let stop = || ask(&on_a, Ask::Stop { address: b.address });
    let failed = intercom::failure(&stop()).map(|(code, _)| code.to_string());
    assert_eq!(failed.as_deref(), Some("broken"));
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, on).unwrap();
    assert_eq!(State::parse(&stop()).unwrap().links, []);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["machines"], json!([]));
}

#[test]
fn a_persons_intercom_that_ends_is_replaced() {
    let (a, b) = two("ends");
    let theirs = Theirs::start(&a);
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    let sides = [((&a, &on_a), (&b, &on_b)), ((&b, &on_b), (&a, &on_a))];
    for (giver, holder) in sides {
        give(giver, holder);
    }
    // A link that takes its time is still one.
    std::thread::sleep(Duration::from_secs(32));
    for ((_, client), (other, _)) in sides {
        let address = other.address;
        done(client, Ask::Finish { address });
    }
    until("reached", || a.read("asked") == "on project\n");
    assert!(state(&on_a).by_hand);
    a.take("theirs");
    drop(theirs);
    until_in(45, "its own", || a.read("serve.pids").lines().count() == 1);
    until("reached again", || {
        a.read("asked") == "on project\non project\n"
    });
    assert!(!state(&on_a).by_hand);
}

#[test]
fn a_persons_intercom_at_another_address_is_said_and_left_alone() {
    let (a, b) = two("away");
    let mut theirs = Theirs::start(&a);
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));
    until("reached", || a.read("asked") == "on project\n");
    let served = || a.read("argv").matches("serve --bind").count();
    let before = served();
    // Nobody can write to it at this machine's address now.
    theirs.port = None;
    until_in(45, "said", || {
        state(&on_a).failed.as_deref() == Some("by_hand_elsewhere")
    });
    std::thread::sleep(Duration::from_secs(32));
    assert_eq!(served(), before, "it is alive: nothing starts");
    assert_eq!(a.read("asked"), "on project\n", "nor is asked again");
    assert!(state(&on_a).by_hand);
    // And a link can't start with one there.
    let refused = ask(&on_a, Ask::Start);
    assert_eq!(
        intercom::failure(&refused).map(|(code, _)| code),
        Some("by_hand_elsewhere")
    );
}

#[test]
fn an_agent_too_old_to_be_reached_is_counted() {
    let (a, b) = two("aged");
    a.put("old-agent", "");
    let (on_a, on_b) = (a.client(), b.client());
    a.open(&on_a);
    turn_on((&a, &on_a), (&b, &on_b));
    until("counted", || state(&on_a).old_sessions == 1);
}
