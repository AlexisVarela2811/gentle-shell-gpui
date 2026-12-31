//! `gentle-shell-server`: Gentle Shell's agent sessions on a machine without
//! a desktop, as Rex's server keeps terminals. The server starts each
//! session's `gentle-shell --mode rpc`, keeps it running whether or not a
//! client is connected, and serves the session relay
//! (`pi_rpc::remote::relay`) on a local socket only its owner can open.
//! A session with nothing to do can be put to sleep (`hibernate`, `host.rs`
//! `Server::hibernate`): its agent stops, its MCP servers with it, and it
//! stays listed, asleep, saved as such, until a client attaches to it or
//! writes to it, which starts the agent again on its own conversation.
//! Other machines reach it over SSH: Gentle Shell Desktop runs
//! `ssh HOST gentle-shell-server stdio`, which joins this socket, starting
//! the server when none runs. With `--tailnet`, or switched on from this
//! machine, it also listens on the machine's Tailscale addresses, for its
//! owner (`tailnet.rs`). Made host, it keeps the owner's machine list
//! (`role.rs`), keeps those machines connected (`hub.rs`) and, with
//! `--web`, serves the phone on loopback for `tailscale serve`, or on
//! one address for the owner's own reverse proxy (`web.rs`).
//! From a
//! terminal, `list` names its sessions and `rpc <id>` speaks Pi's RPC
//! protocol for one of them (`rpc.rs`).
//!
//! ```text
//! gentle-shell-server run [OPTIONS]      serve in the foreground (systemd runs this)
//! gentle-shell-server start [OPTIONS]    serve in the background, unless one serves
//! gentle-shell-server stop               stop the server and its sessions
//! gentle-shell-server status             whether one serves, and its sessions
//! gentle-shell-server phone-url          how the phone reaches this machine
//! gentle-shell-server stdio              bridge stdin and stdout to the server (SSH)
//! gentle-shell-server list [--json]      this machine's sessions
//! gentle-shell-server rpc <id>           one session in Pi's RPC protocol, on stdin and stdout
//! gentle-shell-server install [OPTIONS]  start at boot and keep running logged out
//! gentle-shell-server uninstall          undo install
//! gentle-shell-server version
//! ```

mod activations;
mod assignments;
mod bots;
mod bridge;
mod earlier;
mod engram;
mod exec;
mod files;
mod history;
mod host;
mod hub;
mod images;
mod intercom;
mod local;
mod login;
mod notify;
mod pairing;
mod paths;
mod push;
mod role;
mod rpc;
mod saved;
mod scene;
mod service;
mod tailnet;
#[cfg(unix)]
mod terminal;
mod theme;
mod uploads;
mod web;

use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "\
gentle-shell-server: Gentle Shell's agent sessions on a machine without a desktop

Usage: gentle-shell-server <command> [options]

Commands:
  run        Serve in the foreground (what a service manager runs)
  start      Serve in the background, unless a server already runs
  stop       Stop the server and every session it runs
  status     Say whether a server runs, and list its sessions
  phone-url  Print the `tailscale serve` command that puts phone access on
             your tailnet (with its secret path), and the address to open
             on your phone; or why the phone can't reach this machine
  stdio      Bridge stdin and stdout to the server, starting it if needed;
             Gentle Shell Desktop runs this over SSH
  list       List this machine's sessions: id, state, title, folder
             (--json: a JSON array)
  rpc <id>   Speak Pi's RPC protocol (JSONL) on stdin and stdout for the
             session <id>, as one more client, starting the server if
             needed; end of input or Ctrl+C detaches, the agent runs on.
             From another machine: ssh HOST gentle-shell-server rpc <id>
  install    Start the server with this machine or session, and now, with
             the options given (systemd, launchd, or the Windows Run key)
  uninstall  Undo install
  version    Print the version

