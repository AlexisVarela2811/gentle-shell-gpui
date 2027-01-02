//! The part of Desktop RPC (`/gentle:desktop {...}`) these sessions answer.
//! What it can't is always answered with an error, never with silence.

use serde_json::{Value, json};

use super::host::Gentle;
use super::pi::Pi;
use super::profile::{self, CHOSEN, Profile, RECORD};
use super::sessions::{self, Query};
use super::{Agent, Link, Reply};
use crate::desktop_rpc::{PermissionMode, SCHEMA, SessionsScope};

const METHODS: [&str; 11] = [
    "capabilities",
    "get_snapshot",
    "get_permission_mode",
    "set_permission_mode",
    "list_subagents",
    "cancel_subagent",
    "list_sessions",
    "switch_session",
    "get_profile_binding",
    "clear_profile_binding",
    "apply_profile",
];
const EVENTS: [&str; 6] = [
    "agents_update",
    "permission_mode_changed",
    "allowed_for_session",
    "profile_binding_changed",
    "profile_applied",
    "rate_limit",
];

/// What only an agent that tells its background commands has.
const LIST_JOBS: &str = "list_jobs";
pub(super) const JOBS_UPDATE: &str = "jobs_update";

const UNAVAILABLE: &str = "profiles_unavailable";
const NO_PROFILE: &str = "The session profile is not available in this session";
/// The longest name of a profile Gentle Shell takes here.
const MAX_NAME: usize = 128;
/// What Gentle Shell says of a model it doesn't have. Whoever runs the session
/// reads it in both, and gives it to the agent that has it.
const NOT_OURS: &str = "is not in the model catalog; this session keeps its current model.";

/// What only the host of the session can do.
pub(super) enum ForHost {
    List {
        query: Query,
        reply: Reply,
    },
    Switch {
        request: Value,
        id: String,
        scope: SessionsScope,
    },
    /// "Use in this session" of the profile `name`.
    Apply {
        request: Value,
        name: String,
    },
}

/// A session's profile as Gentle Shell tells it.
fn binding(profile: &Profile) -> Value {
    match (&profile.name, profile.origin) {
        (Some(name), Some(CHOSEN)) => {
            json!({"kind": "explicit", "profile": name, "origin": "session"})
        }
        (name, origin) => json!({"kind": "inherited", "profile": name, "origin": origin}),
    }
}

/// The user chose the profile `name` for this session: it is kept, and its
/// model and effort are set when they are of this agent. Another's are only
/// said to be. The permission mode stays.
pub(super) fn apply(
    request: Value,
    name: &str,
    agent: &mut dyn Agent,
    gentle: Option<&mut Gentle>,
    pi: &mut Pi,
    link: &mut Link,
) {
    let refuse = |code| Reply::Desktop {
        id: request.clone(),
        code,
    };
    let Some(Gentle {
        children, server, ..
    }) = gentle
    else {
        return pi.reply(refuse(UNAVAILABLE), Err(NO_PROFILE.into()));
    };
    let profile = match profile::named(name, &children.places().config) {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            let error = "No saved profile with that name";
            return pi.reply(refuse("unknown_profile"), Err(error.into()));
        }
        Err(why) => {
            let note = format!("\"{name}\" was not applied: {why}.");
            return pi.reply(refuse(""), Ok(not_applied(name, "session", &note)));
        }
    };
    pi.profile_is(&profile);
    let mut changed = binding(&profile);
    let own = profile.orchestrator();
    children.profile = Some(Ok(profile));
    // Who runs each role is in what they say.
    server.tools_changed();
    changed["source"] = json!("desktop");
    pi.desktop_event("profile_binding_changed", changed);
    let Some(((provider, id), effort)) = own else {
        return pi.profile_applied(request, name, "");
    };
    let label = format!("{provider}/{id}");
    if provider == pi.provider {
        let reply = Reply::Profile {
            id: request,
            name: name.into(),
            label,
            effort,
            set: None,
        };
        return agent.set_model(&id, reply, link);
    }
    if let Some(level) = effort {
        // Gentle Shell goes on with the last there is.
        let change = json!({"provider": provider, "thinkingLevel": level});
        pi.save("thinking_level_change", change);
    }
    pi.profile_applied(request, name, &format!("\n{label} {NOT_OURS}"));
}

