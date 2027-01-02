//! Running the server: in the background on demand (`start`, which `stdio`
//! uses too), stopping it, asking how it is, and starting it with the
//! machine or the session (`install`):
//!
//! - Linux: a systemd user service, at boot and, with linger, while the
//!   account is logged out.
//! - macOS: a launchd agent in `~/Library/LaunchAgents`, at login, kept
//!   alive.
//! - Windows: `gentle-shell-server start` in the account's `Run` key, at
//!   sign-in. No administrator is needed for any of them.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use pi_rpc::remote::{Connection, plain, relay};
use serde_json::json;

use crate::bridge;
use crate::host::Options;
use crate::local;
use crate::paths::{self, Paths};
use crate::web;

/// The systemd user unit (Linux).
const UNIT: &str = "gentle-shell-server.service";
/// The launchd agent's label (macOS).
const LABEL: &str = "dev.gentle-shell.server";
/// The `Run` value (Windows).
const RUN_VALUE: &str = "Gentle Shell Server";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// How long the server may take to answer a client here.
const ANSWER_DEADLINE: Duration = Duration::from_secs(10);

/// How long the server may take to say `hello` to a client here, as the
/// desktop waits: it says it once its saved sessions are back, and a bot's
/// may take `host::RESTORE_FILE_DEADLINE`.
const HELLO_DEADLINE: Duration = Duration::from_secs(30);

/// How long the server may take to stop: its agents have that of
/// `Server::stop` to end their turns, name their conversations and exit.
const STOP_DEADLINE: Duration = Duration::from_secs(30);

/// What an SSH session sets to say "you are inside me". The server outlives
/// whatever started it, which is often `stdio` run over SSH by another
/// machine's Desktop, so it never keeps them: its sessions, local ones
/// included, and the tools they run would otherwise all believe they run
/// over SSH (the Antigravity CLI, say, then leaves the OS keyring).
const SSH_SESSION_ENV: [&str; 4] = [
    "SSH_CLIENT",
    "SSH_CONNECTION",
    "SSH_TTY",
    "SSH_ORIGINAL_COMMAND",
];

/// The agent an SSH session forwards (`ForwardAgent`): another machine's
/// keys, and a socket that is gone once that session ends. A server started
/// from inside an SSH session never keeps it, so its sessions don't sign with
/// the client's keys and then fail on a dead socket (issue #1081); one started
/// locally keeps the user's own agent. `start` leaves it out of the server it
/// starts; `run` drops it itself ([`drop_forwarded_agent`]).
const FORWARDED_AGENT: &str = "SSH_AUTH_SOCK";

/// Drop the forwarded agent from this process's environment when it runs
/// inside an SSH session, so nothing it starts inherits it: what `run` does
/// before serving, as `start` does for the server it starts.
///
/// Call it while this process has a single thread: changing the environment
/// is only sound when no other thread reads it.
pub fn drop_forwarded_agent() {
    if inside_ssh(|name| std::env::var_os(name)) {
        // SAFETY: only `run` calls it, from `main`, before `host::serve`
        // (or anything else) starts a thread.
        unsafe { std::env::remove_var(FORWARDED_AGENT) };
    }
}

/// The launch agent's variable for the PATH `install` read ([`plist_text`]).
/// Not `PATH`: `run` searches it only while the login shell can't be read
/// ([`use_installed_path`]), so the login shell doesn't inherit it, a
/// folder removed from the login shell isn't searched once it answers, and
/// the Tailscale CLI that names tailnet callers is never taken from it.
const INSTALLED_PATH: &str = "GENTLE_SHELL_SERVER_PATH";

/// Search the PATH `install` kept in the launch agent, if any, while the
/// login shell can't be read (right after login it can time out, #1440):
/// what `run` does before serving.
pub fn use_installed_path() {
    pi_rpc::set_path_fallback(std::env::var_os(INSTALLED_PATH));
}

/// Whether the process starting the server runs inside an SSH session.
fn inside_ssh(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    ["SSH_CONNECTION", "SSH_CLIENT"]
        .into_iter()
        .any(|name| var(name).is_some_and(|value| !value.is_empty()))
}

/// Start a server with `options` in the background unless one answers at
/// the endpoint (whatever its options; phone access options given are then
/// not applied, and it says so). `true` when this started one; it listens
/// once this returns. The server keeps the phone access options in
/// `web.json` itself, once it owns the state: of two started at once, only
/// the one that serves keeps its own.
pub fn start(paths: &Paths, options: &Options) -> Result<bool> {
    paths.create()?;
    if local::lock_held(paths) || local::answers(paths) {
        if options.web.is_some() || options.proxy.is_some() {
            eprintln!(
                "a server is already running here; its phone access settings were not \
                 changed: change them in Desktop, or stop it and start again"
            );
        }
        return Ok(false);
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&paths.log)
        .with_context(|| format!("could not open {}", paths.log.display()))?;
    let exe = std::env::current_exe()?;
    let mut command = Command::new(exe);
    command
        .arg("run")
        .args(options.args())
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    if inside_ssh(|name| std::env::var_os(name)) {
        command.env_remove(FORWARDED_AGENT);
    }
    for name in SSH_SESSION_ENV {
        command.env_remove(name);
    }
    let mut child = spawn_detached(&mut command).context("could not start the server")?;
    wait_for_started(
        paths,
        || Ok(child.try_wait()?.map(|status| status.to_string())),
        ANSWER_DEADLINE,
    )
}

