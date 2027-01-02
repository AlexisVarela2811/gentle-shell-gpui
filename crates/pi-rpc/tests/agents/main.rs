//! The translator (`agent-rpc`) from the outside: Pi's RPC lines in, Pi's
//! records out, and the session file. This test program plays both processes:
//! [`role`] runs the translator, and under an agent's name it is that agent
//! (`stand_in`), following a script. Started with `agent-rpc`, as the app is,
//! it is what that says.

mod agy;
mod children;
mod claude;
mod engine;
mod harness;
mod login;
mod mcp;
mod models;
mod one_conversation;
mod permissions;
mod profiles;
mod reviewer;
mod roles;
mod session_profile;
mod sessions;
mod shell;
mod stand_in;
mod super_yolo;
mod tools_host;
mod trust;
mod workflow;

/// Not a test: the translator, when a test starts this program as one.
#[test]
fn role() {
    if std::env::var("GS_ROLE").as_deref() == Ok("translator") {
        let args = std::env::var("GS_ARGS").unwrap();
        std::process::exit(pi_rpc::agents::run(serde_json::from_str(&args).unwrap()));
    }
}