/// The session goes back to the profile it began with, or, when nothing says
/// which, to the one that counts in its folder now. As in Gentle Shell, only
/// who runs each role changes: the session's model and effort stay.
fn clear(gentle: &mut Gentle, pi: &mut Pi) -> Result<Value, String> {
    let children = &mut gentle.children;
    let now = match &children.profile {
        Some(Ok(profile)) => Some(binding(profile)),
        _ => None,
    };
    let chosen = pi.log.profile.clone().filter(profile::is_chosen);
    let Some(record) = chosen else {
        let now = now.ok_or(NO_PROFILE)?;
        return Ok(json!({"status": "unchanged", "changed": false, "binding": now}));
    };
    let places = children.places();
    let trusted = places.project.is_some();
    let before = (
        pi.log.chosen_model.clone(),
        pi.log.chosen_effort.clone(),
        pi.model_info()["id"].take(),
        pi.thinking_level().to_string(),
    );
    let profile = match profile::began(&record, trusted) {
        Some(profile) => {
            pi.profile_is(&profile);
            profile
        }
        None => {
            let active = profile::active(&children.cwd, &places.config, trusted)?;
            let clear = json!({"customType": RECORD, "data": {"kind": "clear"}});
            pi.save("custom", clear);
            active.unwrap_or_else(Profile::none)
        }
    };
    // The conversation says the profile's model now: it keeps these.
    let (model, effort, id, level) = before;
    if pi.log.chosen_model != model {
        let change = json!({"provider": pi.provider, "modelId": id});
        pi.save("model_change", change);
    }
    if pi.log.chosen_effort != effort {
        let change = json!({"provider": pi.provider, "thinkingLevel": level});
        pi.save("thinking_level_change", change);
    }
    let after = binding(&profile);
    children.profile = Some(Ok(profile));
    gentle.server.tools_changed();
    let changed = now.as_ref() != Some(&after);
    if changed {
        let mut said = after.clone();
        said["source"] = json!("desktop");
        pi.desktop_event("profile_binding_changed", said);
    }
    Ok(json!({"status": "cleared", "changed": changed, "binding": after}))
}

fn not_applied(name: &str, mode: &str, why: &str) -> Value {
    json!({"profile": name, "mode": mode, "status": "not_applied",
        "notes": [{"level": "warning", "text": why}]})
}