fn wait_for_started(
    paths: &Paths,
    mut poll_exit: impl FnMut() -> std::io::Result<Option<String>>,
    deadline: Duration,
) -> Result<bool> {
    let mut exited = None;
    let until = Instant::now() + deadline;
    while Instant::now() < until {
        if local::lock_held(paths) && local::connect(paths).is_ok() {
            return Ok(exited.is_none());
        }
        if exited.is_none() {
            exited = poll_exit()?;
        }
        if let Some(status) = &exited
            && !local::lock_held(paths)
            && !local::bind_in_progress(paths)
        {
            bail!(
                "the server stopped at once ({status}); see {}",
                paths.log.display()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    match bridge::wait_for(paths, Duration::from_millis(250)) {
        Ok(_) => Ok(exited.is_none()),
        Err(error) => match exited {
            Some(status) => bail!(
                "the server stopped at once ({status}); see {}",
                paths.log.display()
            ),
            None => Err(error),
        },
    }
}

/// Keep the phone access switch (`--web`, switched on at its port) and the
/// proxy settings `options` give (checked when they were parsed) in
/// `web.json`, either kept as saved when not given; the options for the
/// service `install` sets up, without them. The server reads `web.json` at
/// every start, so a service restarted later keeps a change made since from
/// Gentle Shell Desktop instead of going back to the options it was
/// installed with. Saved proxy settings that can't be used are not replaced
/// by the default ones: that fails, saying why, before `stop` runs. Once
/// `stop` returns, what `options` give is saved again over what `web.json`
/// says then: the switch only with `--web`, the proxy settings only when
/// given; what they leave out stays as the stopped server last saved it.
/// When it needs something from `web.json` then and can't read it, it is
/// gone, or its proxy settings can't be used, it fails saying the server was
/// stopped, and leaves the file as it is.
fn save_web_options(
    paths: &Paths,
    options: &Options,
    stop: impl FnOnce() -> Result<()>,
) -> Result<Options> {
    let mut service = options.clone();
    let (port, given) = (service.web.take(), service.proxy.take());
    if port.is_none() && given.is_none() {
        stop()?;
        return Ok(service);
    }
    let file = paths.dir.join("web.json");
    let on = port.map(|port| crate::tailnet::Switch {
        enabled: true,
        port,
    });
    let (switch, saved) = web::read_settings(&file, web::DEFAULT_PORT);
    let switch = on.unwrap_or(switch);
    // The saved owner changed with the settings given: the phones enrolled
    // for the old one are not the new owner's, and hear no more of its
    // sessions.
    let owner_changed = match (&given, &saved) {
        (Some(proxy), Ok(saved)) => saved.identity() != proxy.identity(),
        // Settings that can't be used are replaced by the ones given.
        (Some(_), Err(_)) => true,
        (None, _) => false,
    };
    let proxy = match &given {
        Some(proxy) => proxy.clone(),
        None => saved.map_err(|why| anyhow!(why))?,
    };
    // The saved owner changed with the settings given: the phones enrolled
    // for the old one are not the new owner's. Their subscriptions are
    // cleared for good before anything is accepted — before the server is
    // stopped and before `web.json` is touched — so a restart can never
    // load them again; a clearing that can't be persisted refuses the
    // change.
    if owner_changed {
        web::clear_subscriptions(&paths.dir)
            .with_context(|| "could not clear the push subscriptions of the previous owner")?;
    }
    web::write_settings(&file, switch, &proxy).with_context(|| {
        format!(
            "could not save the phone access settings in {}",
            file.display()
        )
    })?;
    stop()?;
    // The stopped server kept the old owner's subscriptions in memory and
    // could write them back until it was gone.
    if owner_changed {
        web::clear_subscriptions(&paths.dir).with_context(|| {
            format!(
                "stopped any server running here, but could not clear the push \
                 subscriptions of the previous owner in {}",
                paths.dir.join("web-push.json").display()
            )
        })?;
    }
    // The stopped server could write `web.json` until it was gone (a change
    // from Desktop): what was given wins over it, the rest stays. What it
    // leaves out is not made up when `web.json` can't be read then, nor when
    // it is gone: the save above wrote it, so something removed it.
    let (switch, proxy) = match (on, given) {
        (Some(switch), Some(proxy)) => (switch, proxy),
        (on, given) => {
            let (switch, mut saved) = web::read_settings(&file, web::DEFAULT_PORT);
            if matches!(file.try_exists(), Ok(false)) {
                saved = Err("it is gone".into());
            }
            let proxy = saved.map_err(|why| {
                anyhow!(
                    "stopped any server running here, but could not read the phone access \
                     settings saved in {}: {why}",
                    file.display()
                )
            })?;
            (on.unwrap_or(switch), given.unwrap_or(proxy))
        }
    };
    web::write_settings(&file, switch, &proxy).with_context(|| {
        format!(
            "stopped any server running here, but could not save the phone access \
             settings in {}",
            file.display()
        )
    })?;
    Ok(service)
}

/// Start `command` so that it outlives what started it: an SSH session or a
/// terminal ending doesn't take it along.
fn spawn_detached(command: &mut Command) -> std::io::Result<std::process::Child> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        command.spawn()
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // Out of the job OpenSSH (or a terminal) closes with the session,
        // when the job allows it; otherwise as before.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        keep_std_handles_here();
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        command.spawn().or_else(|_| {
            command.creation_flags(flags);
            command.spawn()
        })
    }
}

/// Keep this process's stdin, stdout and stderr out of the server it starts.
/// `Command` starts a child with `bInheritHandles`, so Windows gives it every
/// inheritable handle of this process, not only the three it is handed, and
/// ours are inheritable: an SSH session's channel (`stdio`), or the pipes of
/// whoever reads this command's output (`start`). The server would hold them
/// open as long as it runs, and that reader would never see them end. This
/// process goes on using them. A handle that fails to change (none, with no
/// console) has no reader to keep waiting.
#[cfg(windows)]
fn keep_std_handles_here() {
    use std::os::windows::io::AsRawHandle as _;
    use std::os::windows::raw::HANDLE;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetHandleInformation(handle: HANDLE, mask: u32, flags: u32) -> i32;
    }
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    let handles = [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: the call only clears the inheritance flag of a handle; one
        // that isn't open (null, or none) makes it fail and changes nothing.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// Whether a server runs here, answering or not. On Windows a taken port
/// proves nothing (a program that isn't ours may have it since the server
/// exited), so there only the server's lock does.
fn runs(paths: &Paths) -> bool {
    local::lock_held(paths) || (cfg!(unix) && local::connect(paths).is_ok())
}

/// Ask the server to stop its sessions and exit, and wait until it has. One
/// that runs without answering is an error, never "not running": its
/// sessions are still there.
pub fn stop(paths: &Paths) -> Result<()> {
    let connection = match connect(paths) {
        Ok(connection) => connection,
        Err(error) => {
            // One already on its way out stops answering before it is gone.
            let until = Instant::now() + ANSWER_DEADLINE;
            while runs(paths) {
                if Instant::now() >= until {
                    bail!("the server runs but was not stopped: {error:#}");
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            println!("not running");
            return Ok(());
        }
    };
    connection.send(&json!({"type": "stop_server"}))?;
    let until = Instant::now() + STOP_DEADLINE;
    while local::connect(paths).is_ok() || local::lock_held(paths) {
        if Instant::now() >= until {
            bail!("the server did not stop within {STOP_DEADLINE:?}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("stopped");
    Ok(())
}

pub fn status(paths: &Paths) -> Result<()> {
    let connection = match connect(paths) {
        Ok(connection) => connection,
        Err(error) if runs(paths) => {
            println!("running, but it could not be asked: {error:#}");
            return Ok(());
        }
        Err(error) => {
            println!("not running ({error:#})");
            return Ok(());
        }
    };
    connection.send(&json!({"type": "list"}))?;
    let list = plain::first_message(&connection, ANSWER_DEADLINE)
        .ok_or_else(|| anyhow!("the server did not list its sessions"))?;
    let sessions = list["sessions"].as_array().cloned().unwrap_or_default();
    println!(
        "running; endpoint {}; {} session(s)",
        paths.endpoint.display(),
        sessions.len()
    );
    for session in sessions {
        println!(
            "  {}  {}  {}",
            session["id"].as_str().unwrap_or_default(),
            session["title"].as_str().unwrap_or_default(),
            session["cwd"].as_str().unwrap_or_default()
        );
    }
    // Whether it serves the phone, never where: the prefix is secret, and
    // this output ends up pasted in bug reports. `phone-url` says where.
    if let Ok(web) = web_status(&connection) {
        if !web.on {
            // A save the server couldn't write is told even while phone
            // access is off, as the page does.
            if let Some(line) = off_error_text(&web) {
                println!("{line}");
            }
        } else {
            match status_error_text(&web) {
                Some(line) => println!("{line}"),
                None => println!(
                    "phone access: serving; `gentle-shell-server phone-url` says how to reach it"
                ),
            }
        }
    }
    Ok(())
}

/// `phone-url`: how the phone reaches this machine (the `tailscale serve`
/// command with the secret prefix, then the address to open on it; with a
/// public host set, where the proxy forwards to and `https://<host>/<prefix>/`),
/// or why
/// it can't. It fails when no server answers, and never starts one.
pub fn phone_url(paths: &Paths) -> Result<()> {
    let connection = connect(paths).map_err(|error| {
        anyhow!(
            "no server runs here ({error:#}); `gentle-shell-server start --web` starts one \
             serving the phone"
        )
    })?;
    let web = web_status(&connection)?;
    if !web.on {
        if let Some(why) = off_error_text(&web) {
            bail!("{why}");
        }
        bail!(
            "phone access is off; start the server with --web, or switch it on in Gentle Shell \
             Desktop under Configuration > Remote access > Tailnet > Phone access"
        );
    }
    if let Some(error) = phone_url_error_text(&web) {
        bail!("{error}");
    }
    print!(
        "{}",
        phone_text(&web, || {
            crate::tailnet::Tailscale::find()
                .and_then(|tailscale| tailscale.status())
                .ok()
                .and_then(|status| status.name)
        })
    );
    Ok(())
}

/// What `phone-url` prints for phone access serving as `web` says; `name`
/// is this machine's MagicDNS name, asked only for `tailscale serve`.
fn phone_text(web: &relay::WebStatus, name: impl FnOnce() -> Option<String>) -> String {
    let mut text = String::new();
    // Where it listens: the bind address, else loopback (`127.0.0.1`); an
    // IPv6 address in brackets.
    let behind = std::net::SocketAddr::from((
        web.proxy
            .bind
            .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
        web.port,
    ));
    // Behind the owner's own proxy, which serves it under its public host.
    if let Some(host) = &web.proxy.host {
        text.push_str(&format!(
            "Forward https://{host}/{prefix}/ on your reverse proxy to \
             http://{behind}/{prefix}/\n",
            prefix = web.prefix
        ));
        if web.proxy.identity_header.is_some() {
            text.push_str(&format!(
                "Then open https://{host}/{prefix}/ on your phone, signed in through your proxy \
                 as the owner.\n",
                prefix = web.prefix
            ));
        } else {
            text.push_str(&format!(
                "Then open https://{host}/{prefix}/ on your phone. With no identity header it \
                 answers to this machine's owner in Tailscale, or, with --web-local, to anyone \
                 your proxy forwards from this machine: then only the secret prefix and your \
                 network protect it.\n",
                prefix = web.prefix
            ));
        }
        return text;
    }
    // `tailscale serve` sends `Tailscale-User-Login` and no other identity
    // header: through it, another one would leave every request refused.
    if let Some(header) = web.proxy.identity_header.as_deref()
        && !header.eq_ignore_ascii_case("Tailscale-User-Login")
    {
        text.push_str(&format!(
            "Tailscale Serve doesn't send the {header} header, so every request through it \
             would get 403.\nSet --web-host and forward through your reverse proxy to \
             http://{behind}/{prefix}/.\nTo use Tailscale instead, clear the proxy settings in \
             Desktop, or replace them, for example: gentle-shell-server install --web \
             --web-bind=127.0.0.1 (proxy options given replace the saved ones; leaving them out \
             of a later command doesn't clear them).\n",
            prefix = web.prefix
        ));
        return text;
    }
    // `tailscale serve --bg` serves HTTPS on this machine's MagicDNS name.
    let open = name().map_or_else(
        || "this machine's tailnet address (https://<machine>.<tailnet>.ts.net/)".to_string(),
        |name| format!("https://{name}/"),
    );
    text.push_str(&format!(
        "Run this once on this machine:\n  tailscale serve --bg http://{behind}/{}\n",
        web.prefix
    ));
    text.push_str(&format!(
        "Then open {open} on your phone, on the same tailnet, signed in to Tailscale as this \
         machine's owner.\n"
    ));
    text
}

/// How `status` and `phone-url` word phone access that is off while `web`
/// carries an error: a save the server couldn't write — an enable or a
/// change tried from the page — or saved proxy settings that can't be
/// used. `None` without an error.
fn off_error_text(web: &relay::WebStatus) -> Option<String> {
    Some(format!("phone access is off: {}", web.error.as_deref()?))
}

/// How `status` words phone access's error, as `web` says it: a save that
/// failed while the previous listener still runs — the prefix is set only
/// while one runs — could not save the new settings, and phone access is
/// still running with the previous configuration; with no listener, phone
/// access is not serving. `None` without an error.
fn status_error_text(web: &relay::WebStatus) -> Option<String> {
    let error = web.error.as_deref()?;
    Some(if web.prefix.is_empty() {
        format!("phone access: not serving ({error})")
    } else {
        format!(
            "phone access: the new settings could not be saved; it is still running with \
             the previous configuration ({error})"
        )
    })
}

/// How `phone-url` fails for phone access that is on but `web` says carries
/// an error: a save that failed while the previous listener still runs — the
/// prefix is set only while one runs — leaves phone access running with the
/// previous configuration; with no listener, it is not serving. `None`
/// without an error.
fn phone_url_error_text(web: &relay::WebStatus) -> Option<String> {
    let error = web.error.as_deref()?;
    Some(if web.prefix.is_empty() {
        format!("phone access is not serving: {error}")
    } else {
        format!(
            "the new settings could not be saved; phone access is still running with the \
             previous configuration: {error}"
        )
    })
}

/// How the server says phone access stands.
fn web_status(connection: &Connection) -> Result<relay::WebStatus> {
    connection.send(&relay::web(None))?;
    loop {
        let message = plain::first_message(connection, ANSWER_DEADLINE)
            .ok_or_else(|| anyhow!("the server did not say how phone access stands"))?;
        if message["type"] == "hosting" {
            return relay::WebStatus::parse(&message)
                .ok_or_else(|| anyhow!("the server did not say how phone access stands"));
        }
    }
}

/// `list`: this machine's sessions (id, state, title, folder), as a table
/// or, with `json`, a JSON array. It fails when no server answers, and
/// never starts one. Sessions closed with undo are out of it, as out of
/// every list a person sees.
pub fn list(paths: &Paths, json: bool) -> Result<()> {
    let connection = connect(paths).map_err(|error| {
        anyhow!("no server runs here ({error:#}); `gentle-shell-server start` starts one")
    })?;
    connection.send(&json!({"type": "list"}))?;
    let listed = loop {
        let message = plain::first_message(&connection, ANSWER_DEADLINE)
            .ok_or_else(|| anyhow!("the server did not list its sessions"))?;
        if message["type"] == "sessions" {
            break message;
        }
    };
    let sessions: Vec<relay::SessionInfo> = relay::parse_sessions(&listed)
        .into_iter()
        .filter(|session| !session.closed)
        .collect();
    let state = |session: &relay::SessionInfo| match session.activity {
        Some(relay::Activity::Idle) if session.interrupted => "interrupted",
        activity => activity.map_or("", |a| a.as_str()),
    };
    if json {
        let entries: Vec<serde_json::Value> = sessions
            .iter()
            .map(|session| {
                let mut entry = json!({"id": session.id,
                    "state": session.activity.map(|a| a.as_str()),
                    "title": session.title, "cwd": session.cwd});
                if session.interrupted {
                    entry["interrupted"] = json!(true);
                }
                entry
            })
            .collect();
        println!("{}", serde_json::Value::Array(entries));
        return Ok(());
    }
    if sessions.is_empty() {
        println!("no sessions");
        return Ok(());
    }
    let width = |header: &str, column: &dyn Fn(&relay::SessionInfo) -> usize| {
        sessions
            .iter()
            .map(column)
            .chain([header.len()])
            .max()
            .unwrap_or(0)
    };
    let id = width("ID", &|s| s.id.chars().count());
    let states = width("STATE", &|s| state(s).len());
    let title = width("TITLE", &|s| s.title.chars().count());
    println!("{:id$}  {:states$}  {:title$}  CWD", "ID", "STATE", "TITLE");
    for session in &sessions {
        println!(
            "{:id$}  {:states$}  {:title$}  {}",
            session.id,
            state(session),
            session.title,
            session.cwd.as_deref().unwrap_or_default()
        );
    }
    Ok(())
}

/// A client connection to the running server, past `hello`.
fn connect(paths: &Paths) -> Result<Connection> {
    join(local::connect(paths)?)
}

/// A client connection over `socket`, the server's endpoint, past `hello`.
pub fn join(socket: local::LocalStream) -> Result<Connection> {
    let connection = Connection::plain(local::relay_stream(socket), "local".into())?;
    plain::greet(&connection, HELLO_DEADLINE)?
        .ok_or_else(|| anyhow!("the server did not answer"))?;
    Ok(connection)
}

/// Start the server with `options` with the machine or the session, and
/// now; return once it listens. One started by hand is stopped first: it
/// would keep the endpoint. Phone access settings that can't be saved fail
/// before that, stopping and setting up nothing; once it stopped, they are
/// saved again over anything it wrote meanwhile.
pub fn install(paths: &Paths, options: &Options) -> Result<()> {
    let exe = dunce_exe()?;
    paths.create()?;
    let options = &save_web_options(paths, options, || {
        if local::connect(paths).is_ok() {
            stop(paths)?;
        }
        Ok(())
    })?;
    if cfg!(target_os = "linux") {
        install_systemd(paths, &exe, options)?;
    } else if cfg!(target_os = "macos") {
        install_launchd(paths, &exe, options)?;
    } else if cfg!(windows) {
        install_run_key(paths, &exe, options)?;
    } else {
        bail!(
            "install knows systemd, launchd and Windows. Here, have your service manager \
             run `{} run`",
            exe.display()
        );
    }
    // The service manager returns once it started the process, before it
    // listens: `status` right after would say it isn't running.
    bridge::wait_for(paths, ANSWER_DEADLINE)?;
    println!("listening at {}", paths.endpoint.display());
    Ok(())
}

pub fn uninstall(paths: &Paths) -> Result<()> {
    let removed = if cfg!(target_os = "linux") {
        uninstall_systemd()?
    } else if cfg!(target_os = "macos") {
        uninstall_launchd()?
    } else if cfg!(windows) {
        uninstall_run_key()
    } else {
        None
    };
    match removed {
        Some(what) => println!("removed {what}"),
        None => println!("no service installed"),
    }
    if local::connect(paths).is_ok() {
        stop(paths)?;
    }
    Ok(())
}

/// This program, as the service should run it.
fn dunce_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    Ok(std::fs::canonicalize(&exe)
        .map(|path| strip_verbatim(&path))
        .unwrap_or(exe))
}

/// `\\?\C:\…` (what Windows' canonicalize gives) as `C:\…`, which the
/// `Run` key and `cmd` take.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

fn install_systemd(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    systemctl(&["--version"]).context("systemd's systemctl is not available")?;
    let dir = config_dir()?.join("systemd/user");
    std::fs::create_dir_all(&dir)?;
    let unit = dir.join(UNIT);
    // Folders that exist now; `unit_path` keeps the ones a unit can carry.
    let path = unit_path(std::env::split_paths(&pi_rpc::child_path()).filter(|dir| dir.is_dir()));
    std::fs::write(
        &unit,
        unit_text(exe, &options.args(), &paths.log, path.as_deref()),
    )
    .with_context(|| format!("could not write {}", unit.display()))?;
    systemctl(&["daemon-reload"])?;
    // `enable --now` leaves a running server as it was: restart it, so a new
    // binary or new options apply, as launchd's bootout and bootstrap do.
    systemctl(&["enable", UNIT])?;
    systemctl(&["restart", UNIT])?;
    println!(
        "installed {}; the server runs now and at boot",
        unit.display()
    );
    let linger = Command::new("loginctl")
        .arg("enable-linger")
        .status()
        .is_ok_and(|status| status.success());
    if !linger {
        println!(
            "To keep it running while you are logged out, run: sudo loginctl enable-linger {}",
            std::env::var("USER").unwrap_or_else(|_| "$USER".into())
        );
    }
    Ok(())
}

fn uninstall_systemd() -> Result<Option<String>> {
    let unit = config_dir()?.join("systemd/user").join(UNIT);
    if !unit.exists() {
        return Ok(None);
    }
    // Already stopped or never enabled is fine.
    let _ = systemctl(&["disable", "--now", UNIT]);
    std::fs::remove_file(&unit)?;
    let _ = systemctl(&["daemon-reload"]);
    Ok(Some(unit.display().to_string()))
}

fn systemctl(args: &[&str]) -> Result<()> {
    let mut all = vec!["--user"];
    all.extend_from_slice(args);
    run("systemctl", &all)
}

fn config_dir() -> Result<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| paths::home().map(|home| home.join(".config")))
        .ok_or_else(|| anyhow!("no home folder"))
}

/// The unit that runs `exe` as the server with `args`, its output in `log`
/// (as `start` and launchd write it; the journal has systemd's own lines).
/// `path` ([`unit_path`]) is the PATH the server's sessions search: a user
/// unit starts without the login shell's, so the folders `install` found
/// `gentle-shell` (a pnpm global install) and its Node in are written with
/// the unit. systemd ends the sessions' agents with it (they are in its
/// cgroup). A server that can't listen yet (Tailscale still connecting at
/// boot) exits and is tried again every 5 seconds.
fn unit_text(exe: &Path, args: &[String], log: &Path, path: Option<&str>) -> String {
    let mut command = format!("\"{}\" run", exe.display());
    for arg in args {
        command.push(' ');
        command.push_str(arg);
    }
    let environment =
        path.map_or_else(String::new, |path| format!("Environment=\"PATH={path}\"\n"));
    let log = log.display();
    format!(
        "[Unit]\n\
         Description=Gentle Shell server (agent sessions for Gentle Shell Desktop)\n\
         \n\
         [Service]\n\
         {environment}\
         ExecStart={command}\n\
         StandardOutput=append:{log}\n\
         StandardError=append:{log}\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// `dirs` as the value of the unit's quoted `Environment="PATH=…"`, in order,
/// or `None` when none is left. Only absolute folders are kept: the server
/// starts sessions in folders its clients pick, where an empty entry, `.` or
/// `node_modules/.bin` would find `node` inside the opened project. So are
/// dropped the ones systemd can't hold as written: not UTF-8, or with a
/// control character (a newline would start a directive of its own).
/// `\` and `"` are escaped, and `%` (systemd's specifiers) doubled.
fn unit_path(dirs: impl IntoIterator<Item = PathBuf>) -> Option<String> {
    let mut value = String::new();
    for text in service_dirs(dirs) {
        if !value.is_empty() {
            value.push(':');
        }
        for c in text.chars() {
            match c {
                '\\' | '"' => {
                    value.push('\\');
                    value.push(c);
                }
                '%' => value.push_str("%%"),
                c => value.push(c),
            }
        }
    }
    (!value.is_empty()).then_some(value)
}

/// The folders of `dirs` a service's PATH keeps ([`unit_path`]): absolute,
/// UTF-8 and without control characters.
fn service_dirs(dirs: impl IntoIterator<Item = PathBuf>) -> impl Iterator<Item = String> {
    dirs.into_iter()
        .filter_map(|dir| dir.to_str().map(str::to_string))
        .filter(|text| text.starts_with('/') && !text.chars().any(char::is_control))
}

/// `dirs` as the launch agent's `PATH` ([`plist_text`] escapes it), or
/// `None` when none is left; the same folders as [`unit_path`] keeps.
fn launchd_path(dirs: impl IntoIterator<Item = PathBuf>) -> Option<String> {
    let value = service_dirs(dirs).collect::<Vec<_>>().join(":");
    (!value.is_empty()).then_some(value)
}

fn launch_agent() -> Result<PathBuf> {
    let home = paths::home().ok_or_else(|| anyhow!("no home folder"))?;
    Ok(home
        .join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

/// `gui/<uid>`, the launchd domain of this account's login session.
fn launchd_domain() -> Result<String> {
    let output = Command::new("id").arg("-u").output()?;
    let uid = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if uid.is_empty() {
        bail!("could not read this account's user id");
    }
    Ok(format!("gui/{uid}"))
}

fn install_launchd(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    let plist = launch_agent()?;
    if let Some(dir) = plist.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut args = vec![exe.display().to_string(), "run".into()];
    args.extend(options.args());
    // launchd's PATH lacks the login shell's folders, and reading them when
    // the agent starts at login can time out (#1440): `run` searches this
    // one meanwhile (`use_installed_path`).
    let path =
        launchd_path(std::env::split_paths(&pi_rpc::child_path()).filter(|dir| dir.is_dir()));
    std::fs::write(&plist, plist_text(&args, &paths.log, path.as_deref()))
        .with_context(|| format!("could not write {}", plist.display()))?;
    let domain = launchd_domain()?;
    // A previous install is replaced.
    let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
    run(
        "launchctl",
        &["bootstrap", &domain, &plist.to_string_lossy()],
    )?;
    println!(
        "installed {}; the server runs now and at login",
        plist.display()
    );
    Ok(())
}

fn uninstall_launchd() -> Result<Option<String>> {
    let plist = launch_agent()?;
    if !plist.exists() {
        return Ok(None);
    }
    let domain = launchd_domain()?;
    let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]);
    std::fs::remove_file(&plist)?;
    Ok(Some(plist.display().to_string()))
}

/// The launchd agent running `args`, restarted when it fails, its output
/// in `log`, with `path` ([`launchd_path`]) as [`INSTALLED_PATH`] when
/// there is one.
fn plist_text(args: &[String], log: &Path, path: Option<&str>) -> String {
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let args: String = args
        .iter()
        .map(|arg| format!("    <string>{}</string>\n", escape(arg)))
        .collect();
    let log = escape(&log.display().to_string());
    let environment = path.map_or_else(String::new, |path| {
        format!(
            "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>{INSTALLED_PATH}</key>\n    \
             <string>{}</string>\n  </dict>\n",
            escape(path)
        )
    });
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \x20 <key>Label</key>\n\
         \x20 <string>{LABEL}</string>\n\
         \x20 <key>ProgramArguments</key>\n\
         \x20 <array>\n\
         {args}\
         \x20 </array>\n\
         \x20 <key>RunAtLoad</key>\n\
         \x20 <true/>\n\
         \x20 <key>KeepAlive</key>\n\
         \x20 <dict>\n\
         \x20   <key>SuccessfulExit</key>\n\
         \x20   <false/>\n\
         \x20 </dict>\n\
         \x20 <key>ThrottleInterval</key>\n\
         \x20 <integer>5</integer>\n\
         {environment}\
         \x20 <key>StandardOutPath</key>\n\
         \x20 <string>{log}</string>\n\
         \x20 <key>StandardErrorPath</key>\n\
         \x20 <string>{log}</string>\n\
         </dict>\n\
         </plist>\n"
    )
}

fn install_run_key(paths: &Paths, exe: &Path, options: &Options) -> Result<()> {
    let line = run_line(exe, &options.args());
    run(
        "reg",
        &[
            "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &line, "/f",
        ],
    )?;
    // A running server keeps its old binary and options: replace it, as
    // systemd's restart and launchd's bootout and bootstrap do.
    stop(paths)?;
    start(paths, options)?;
    println!("installed; the server runs now and when you sign in to Windows");
    Ok(())
}

fn uninstall_run_key() -> Option<String> {
    run("reg", &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
        .ok()
        .map(|()| format!(r"{RUN_KEY}\{RUN_VALUE}"))
}

/// The `Run` value: `start`, which detaches the server and exits.
fn run_line(exe: &Path, args: &[String]) -> String {
    let mut line = format!("\"{}\" start", exe.display());
    for arg in args {
        line.push(' ');
        line.push_str(arg);
    }
    line
}

/// Run `program` with `args`; its stderr is the error when it fails.
fn run(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not run {program}"))?;
    if output.status.success() {
        Ok(())
    } else {
        bail!(
            "{program} {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1081: SSH_CONNECTION or SSH_CLIENT, non-empty, marks the
    /// starting process as inside an SSH session; an empty one, SSH_TTY alone
    /// or none at all doesn't.
    #[test]
    fn an_ssh_session_is_told_by_ssh_connection_or_ssh_client() {
        let with = |vars: &'static [(&'static str, &'static str)]| {
            inside_ssh(move |name| {
                vars.iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| std::ffi::OsString::from(value))
            })
        };
        assert!(with(&[(
            "SSH_CONNECTION",
            "203.0.113.7 51234 198.51.100.2 22"
        )]));
        assert!(with(&[("SSH_CLIENT", "203.0.113.7 51234 22")]));
        assert!(!with(&[("SSH_CONNECTION", ""), ("SSH_CLIENT", "")]));
        assert!(!with(&[("SSH_TTY", "/dev/pts/9")]));
        assert!(!with(&[("SSH_AUTH_SOCK", "/tmp/own-agent.sock")]));
        assert!(!with(&[]));
    }

    fn options() -> Options {
        Options {
            tailnet: Some(47471),
            allow_identified: true,
            ..Options::default()
        }
    }

    #[test]
    fn the_unit_runs_the_installed_binary_with_its_options_logs_and_restarts_it() {
        let exe = Path::new("/home/me/.local/bin/gentle-shell-server");
        let log = Path::new("/home/me/.local/state/gentle-shell-server/server.log");
        let text = unit_text(exe, &[], log, Some("/usr/bin:/bin"));
        assert!(text.contains("ExecStart=\"/home/me/.local/bin/gentle-shell-server\" run\n"));
        assert!(text.contains(
            "StandardOutput=append:/home/me/.local/state/gentle-shell-server/server.log\n"
        ));
        assert!(text.contains("StandardError=append:"));
        assert!(text.contains("Restart=on-failure"));
        assert!(text.contains("WantedBy=default.target"));
        assert!(
            unit_text(exe, &options().args(), log, Some("/usr/bin:/bin"))
                .contains("run --tailnet=47471 --tailnet-allow-identified\n")
        );
    }

    #[test]
    fn the_unit_carries_the_path_the_install_read_so_it_finds_the_launcher() {
        let exe = Path::new("/home/me/.local/bin/gentle-shell-server");
        let log = Path::new("/home/me/.local/state/gentle-shell-server/server.log");
        // A user unit gets none of the login shell's PATH: a pnpm global
        // install's folder is not in the default one, so the server could not
        // find `gentle-shell`. `install` writes the PATH it read with the unit.
        let path = unit_path(["/home/me/.local/share/pnpm", "/usr/bin"].map(PathBuf::from));
        assert!(
            unit_text(exe, &[], log, path.as_deref())
                .contains("Environment=\"PATH=/home/me/.local/share/pnpm:/usr/bin\"\n")
        );
        // Nothing a unit can carry: no line, systemd's default PATH.
        assert!(!unit_text(exe, &[], log, None).contains("Environment="));
    }

    #[test]
    fn the_unit_path_keeps_only_absolute_folders_systemd_reads_as_written() {
        let path = |dirs: &[&str]| unit_path(dirs.iter().map(PathBuf::from));
        // A home folder with a space stays one value.
        assert_eq!(
            path(&["/home/Ana Li/bin", "/usr/bin"]).as_deref(),
            Some("/home/Ana Li/bin:/usr/bin")
        );
        // Sessions run in the folder a client opened: an entry relative to
        // it would find `node` in that project.
        assert_eq!(
            path(&["", ".", "node_modules/.bin", "/usr/bin"]).as_deref(),
            Some("/usr/bin")
        );
        // A newline would start a directive; the entry is dropped.
        assert_eq!(
            path(&["/x\nExecStartPre=/bin/sh", "/usr/bin"]).as_deref(),
            Some("/usr/bin")
        );
        // `%` is a specifier and `\` and `"` escapes inside the quotes.
        assert_eq!(
            path(&["/opt/100%", r"/opt/a\b", "/opt/\"q\""]).as_deref(),
            Some(r#"/opt/100%%:/opt/a\\b:/opt/\"q\""#)
        );
        assert_eq!(path(&["relative", ""]), None);
    }

    #[test]
    fn the_launch_agent_runs_the_server_with_its_options_and_logs() {
        let args = [
            "/Users/me/.local/bin/gentle-shell-server".to_string(),
            "run".into(),
        ]
        .into_iter()
        .chain(options().args())
        .collect::<Vec<_>>();
        let text = plist_text(&args, Path::new("/Users/me/Library/A & B/server.log"), None);
        assert!(text.contains("<string>dev.gentle-shell.server</string>"));
        assert!(text.contains("<string>--tailnet=47471</string>"));
        assert!(text.contains("<string>/Users/me/Library/A &amp; B/server.log</string>"));
        assert!(text.contains("<key>SuccessfulExit</key>"));
    }

    /// `install` keeps the phone access switch and proxy options in
    /// `web.json`, which the server reads at every start, and leaves them off
    /// the service's command line: a restart keeps a change made since from
    /// Gentle Shell Desktop.
    #[test]
    fn install_keeps_the_proxy_options_in_web_json_and_off_the_service_command() {
        let dir = std::env::temp_dir().join(format!("gss-svc-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let given = Options::parse(
            &[
                "--web=8080",
                "--web-local",
                "--web-bind=192.168.1.10",
                "--web-trusted-proxy=192.168.1.0/24",
                "--web-identity-header=X-Auth-Email",
                "--web-owner=me@example.com",
                "--web-host=phone.example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        let service = save_web_options(&paths, &given, || Ok(())).unwrap();
        assert_eq!(
            crate::web::read_settings(&dir.join("web.json"), crate::web::DEFAULT_PORT),
            (
                crate::tailnet::Switch {
                    enabled: true,
                    port: 8080
                },
                Ok(given.proxy.clone().unwrap())
            )
        );
        assert_eq!(service.args(), ["--web-local"]);
        let exe = Path::new("/home/me/.local/bin/gentle-shell-server");
        let unit = unit_text(exe, &service.args(), &paths.log, None);
        assert!(unit.contains("\" run --web-local\n"), "{unit}");
        let plist = plist_text(
            &[exe.display().to_string(), "run".into()]
                .into_iter()
                .chain(service.args())
                .collect::<Vec<_>>(),
            &paths.log,
            None,
        );
        assert!(plist.contains("<string>--web-local</string>\n"), "{plist}");
        let line = run_line(exe, &service.args());
        assert!(line.ends_with("\" start --web-local"), "{line}");
        for text in [&unit, &plist, &line] {
            assert!(!text.contains("--web="), "{text}");
            assert!(!text.contains("--web-bind"), "{text}");
            assert!(!text.contains("--web-owner"), "{text}");
        }
        // Without phone access options the saved settings stay.
        let plain = save_web_options(
            &paths,
            &Options::parse(&["--web-local".into()]).unwrap(),
            || Ok(()),
        );
        assert_eq!(plain.unwrap().args(), ["--web-local"]);
        let read = || crate::web::read_settings(&dir.join("web.json"), crate::web::DEFAULT_PORT);
        assert_eq!(read().1, Ok(given.proxy.clone().unwrap()));
        // `--web` alone: the switch is saved with the proxy settings kept.
        let web = save_web_options(
            &paths,
            &Options::parse(&["--web=9090".into()]).unwrap(),
            || Ok(()),
        );
        assert_eq!(web.unwrap().args(), Vec::<String>::new());
        let on = crate::tailnet::Switch {
            enabled: true,
            port: 9090,
        };
        assert_eq!(read(), (on, Ok(given.proxy.unwrap())));
        // Saved proxy settings that can't be used are not replaced by the
        // default ones: it says why, and leaves them.
        let invalid = r#"{"enabled":false,"port":8080,"owner":"me@example.com"}"#;
        std::fs::write(dir.join("web.json"), invalid).unwrap();
        let refused = save_web_options(&paths, &Options::parse(&["--web".into()]).unwrap(), || {
            Ok(())
        });
        let why = refused.unwrap_err().to_string();
        assert!(
            why.starts_with("the saved proxy settings are invalid: "),
            "{why}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("web.json")).unwrap(),
            invalid
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `install` saving proxy settings with another owner drops the push
    /// subscriptions enrolled for the old one: the phones that hear of the
    /// new owner's sessions are the new owner's. The same owner keeps them.
    #[test]
    fn install_with_another_owner_drops_the_push_subscriptions_of_the_old_one() {
        use pi_rpc::remote::proxy::WebProxy;
        let dir = std::env::temp_dir().join(format!("gss-svc-owner-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let old = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("old@example.com".into()),
            ..WebProxy::default()
        };
        let new = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("new@example.com".into()),
            ..WebProxy::default()
        };
        let file = dir.join("web.json");
        let switch = crate::tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        web::write_settings(&file, switch, &old).unwrap();
        let enroll = || {
            crate::push::Store::load(&dir)
                .add(crate::push::Subscription {
                    endpoint: "https://push.invalid/send/1".into(),
                    p256dh: vec![4u8; 65],
                    auth: vec![7u8; 16],
                })
                .unwrap();
        };
        enroll();
        assert_eq!(crate::push::Store::load(&dir).list().len(), 1);
        // The saved owner changes with the settings install saves.
        let given = Options::parse(
            &[
                "--web=8080",
                "--web-identity-header=X-Auth-Email",
                "--web-owner=new@example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        save_web_options(&paths, &given, || Ok(())).unwrap();
        assert_eq!(crate::push::Store::load(&dir).list().len(), 0);
        assert_eq!(
            web::read_settings(&file, web::DEFAULT_PORT),
            (switch, Ok(new))
        );
        // The same owner again keeps the phones enrolled.
        enroll();
        save_web_options(&paths, &given, || Ok(())).unwrap();
        assert_eq!(crate::push::Store::load(&dir).list().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `install` refuses an owner change whose clearing of the old
    /// subscriptions can't be persisted: the server is not stopped and no
    /// setting is saved; once the clearing can be persisted, the retry
    /// lands and a store loaded from the folder afterwards — a restart —
    /// has none of the old owner's.
    #[test]
    fn install_refuses_an_owner_change_whose_clearing_cannot_be_persisted() {
        use pi_rpc::remote::proxy::WebProxy;
        let dir = std::env::temp_dir().join(format!("gss-svc-refuse-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let old = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("old@example.com".into()),
            ..WebProxy::default()
        };
        let new = WebProxy {
            identity_header: Some("X-Auth-Email".into()),
            owner: Some("new@example.com".into()),
            ..WebProxy::default()
        };
        let file = dir.join("web.json");
        let switch = crate::tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        web::write_settings(&file, switch, &old).unwrap();
        let push = dir.join("web-push.json");
        crate::push::Store::load(&dir)
            .add(crate::push::Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        let kept = std::fs::read_to_string(&push).unwrap();
        // A directory stands where the subscriptions are saved: the
        // clearing cannot be persisted.
        std::fs::remove_file(&push).unwrap();
        std::fs::create_dir(&push).unwrap();
        let given = Options::parse(
            &[
                "--web=8080",
                "--web-identity-header=X-Auth-Email",
                "--web-owner=new@example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        let mut stopped = false;
        let refused = save_web_options(&paths, &given, || {
            stopped = true;
            Ok(())
        });
        let why = refused.unwrap_err().to_string();
        assert!(
            why.contains("could not clear the push subscriptions"),
            "the refused change says why: {why}"
        );
        assert!(
            !stopped,
            "the refused change stops no server and saves no settings"
        );
        assert_eq!(web::read_settings(&file, web::DEFAULT_PORT).1, Ok(old));
        // Once the file can be written again, the retry clears the old
        // subscriptions and lands.
        std::fs::remove_dir(&push).unwrap();
        std::fs::write(&push, &kept).unwrap();
        let mut stopped = false;
        save_web_options(&paths, &given, || {
            stopped = true;
            Ok(())
        })
        .unwrap();
        assert!(stopped);
        assert_eq!(
            crate::push::Store::load(&dir).list().len(),
            0,
            "a store loaded after the retry — a restart — has none of the old owner's"
        );
        assert_eq!(web::read_settings(&file, web::DEFAULT_PORT).1, Ok(new));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The server `install` stops keeps the old owner's subscriptions in
    /// memory and can write them back until it is gone: they are cleared
    /// again once it stopped, and `install` says so when that fails.
    #[test]
    fn install_clears_the_old_owners_subscriptions_the_stopping_server_wrote_back() {
        let dir = std::env::temp_dir().join(format!("gss-svc-back-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let push = dir.join("web-push.json");
        let old_server_writes = || {
            crate::push::Store::load(&dir).add(crate::push::Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
        };
        let given = |owner: &str| {
            Options::parse(&[
                "--web=8080".into(),
                "--web-identity-header=X-Auth-Email".into(),
                format!("--web-owner={owner}"),
            ])
            .unwrap()
        };
        save_web_options(&paths, &given("new@example.com"), old_server_writes).unwrap();
        assert_eq!(crate::push::Store::load(&dir).list(), []);
        // A folder where the subscriptions go: clearing them again fails.
        let failed = save_web_options(&paths, &given("other@example.com"), || {
            std::fs::remove_file(&push)?;
            Ok(std::fs::create_dir(&push)?)
        })
        .unwrap_err();
        let why = format!("{failed:#}");
        assert!(
            why.starts_with(
                "stopped any server running here, but could not clear the push \
                 subscriptions of the previous owner in "
            ),
            "{why}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `install` run again after its second clearing failed finds the owner
    /// already saved, so it clears nothing: what the stopped server wrote
    /// back for the old owner still isn't the new one's.
    #[test]
    fn install_run_again_never_gives_the_new_owner_the_old_ones_subscriptions() {
        let dir = std::env::temp_dir().join(format!("gss-svc-rerun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let given = Options::parse(
            &[
                "--web=8080",
                "--web-identity-header=X-Auth-Email",
                "--web-owner=new@example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        // The old owner's server, running since before.
        let old_server = crate::push::Store::load(&dir);
        save_web_options(&paths, &given, || Ok(())).unwrap();
        old_server
            .add(crate::push::Subscription {
                endpoint: "https://push.invalid/send/1".into(),
                p256dh: vec![4u8; 65],
                auth: vec![7u8; 16],
            })
            .unwrap();
        save_web_options(&paths, &given, || Ok(())).unwrap();
        assert_eq!(crate::push::Store::load(&dir).list(), []);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The server `install` stops can write `web.json` until it is gone (a
    /// switch-only change from Gentle Shell Desktop writes its own proxy
    /// settings back): `install` saves its settings again once it stopped,
    /// and says so when that fails.
    #[test]
    fn install_saves_its_phone_access_settings_again_after_stopping_the_server() {
        let dir = std::env::temp_dir().join(format!("gss-svc-restop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = Paths::in_dir(&dir);
        paths.create().unwrap();
        let file = dir.join("web.json");
        let given = Options::parse(
            &[
                "--web=8080",
                "--web-identity-header=X-Auth-Email",
                "--web-owner=me@example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        let old_server_writes = || {
            let off = crate::tailnet::Switch {
                enabled: false,
                port: 9090,
            };
            crate::web::write_settings(&file, off, &Default::default())
        };
        save_web_options(&paths, &given, old_server_writes).unwrap();
        let on = crate::tailnet::Switch {
            enabled: true,
            port: 8080,
        };
        assert_eq!(
            crate::web::read_settings(&file, crate::web::DEFAULT_PORT),
            (on, Ok(given.proxy.clone().unwrap()))
        );
        // Only proxy options given: the switch the old server wrote while it
        // stopped (Phone access switched off from Desktop) stays.
        let proxy_only = Options::parse(
            &[
                "--web-identity-header=X-Auth-Email",
                "--web-owner=me@example.com",
            ]
            .map(String::from),
        )
        .unwrap();
        save_web_options(&paths, &proxy_only, old_server_writes).unwrap();
        let off = crate::tailnet::Switch {
            enabled: false,
            port: 9090,
        };
        assert_eq!(
            crate::web::read_settings(&file, crate::web::DEFAULT_PORT),
            (off, Ok(given.proxy.clone().unwrap()))
        );
        // `web.json` can't be read once the server stopped: what install
        // wasn't given isn't made up, it says so and leaves the file.
        let corrupt = r#"{"enabled":true,"port":9090,"owner":"me@example.com"}"#;
        for (written, options) in [("{not json", &proxy_only), (corrupt, &proxy_only)]
            .into_iter()
            .chain([("{not json", &Options::parse(&["--web".into()]).unwrap())])
        {
            crate::web::write_settings(&file, off, &Default::default()).unwrap();
            let failed = save_web_options(&paths, options, || Ok(std::fs::write(&file, written)?))
                .unwrap_err();
            let why = format!("{failed:#}");
            assert!(
                why.starts_with(
                    "stopped any server running here, but could not read the phone access \
                     settings saved in "
                ),
                "{why}"
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), written);
        }
        // `web.json` removed while the server stopped (install's first save
        // wrote it): what install wasn't given isn't made up from defaults.
        for options in [&proxy_only, &Options::parse(&["--web".into()]).unwrap()] {
            crate::web::write_settings(&file, off, &Default::default()).unwrap();
            let failed =
                save_web_options(&paths, options, || Ok(std::fs::remove_file(&file)?)).unwrap_err();
            let why = format!("{failed:#}");
            assert!(
                why.starts_with(
                    "stopped any server running here, but could not read the phone access \
                     settings saved in "
                ) && why.ends_with(": it is gone"),
                "{why}"
            );
            assert!(!file.exists());
        }
        // Given both the switch and the proxy settings, nothing is read.
        for stop in [
            &(|| Ok(std::fs::write(&file, "{not json")?)) as &dyn Fn() -> Result<()>,
            &|| Ok(std::fs::remove_file(&file)?),
        ] {
            save_web_options(&paths, &given, stop).unwrap();
            assert_eq!(
                crate::web::read_settings(&file, crate::web::DEFAULT_PORT),
                (on, Ok(given.proxy.clone().unwrap()))
            );
        }
        // `web.json` can't be written once the server stopped.
        let unwritable = || {
            std::fs::remove_file(&file)?;
            std::fs::create_dir_all(file.join("taken"))?;
            Ok(())
        };
        let failed = save_web_options(&paths, &given, unwritable).unwrap_err();
        let why = format!("{failed:#}");
        assert!(
            why.starts_with("stopped any server running here, but could not save"),
            "{why}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn serving(port: u16, bind: Option<&str>, host: Option<&str>) -> relay::WebStatus {
        relay::WebStatus {
            on: true,
            port,
            error: None,
            prefix: "abc".into(),
            proxy: pi_rpc::remote::proxy::WebProxy {
                bind: bind.map(|bind| bind.parse().unwrap()),
                host: host.map(String::from),
                ..Default::default()
            },
        }
    }

    /// Every address `phone-url` forwards to is the one phone access
    /// listens on: loopback without a bind, the bind otherwise, an IPv6 one
    /// in brackets.
    #[test]
    fn phone_url_forwards_to_the_address_phone_access_listens_on() {
        let name = || Some("box.tail1.ts.net".to_string());
        let serve = |target: &str| {
            format!(
                "Run this once on this machine:\n  tailscale serve --bg {target}\n\
                 Then open https://box.tail1.ts.net/ on your phone, on the same tailnet, \
                 signed in to Tailscale as this machine's owner.\n"
            )
        };
        assert_eq!(
            phone_text(&serving(47472, None, None), name),
            serve("http://127.0.0.1:47472/abc")
        );
        assert_eq!(
            phone_text(&serving(8080, Some("192.168.1.10"), None), name),
            serve("http://192.168.1.10:8080/abc")
        );
        assert_eq!(
            phone_text(&serving(47472, Some("::1"), None), name),
            serve("http://[::1]:47472/abc")
        );
        // Behind a proxy with a public host; Tailscale is not asked.
        let unasked = || -> Option<String> { panic!("Tailscale was asked") };
        assert_eq!(
            phone_text(
                &serving(47472, Some("::1"), Some("phone.example.com")),
                unasked
            )
            .lines()
            .next(),
            Some(
                "Forward https://phone.example.com/abc/ on your reverse proxy to \
                 http://[::1]:47472/abc/"
            )
        );
        assert_eq!(
            phone_text(&serving(47472, None, Some("phone.example.com")), unasked)
                .lines()
                .next(),
            Some(
                "Forward https://phone.example.com/abc/ on your reverse proxy to \
                 http://127.0.0.1:47472/abc/"
            )
        );
    }

    /// `tailscale serve` sends only `Tailscale-User-Login`: with another
    /// identity header and no public host, `phone-url` doesn't give its
    /// command, which would only lead to 403s, but says what to do instead.
    #[test]
    fn phone_url_gives_the_serve_command_only_when_serve_sends_the_identity_header() {
        let with_header = |header: Option<&str>| relay::WebStatus {
            proxy: pi_rpc::remote::proxy::WebProxy {
                identity_header: header.map(String::from),
                owner: header.map(|_| "me@example.com".to_string()),
                ..Default::default()
            },
            ..serving(47472, None, None)
        };
        let unasked = || -> Option<String> { panic!("Tailscale was asked") };
        assert_eq!(
            phone_text(
                &with_header(Some("Cf-Access-Authenticated-User-Email")),
                unasked
            ),
            "Tailscale Serve doesn't send the Cf-Access-Authenticated-User-Email header, so \
             every request through it would get 403.\n\
             Set --web-host and forward through your reverse proxy to \
             http://127.0.0.1:47472/abc/.\n\
             To use Tailscale instead, clear the proxy settings in Desktop, or replace them, \
             for example: gentle-shell-server install --web --web-bind=127.0.0.1 (proxy options \
             given replace the saved ones; leaving them out of a later command doesn't clear \
             them).\n"
        );
        let name = || Some("box.tail1.ts.net".to_string());
        let serve = "Run this once on this machine:\n  \
             tailscale serve --bg http://127.0.0.1:47472/abc\n\
             Then open https://box.tail1.ts.net/ on your phone, on the same tailnet, \
             signed in to Tailscale as this machine's owner.\n";
        // The tagged-host recipe: Serve sends that header.
        assert_eq!(
            phone_text(&with_header(Some("tailscale-user-login")), name),
            serve
        );
        assert_eq!(phone_text(&with_header(None), name), serve);
    }

    /// A save that failed while the previous listener still serves (its
    /// prefix is set only while one runs) leaves phone access running with
    /// the previous configuration: `status` and `phone-url` say what remains
    /// accessible and keep the reason; with no listener, both say phone
    /// access is not serving.
    #[test]
    fn a_failed_save_words_what_still_serves_or_that_nothing_serves() {
        let error = "could not save the phone access settings: the folder is read-only";
        let live = relay::WebStatus {
            error: Some(error.to_string()),
            ..serving(47472, None, None)
        };
        let stopped = relay::WebStatus {
            error: Some(error.to_string()),
            prefix: String::new(),
            ..serving(47472, None, None)
        };
        assert_eq!(
            status_error_text(&live).as_deref(),
            Some(
                "phone access: the new settings could not be saved; it is still running \
                  with the previous configuration (could not save the phone access \
                  settings: the folder is read-only)"
            )
        );
        assert_eq!(
            status_error_text(&stopped).as_deref(),
            Some(
                "phone access: not serving (could not save the phone access settings: \
                  the folder is read-only)"
            )
        );
        assert_eq!(
            phone_url_error_text(&live).as_deref(),
            Some(
                "the new settings could not be saved; phone access is still running with \
                  the previous configuration: could not save the phone access settings: \
                  the folder is read-only"
            )
        );
        assert_eq!(
            phone_url_error_text(&stopped).as_deref(),
            Some(
                "phone access is not serving: could not save the phone access settings: \
                  the folder is read-only"
            )
        );
        // Without an error the helpers say nothing: `status` keeps its
        // serving line and `phone-url` prints the address.
        assert_eq!(status_error_text(&serving(47472, None, None)), None);
        assert_eq!(phone_url_error_text(&serving(47472, None, None)), None);
    }

    /// A save the server couldn't write is told while phone access is off,
    /// in `status` and `phone-url` alike: the switch's state and the
    /// reason, not silence. Without an error there is nothing to tell.
    #[test]
    fn a_failed_save_is_told_while_phone_access_is_off() {
        let error = "could not save the phone access settings: the folder is read-only";
        let off = relay::WebStatus {
            on: false,
            error: Some(error.to_string()),
            ..serving(47472, None, None)
        };
        assert_eq!(
            off_error_text(&off).as_deref(),
            Some(
                "phone access is off: could not save the phone access settings: the folder is \
                 read-only"
            )
        );
        let quiet = relay::WebStatus {
            on: false,
            error: None,
            ..serving(47472, None, None)
        };
        assert_eq!(off_error_text(&quiet), None);
    }

    #[test]
    fn the_launch_agent_carries_the_path_the_install_read_so_it_finds_the_launcher() {
        let args = ["/Users/me/.local/bin/gentle-shell-server".to_string()];
        let log = Path::new("/Users/me/Library/server.log");
        // launchd starts agents with /usr/bin:/bin:/usr/sbin:/sbin, without
        // ~/.local/bin or nvm's folder; reading the login shell at boot can
        // time out (#1440), so `install` writes the PATH it read.
        let path = launchd_path(
            [
                "/Users/me/.local/bin",
                "relative",
                "/x\ny",
                "/Users/A&B/bin",
                "/usr/bin",
            ]
            .map(PathBuf::from),
        );
        assert_eq!(
            path.as_deref(),
            Some("/Users/me/.local/bin:/Users/A&B/bin:/usr/bin")
        );
        let text = plist_text(&args, log, path.as_deref());
        // Not as its PATH: the server searches it only while the login
        // shell can't be read, never for the Tailscale CLI, and the login
        // shell doesn't inherit it.
        assert!(text.contains(
            "  <key>EnvironmentVariables</key>\n  <dict>\n    <key>GENTLE_SHELL_SERVER_PATH</key>\n    \
             <string>/Users/me/.local/bin:/Users/A&amp;B/bin:/usr/bin</string>\n  </dict>\n"
        ));
        assert!(!text.contains("<key>PATH</key>"));
        // Nothing an agent can carry: no key, launchd's default PATH.
        assert!(!plist_text(&args, log, None).contains("EnvironmentVariables"));
        assert_eq!(launchd_path(["relative"].map(PathBuf::from)), None);
    }

    #[test]
    fn the_run_key_starts_the_server_detached() {
        let exe = Path::new(
            r"C:\Users\Ana Li\AppData\Local\Programs\gentle-shell-server\gentle-shell-server.exe",
        );
        assert_eq!(
            run_line(exe, &["--tailnet=47471".into()]),
            r#""C:\Users\Ana Li\AppData\Local\Programs\gentle-shell-server\gentle-shell-server.exe" start --tailnet=47471"#
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\C:\Tools\gss.exe")),
            PathBuf::from(r"C:\Tools\gss.exe")
        );
    }

    #[test]
    fn concurrent_start_waits_for_winner_paused_before_bind_lock_and_both_clients_reach_it() {
        use std::io::{Read as _, Write as _};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::mpsc;

        let dir =
            std::env::temp_dir().join(format!("gss-concurrent-start-pause-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);

        // An unrelated silent listener occupies the stale endpoint before the
        // two concurrent starters race.
        #[cfg(unix)]
        let _unrelated = std::os::unix::net::UnixListener::bind(&paths.endpoint).unwrap();
        #[cfg(not(unix))]
        let _unrelated = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let stale_port = listener.local_addr().unwrap().port();
            let record = serde_json::json!({"port": stale_port, "token": "stale"});
            std::fs::write(&paths.endpoint, record.to_string()).unwrap();
            listener
        };

        let (paused_tx, paused_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        let done = Arc::new(AtomicBool::new(false));
        let winner_done = Arc::clone(&done);
        let winner_paths = paths.clone();
        let winner = std::thread::spawn(move || {
            // Mirrors `host::serve`: acquire `server.lock` first, then pause
            // before reaching `Listener::bind_checked` (`server.bind.lock`).
            let _ownership =
                local::acquire_state_lock(&winner_paths).expect("winner acquires state lock");
            paused_tx.send(()).unwrap();
            resume_rx.recv().unwrap();

            let listener =
                local::Listener::bind_checked(&winner_paths).expect("winner binds endpoint");
            let mut accepted = Vec::new();
            loop {
                let Ok(mut stream) = listener.accept() else {
                    break;
                };
                if winner_done.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.write_all(b"winner\n");
                let _ = stream.shutdown(std::net::Shutdown::Write);
                accepted.push(stream);
            }
            drop(accepted);
            drop(listener);
        });

        paused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            local::bind_in_progress(&paths),
            "winner holding server.lock before bind.lock must signal startup in progress"
        );
        assert!(
            !local::lock_held(&paths),
            "endpoint lifetime lock must not be held before endpoint publication"
        );

        let (loser_polled_tx, loser_polled_rx) = mpsc::channel();
        let loser_paths = paths.clone();
        let loser_starter = std::thread::spawn(move || {
            let mut signalled = false;
            wait_for_started(
                &loser_paths,
                || {
                    if !signalled {
                        let _ = loser_polled_tx.send(());
                        signalled = true;
                    }
                    Ok(Some("exit status: 1".into()))
                },
                Duration::from_secs(5),
            )
        });

        let winner_starter_paths = paths.clone();
        let winner_starter = std::thread::spawn(move || {
            wait_for_started(&winner_starter_paths, || Ok(None), Duration::from_secs(5))
        });

        // Confirm the losing caller observed its child exit and kept waiting
        // across multiple poll ticks while the winner was still paused.
        loser_polled_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            !loser_starter.is_finished(),
            "losing starter must keep waiting while winner holds server.lock"
        );

        resume_tx.send(()).unwrap();
        assert!(
            winner_starter
                .join()
                .unwrap()
                .expect("winning starter succeeds"),
            "winning starter reports it started the server"
        );
        assert!(
            !loser_starter
                .join()
                .unwrap()
                .expect("losing starter succeeds once winner publishes"),
            "losing starter reports the server was already started by the winner"
        );

        let mut client_a =
            bridge::wait_for(&paths, Duration::from_secs(2)).expect("first client connects");
        let mut client_b = bridge::reach(&paths).expect("second client connects");
        let mut reply_a = String::new();
        let mut reply_b = String::new();
        client_a.read_to_string(&mut reply_a).unwrap();
        client_b.read_to_string(&mut reply_b).unwrap();
        assert_eq!(reply_a, "winner\n");
        assert_eq!(reply_b, "winner\n");

        done.store(true, Ordering::SeqCst);
        let _ = local::connect(&paths);
        winner.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn genuine_startup_failure_surfaces_promptly() {
        let dir =
            std::env::temp_dir().join(format!("gss-genuine-start-failure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::in_dir(&dir);

        let started = Instant::now();
        let error = wait_for_started(
            &paths,
            || Ok(Some("exit status: 1".into())),
            Duration::from_secs(5),
        )
        .expect_err("genuine startup failure with no lock held must fail");
        assert!(
            error.to_string().contains("the server stopped at once"),
            "unexpected error: {error:#}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "genuine startup failure should surface promptly, took {:?}",
            started.elapsed()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
