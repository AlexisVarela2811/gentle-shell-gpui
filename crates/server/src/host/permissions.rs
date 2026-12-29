//! What the user allows in a session is the session's, not of what runs it:
//! the permission mode and each "Allow for this session" ([`Permissions`]).
//! Whatever starts its agent, or another one, tells it both first.
//!
//! What each can take differs. Antigravity has no super-yolo: it runs in the
//! nearest that isn't freer, and the session keeps its own. Claude's and
//! Antigravity's translator go by what was allowed
//! ([`pi_rpc::agents::grants`]). Gentle Shell can't be told that: its question
//! about a command allowed before is answered here. What an agent can't
//! express is asked again, never made into something wider.

use super::*;

use pi_rpc::agents::grants;

const ALLOW_SESSION: &str = "Allow for this session";
const ALLOW_ONCE: &str = "Allow once";

/// What an agent is told as it starts.
#[derive(Default)]
pub(super) struct Told {
    pub commands: Vec<Value>,
    /// The mode in them, with the tag of that request.
    pub mode: Option<(String, u64)>,
}

/// `mode`, when it is a permission mode.
pub(super) fn known_mode(mode: &Value) -> Option<String> {
    let mode = mode.as_str()?;
    let is = mode.parse::<pi_rpc::desktop_rpc::PermissionMode>().is_ok();
    is.then(|| mode.into())
}

/// The mode `agent` runs in for a session in `mode`.
fn nearest(agent: Option<Agent>, mode: &str) -> &str {
    match (agent, mode) {
        (Some(Agent::Antigravity), "super-yolo") => "yolo",
        _ => mode,
    }
}

impl Server {
    /// What `agent` is told of `permissions` as it starts.
    pub(super) fn told_of(
        &self,
        permissions: &Permissions,
        agent: Option<Agent>,
    ) -> Result<Told, String> {
        let mut told = Told::default();
        if let Some(mode) = &permissions.mode {
            let (mode, tag) = (nearest(agent, mode), self.next());
            let params = json!({"mode": mode});
            told.commands.push(crate::intercom::desktop(
                tag,
                "set_permission_mode",
                params,
            )?);
            told.mode = Some((mode.to_string(), tag));
        }
        if agent.is_some() && !permissions.allowed.is_empty() {
            let params = json!({"grants": permissions.allowed});
            told.commands.push(crate::intercom::desktop(
                self.next(),
                "allow_for_session",
                params,
            )?);
        }
        Ok(told)
    }

    /// The same for `session`, and its profile. A bot's is only the owner's to set.
    pub(super) fn told_as_it_wakes(&self, session: &Session) -> Result<Vec<Value>, String> {
        if session.bot_id.is_some() {
            return Ok(Vec::new());
        }
        let mut told = self.told_of(&session.permissions, session.agent)?.commands;
        if let Some(profile) = session.untold_profile() {
            let using = profiles::using(&profile);
            told.push(crate::intercom::desktop(
                self.next(),
                "apply_profile",
                using,
            )?);
        }
        Ok(told)
    }
}

impl Session {
    /// Whether it leaves its conversation to go on in `file`, or in none.
    pub(super) fn leaves(&self, file: Option<&str>) -> bool {
        let had = self.session_file.as_deref();
        had.is_some_and(|had| file != Some(had) && (file.is_some() || Path::new(had).is_file()))
    }

    /// Its conversation is in `file`. In another one than it had, nothing is
    /// allowed yet.
    pub(super) fn goes_on_in(&mut self, file: String) {
        if self.leaves(Some(&file)) {
            self.permissions = Permissions::default();
            self.profile = None;
        }
        self.session_file = Some(file);
    }

    /// Hears in `request`, a widget of its agent, what the user allows. Whether
    /// that changed.
    pub(super) fn note_permissions(&mut self, request: &UiRequest) -> bool {
        let UiMethod::SetWidget {
            key,
            lines: Some(lines),
            ..
        } = &request.method
        else {
            return false;
        };
        // One that is being tried may be left.
        let trying = self.change.as_ref().is_some_and(Change::is_trying);
        if key != pi_rpc::desktop_rpc::WIDGET_KEY || self.bot_id.is_some() || trying {
            return false;
        }
        let said = lines.first().map(|line| serde_json::from_str(line));
        let said: Value = said.and_then(Result::ok).unwrap_or_default();
        let before = self.permissions.clone();
        if said["event"] == "allowed_for_session" {
            for grant in said["data"]["grants"].as_array().into_iter().flatten() {
                self.allow(grant.clone());
            }
        }
        let ours = crate::intercom::is_ours(&said);
        let data = &said["data"];
        // Others have a `mode` too, as a profile's.
        let is_answer = said["ok"] == true
            && (data["default_mode"].is_string() || data["persisted"].is_boolean());
        // Only the answer to a choice says whether it was saved.
        let chosen = is_answer && !ours && data["persisted"].is_boolean();
        if chosen {
            // As claude's own do.
            self.permissions
                .allowed
                .retain(|g| !grants::is_of_a_mode(g));
        }
        // Gentle Shell's own is the session's however it was chosen, the
        // user's default included. The others' can be freer after an "Allow for
        // this session", or the nearest to the session's.
        let is_gentle = self.agent.is_none();
        let told = is_answer || said["event"] == "permission_mode_changed";
        if (chosen || is_gentle && told)
            && let Some(mode) = known_mode(&data["mode"])
        {
            self.permissions.mode = Some(mode);
        }
        if !is_gentle && self.permissions.mode.is_none() && is_answer {
            self.permissions.mode = known_mode(&data["chosen_mode"]);
        }
        self.permissions != before
    }