/// Answers the request in `payload`, now or when the agent, called `name`,
/// has; or gives it back for the host.
pub(super) fn request(
    payload: &str,
    name: &str,
    agent: &mut dyn Agent,
    gentle: Option<&mut Gentle>,
    pi: &mut Pi,
    link: &mut Link,
) -> Option<ForHost> {
    let request: Value = serde_json::from_str(payload).unwrap_or_default();
    let params = &request["params"];
    let reply = |code| Reply::Desktop {
        id: request["requestId"].clone(),
        code,
    };
    let invalid = |message: &str| (reply("invalid_request"), Err(message.to_string()));
    let (reply, answer) = match request["method"].as_str() {
        Some("capabilities") => {
            let (mut methods, mut events) = (METHODS.to_vec(), EVENTS.to_vec());
            if agent.has_jobs() {
                methods.push(LIST_JOBS);
                events.push(JOBS_UPDATE);
            }
            let data = json!({"schema": SCHEMA, "methods": methods, "events": events});
            (reply(""), Ok(data))
        }
        Some("get_snapshot") => {
            let data = json!({"sequence": pi.events, "state": {}});
            pi.reply(reply(""), Ok(data));
            // An app that opens the session again asks this, and claude says
            // its limits only when they change.
            pi.tell_limits();
            return None;
        }
        Some("get_permission_mode") => {
            // What the user chose: "Allow for this session" can leave claude
            // in a freer one.
            let mut data = pi.permission_state();
            data["chosen_mode"] = json!(pi.log.chosen_mode);
            (reply(""), Ok(data))
        }
        Some("set_permission_mode") => {
            let mode = params["mode"].as_str().unwrap_or_default();
            if mode.parse::<PermissionMode>().is_ok() {
                pi.clear_mode_grants();
                // Only the user's own choice says so: the server, which tells a
                // session its mode, doesn't.
                let persist = params["persist"] == true;
                let reply = reply("permission_unavailable");
                agent.set_mode(mode, persist, reply, pi, link);
                return None;
            }
            invalid("There is no such permission mode")
        }
        // What the user allowed when another agent ran the session. It isn't
        // in `METHODS`: only the server asks it.
        Some("allow_for_session") => match params["grants"].as_array() {
            Some(grants) => {
                pi.add_grants(grants.clone());
                (reply(""), Ok(json!({})))
            }
            None => invalid("There are no grants"),
        },
        Some(LIST_JOBS) if agent.has_jobs() => (reply(""), Ok(pi.jobs.list())),
        Some("list_subagents") => (reply(""), Ok(pi.subagents.list())),
        Some("cancel_subagent") => {
            let id = params["id"].as_str().unwrap_or_default();
            if let Some(gentle) = gentle.filter(|_| pi.subagents.is_ours(id)) {
                gentle.children.stop(id, pi, &mut gentle.server);
                let task = pi.subagents.get(id).map(|task| task.listed());
                let data = json!({"agent": task, "requested": true});
                pi.reply(reply(""), Ok(data));
                return None;
            }
            if pi.subagents.get(id).is_some() {
                agent.stop_subagent(id, reply("agents_unavailable"), pi, link);
                return None;
            }
            invalid("There is no such subagent")
        }
        Some("get_profile_binding") => {
            let own = gentle.and_then(|gentle| gentle.children.profile.as_ref());
            match own {
                _ if params.as_object().is_some_and(|given| !given.is_empty()) => {
                    invalid("Invalid profile binding parameters")
                }
                Some(Ok(profile)) => (reply(""), Ok(binding(profile))),
                _ => (reply(UNAVAILABLE), Err(NO_PROFILE.into())),
            }
        }
        Some("clear_profile_binding") => match gentle {
            _ if params.as_object().is_some_and(|given| !given.is_empty()) => {
                invalid("Invalid profile binding parameters")
            }
            Some(gentle) => match clear(gentle, pi) {
                Ok(data) => (reply(""), Ok(data)),
                Err(why) => (reply(UNAVAILABLE), Err(why)),
            },
            None => (reply(UNAVAILABLE), Err(NO_PROFILE.into())),
        },
        Some("apply_profile") => {
            let known = ["profile", "mode", "confirmation"];
            let given = params.as_object().into_iter().flatten();
            let whole = given.into_iter().all(|(key, _)| known.contains(&&**key));
            let name = params["profile"].as_str();
            let name = name.filter(|name| (1..=MAX_NAME).contains(&name.len()) && whole);
            match (name, params["mode"].as_str()) {
                (Some(name), Some("session")) => {
                    return Some(ForHost::Apply {
                        request: request["requestId"].clone(),
                        name: name.into(),
                    });
                }
                // It writes Gentle Shell's own files, by its own rules.
                (Some(profile), Some("default")) => {
                    let why = format!(
                        "\"{profile}\" was not made the default: that needs a session that \
                         Gentle Shell runs. Choose one of its models here first."
                    );
                    (reply(""), Ok(not_applied(profile, "default", &why)))
                }
                _ => invalid("Invalid apply_profile parameters"),
            }
        }
        Some("list_sessions") => {
            if let Some(query) = sessions::query(params) {
                let reply = reply("sessions_unavailable");
                return Some(ForHost::List { query, reply });
            }
            invalid("Invalid sessions parameters")
        }
        Some("switch_session") => {
            if let Some((id, scope)) = sessions::wanted(params) {
                let request = request["requestId"].clone();
                return Some(ForHost::Switch { request, id, scope });
            }
            invalid("Invalid sessions parameters")
        }
        method => {
            let method = method.unwrap_or("This");
            let message = format!("{method} isn't available with {}", name);
            (reply("unsupported_method"), Err(message))
        }
    };
    pi.reply(reply, answer);
    None
}