Options (run, start, install):
  --tailnet[=PORT]            Also listen on this machine's Tailscale addresses
                              (port 47471 by default); only the Tailscale user
                              who owns this machine gets in
  --tailnet-allow-identified  Let in anyone Tailscale identifies (needed on a
                              tagged machine); your tailnet's access rules
                              decide who reaches the port
  --web[=PORT]                While this machine is the host, serve phone access
                              on 127.0.0.1 (port 47472 by default), to put
                              behind `tailscale serve` (secret path); only this
                              machine's owner in Tailscale gets in
  --web-local                 Also serve requests that don't come through
                              tailscale serve (testing on this machine); does
                              nothing once --web-identity-header is set
  --web-bind=ADDRESS          Listen on this one address (not a wildcard)
                              instead of loopback, for your own reverse proxy
  --web-trusted-proxy=IP|CIDR Serve this proxy besides this machine (repeat);
                              needed with a --web-bind other than loopback
  --web-identity-header=NAME  The header your proxy names the signed-in user
                              with, instead of Tailscale-User-Login; another
                              header or owner changes the <secret> path
  --web-owner=LOGIN           The login that header must carry
  --web-host=NAME             The public host name your proxy serves it as
                              (phone-url prints https://NAME/<secret>/)

Without --tailnet, the server listens on the tailnet when Gentle Shell Desktop
on this machine switched it on (Configuration > Remote access > Reachable from
the tailnet); it keeps that choice across restarts. Phone access is kept the
same way (Configuration > Remote access > Phone access), in
<server state>/web.json: install saves the --web, --web-bind,
--web-trusted-proxy, --web-identity-header, --web-owner and --web-host it is
given there, not in the service's command line, so a later change in Gentle
Shell Desktop survives a restart; start passes them to the server it starts,
which saves them, and changes nothing when a server already runs.

The server listens on its own machine only (a socket in its state folder, or
on Windows a loopback port with a private token). Connect from Gentle Shell
Desktop under Configuration > Remote access > Machines with ssh://user@host,
or tailscale://host with --tailnet.
";

fn main() -> ExitCode {
    // SAFETY: the first statement of `main`: no other thread runs yet.
    unsafe { pi_rpc::drop_relative_path_entries() };
    let command = std::env::args().nth(1).unwrap_or_default();
    let result = match command.as_str() {
        "version" | "--version" | "-V" => {
            println!("gentle-shell-server {VERSION}");
            Ok(())
        }
        "" | "help" | "--help" | "-h" => {
            print!("{USAGE}");
            Ok(())
        }
        // A session of the user's own `claude`, as a process that speaks
        // Pi's RPC. Started by the server, never by a person: not in the help.
        "agent-rpc" => std::process::exit(pi_rpc::agents::run(arguments())),
        other => run(other),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("gentle-shell-server: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(command: &str) -> anyhow::Result<()> {
    let paths = paths::Paths::resolve()?;
    match command {
        "run" => {
            service::drop_forwarded_agent();
            service::use_installed_path();
            host::serve(&paths, &options()?)
        }
        "start" => service::start(&paths, &options()?).map(|started| {
            let endpoint = paths.endpoint.display();
            if started {
                println!("started; endpoint {endpoint}");
            } else {
                println!("already running; endpoint {endpoint}");
            }
        }),
        "stop" => service::stop(&paths),
        "status" => service::status(&paths),
        "phone-url" => service::phone_url(&paths),
        "stdio" => bridge::stdio(&paths),
        "list" => match arguments().as_slice() {
            [] => service::list(&paths, false),
            [json] if json == "--json" => service::list(&paths, true),
            _ => anyhow::bail!("usage: gentle-shell-server list [--json]"),
        },
        "rpc" => match arguments().as_slice() {
            [session] if !session.starts_with('-') => rpc::rpc(&paths, session),
            _ => anyhow::bail!("usage: gentle-shell-server rpc <session id>"),
        },
        "install" => service::install(&paths, &options()?),
        "uninstall" => service::uninstall(&paths),
        other => anyhow::bail!("unknown command {other:?}; see gentle-shell-server help"),
    }
}

/// The options after the command.
fn options() -> anyhow::Result<host::Options> {
    host::Options::parse(&arguments())
}

/// What follows the command.
fn arguments() -> Vec<String> {
    std::env::args().skip(2).collect()
}