    fn allow(&mut self, grant: Value) {
        if !self.permissions.allowed.contains(&grant) {
            self.permissions.allowed.push(grant);
        }
    }

    /// Keeps the commands that Gentle Shell runs or asks about, as `event`
    /// tells.
    pub(super) fn note_command(&mut self, event: &Value) {
        let call = event["toolCallId"].as_str().unwrap_or_default();
        match event["type"].as_str() {
            Some("tool_execution_start") if event["toolName"] == "bash" => {
                if let Some(command) = event["args"]["command"].as_str() {
                    self.commands.insert(call.into(), command.into());
                }
            }
            Some("tool_execution_end") => {
                self.commands.remove(call);
            }
            Some("agent_settled") => self.commands.clear(),
            _ => {}
        }
    }

    /// The command that `question` of Gentle Shell is about. It shows only a
    /// part, or without its line breaks, so it is one of those that run now;
    /// nothing when it could be more than one.
    fn asked_command(&self, question: &UiRequest) -> Option<&String> {
        let UiMethod::Select { title, options } = &question.method else {
            return None;
        };
        let (title, shown) = title.split_once('\n')?;
        let asks =
            title.starts_with("Allow guarded ") || title == "Allow recognized data-loss command?";
        if self.agent.is_some() || !asks || !options.iter().any(|o| o == ALLOW_SESSION) {
            return None;
        }
        let mut found = self
            .commands
            .values()
            .filter(|command| is_shown_as(command, shown));
        let first = found.next()?;
        found.all(|other| other == first).then_some(first)
    }

    /// The user answered `question`: what that allows for the session. Whether
    /// it does.
    pub(super) fn note_allowed(&mut self, question: &UiRequest, answer: &UiAnswer) -> bool {
        if !matches!(answer, UiAnswer::Value(value) if value == ALLOW_SESSION) {
            return false;
        }
        let Some(command) = self.asked_command(question).cloned() else {
            return false;
        };
        self.allow(json!({"command": command}));
        true
    }

    /// Answers `question` when it is about a command that was allowed for the
    /// session before. Whether it did.
    pub(super) fn answers_itself(&self, question: &UiRequest) -> bool {
        let Some(command) = self.asked_command(question) else {
            return false;
        };
        // For the session, Gentle Shell allows every push of the same kind.
        let answer = UiAnswer::Value(ALLOW_ONCE.into());
        self.permissions
            .allowed
            .contains(&json!({"command": command}))
            && (self.process.as_ref())
                .is_some_and(|process| process.respond_ui(&question.id, answer).is_ok())
    }
}

/// Whether Gentle Shell shows `command` as `shown`: in one line, with `…`
/// where it cuts it.
fn is_shown_as(command: &str, shown: &str) -> bool {
    let shown = shown.replace("\u{1b}[0m", "");
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let (command, part) = (words(command), words(shown.trim_matches('…')));
    match (shown.starts_with('…'), shown.ends_with('…')) {
        (false, false) => command == part,
        (true, false) => command.ends_with(&part),
        (false, true) => command.starts_with(&part),
        (true, true) => command.contains(&part),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_known_by_the_part_that_is_shown() {
        let long = format!("cd a &&\n  make  {} release", "x".repeat(200));
        let line = long.split_whitespace().collect::<Vec<_>>().join(" ");
        for (command, shown, is) in [
            ("make  all\n", "make all", true),
            ("make all", "make", false),
            ("make all", "all", false),
            (&long, &format!("{}…", &line[..100]), true),
            (&long, "…x release", true),
            (&long, "…make xxx…", true),
            (&long, "…make y…", false),
        ] {
            assert_eq!(is_shown_as(command, shown), is, "{shown}");
        }
    }
}
