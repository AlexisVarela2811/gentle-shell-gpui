//! What the server gives each Gentle Shell session it starts: `run_agent`, for
//! agents of other providers (`run-agent.mjs`, whose engine is `agent-rpc
//! gentle-shell`), and what the session then says of them.

use std::io;
use std::path::Path;
use std::sync::Mutex;

use gentle_core::activity::{self, Activity};

use crate::desktop_rpc::{DesktopAgent, DesktopRecord, decode_payload};
use crate::{LaunchSpec, UiMethod};

const RUN_AGENT: &str = include_str!("run-agent.mjs");

/// The widget with the agents `run_agent` started. It isn't Gentle Shell's own,
/// which has its whole list each time: whoever shows them joins both.
pub const RUN_AGENTS_WIDGET: &str = "gentle-run-agents";
/// The prompt that stops the one whose id follows it.
pub const STOP_RUN_AGENT: &str = "/gentle-run-agents:stop";
/// The prompt that reads the session's `models.json` again, with an id after it.
/// Only while the session does nothing, and its turns and compactions wait for
/// the end.
pub const RELOAD_MODELS: &str = "/gentle-run-agents:reload-models";
/// The widget that answers it, in two lines: the id, and `reloaded`, `failed` or
/// `busy`. The extension clears it right after.
pub const MODELS_RELOAD_WIDGET: &str = "gentle-run-agents:models";
/// The widget, with its id after it, that marks the dialog written right before
/// as a question of an agent. Cleared, nobody waits for its answer any more: Pi
/// writes nothing for it, and only this side knows the dialog's id.
pub(crate) const QUESTION_MARK: &str = "gentle-run-agents:question:";

/// The agents `run_agent` started in a session, those that ended too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunAgents {
    pub agents: Vec<DesktopAgent>,
    /// Their times, labels and threads.
    pub activity: Activity,
}

impl RunAgents {
    /// What `request` says of them, when it is their widget; none once it is
    /// cleared. `None` for any other, and for one that can't be read.
    pub fn told(request: &UiMethod) -> Option<Self> {
        match request {
            UiMethod::SetWidget { key, lines, .. } if key == RUN_AGENTS_WIDGET => {
                Self::parse(lines.as_deref().unwrap_or_default())
            }
            _ => None,
        }
    }

    /// [`Self::told`], from the widget's lines.
    pub fn parse(lines: &[String]) -> Option<Self> {
        let [activity, update] = lines else {
            return lines.is_empty().then(Self::default);
        };
        let Ok(DesktopRecord::Event(update)) = decode_payload(update) else {
            return None;
        };
        Some(Self {
            agents: update.agents_update().ok()?.agents,
            activity: activity::parse(std::slice::from_ref(activity))?,
        })
    }

    pub fn has(&self, id: &str) -> bool {
        self.agents.iter().any(|agent| agent.id == id)
    }

    /// The thread, times and label of the one `id`.
    pub fn live(&self, id: &str) -> Option<&activity::AgentTask> {
        let mut tasks = self.activity.tasks.iter();
        tasks.find(|task| task.summary.id == id)
    }
}

/// Makes `spec`, a Gentle Shell session on this computer, load the extension,
/// kept in `state`. Its engine is `program`, with the folders that the Claude
/// and Antigravity sessions of the same server have: beside `sessions` are the
/// locks that let only one agent write in a folder.
pub fn give_run_agent(
    spec: &mut LaunchSpec,
    state: &Path,
    program: &Path,
    sessions: &Path,
    harness: &Path,
) -> io::Result<()> {
    let file = state.join("extensions").join("run-agent.mjs");
    write_if_changed(&file)?;
    spec.args.push("--extension".into());
    spec.args.push(file.to_string_lossy().into_owned());
    for (name, path) in [
        ("GENTLE_SHELL_AGENTS_PROGRAM", program),
        ("GENTLE_SHELL_AGENTS_SESSIONS", sessions),
        ("GENTLE_SHELL_AGENTS_HARNESS", harness),
    ] {
        spec.env.push((name.into(), path.into()));
    }
    Ok(())
}

/// Sessions can start at once: none reads it half written.
fn write_if_changed(file: &Path) -> io::Result<()> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(|error| error.into_inner());
    if std::fs::read(file).is_ok_and(|text| text == RUN_AGENT.as_bytes()) {
        return Ok(());
    }
    std::fs::create_dir_all(file.parent().unwrap_or(file))?;
    std::fs::write(file, RUN_AGENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn widget(key: &str, lines: Option<Vec<String>>) -> UiMethod {
        UiMethod::SetWidget {
            key: key.into(),
            lines,
            placement: None,
        }
    }

    fn lines() -> Vec<String> {
        let task = json!({"summary": {"id": "agent-1", "agent": "reviewer", "status": "running"}});
        let agent = json!({"id": "agent-1", "agent": "reviewer", "status": "running",
            "lastStep": "running", "usage": {"total": 5, "cost": 0}});
        let activity = json!({"schema": activity::SCHEMA, "tasks": [task]});
        let update = json!({"schema": crate::desktop_rpc::SCHEMA, "kind": "event", "seq": 1,
            "event": "agents_update", "data": {"agents": [agent]}});
        [activity, update].iter().map(Value::to_string).collect()
    }

    #[test]
    fn a_session_says_its_agents_in_a_widget_of_their_own() {
        let told = RunAgents::told(&widget(RUN_AGENTS_WIDGET, Some(lines()))).unwrap();
        assert_eq!(told.agents[0].usage.total, 5);
        assert_eq!(told.live("agent-1").unwrap().summary.agent, "reviewer");
        assert!(told.has("agent-1") && !told.has("agent-2"));
        let cleared = RunAgents::told(&widget(RUN_AGENTS_WIDGET, None));
        assert_eq!(cleared, Some(RunAgents::default()));
        for (key, lines) in [
            ("gentle-agents", lines()),
            (RUN_AGENTS_WIDGET, lines()[..1].to_vec()),
            (RUN_AGENTS_WIDGET, vec!["{".into(), "{".into()]),
        ] {
            assert_eq!(RunAgents::told(&widget(key, Some(lines))), None);
        }
    }

    /// Its other names are what the two sides know each other by.
    #[test]
    fn the_extension_has_the_names_used_here() {
        for name in [
            RUN_AGENTS_WIDGET,
            STOP_RUN_AGENT.trim_start_matches('/'),
            RELOAD_MODELS.trim_start_matches('/'),
            MODELS_RELOAD_WIDGET,
            QUESTION_MARK,
            "GENTLE_SHELL_AGENTS_PROGRAM",
            "GENTLE_SHELL_AGENTS_SESSIONS",
            "GENTLE_SHELL_AGENTS_HARNESS",
        ] {
            assert!(RUN_AGENT.contains(name), "{name}");
        }
    }
}
