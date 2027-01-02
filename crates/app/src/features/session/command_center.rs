//! What the Command center reads of a session and sends to it without opening
//! its tab. The reads take only what the tab already holds: none of them
//! starts, wakes or asks its agent.

use std::collections::HashSet;
use std::time::Instant;

use gentle_core::activity::ThreadItem;
use gentle_core::command_center::{
    AgentNumbers, Letter, ToDo, rpc_sessions, ssh_destinations, writes,
};
use gentle_core::notices::{self, Mark, Notice};
use gentle_core::questionnaire;
use gentle_core::resources::{self, Kind, Resource};
use gentle_core::text::first_line;
use gentle_core::tools;
use gentle_core::transcript::{Block, Dirty, Item, ToolStatus, is_agent_wake};
use gpui_kit::*;
use pi_rpc::UiMethod;
use pi_rpc::desktop_rpc::SessionQuestionContext;
use pi_rpc::remote::relay::{Question, SessionInfo};
use serde_json::Value;

use super::events::{content_text, tool_output};
use super::message::Message;
use super::state::{BackendStatus, Preload};
use super::submit::shell_command;
use super::view::select_labels;
pub(crate) use super::view::{checkbox_box, checkbox_option};
use super::{SessionEvent, SessionView};
use crate::features::browser::external;
use crate::shared::language;

/// The windows that show the Command center now.
#[derive(Default)]
struct Showing(HashSet<WindowId>);

impl Global for Showing {}

/// `window` shows the Command center now, or doesn't.
pub(crate) fn command_center_shows(shows: bool, window: &Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let showing = cx.default_global::<Showing>();
    if shows {
        showing.0.insert(id);
    } else {
        showing.0.remove(&id);
    }
}

/// What a session asks the user now.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionQuestion {
    /// Names it in [`SessionView::answer_question`].
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) kind: QuestionKind,
    /// When this tab received it, in Unix milliseconds.
    pub(crate) asked_at: u64,
    /// When it was asked, when that is known: not of one that already waited
    /// when the tab got to its session.
    pub(crate) since: Option<u64>,
}

/// How a question is answered.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum QuestionKind {
    /// One of these, as [`pi_rpc::UiAnswer::Value`] and word for word.
    Choose(Vec<String>),
    /// The same with several choices ([`checkbox_option`]): each one marked
    /// asks the same list again, until one that is no choice ends it.
    Several(Vec<String>),
    /// Yes or no, as [`pi_rpc::UiAnswer::Confirmed`].
    Confirm { message: String },
    /// A line of text, as [`pi_rpc::UiAnswer::Value`].
    Write { placeholder: Option<String> },
    /// Only its own view takes the answer: a long text to edit, or a question
    /// for the terminal.
    OpenSession,
}

impl SessionQuestion {
    /// The question the list of its machine says a session with no tab built
    /// waits on. One that is cut there is read in its tab.
    pub(crate) fn listed(asked: &Question) -> Self {
        Self {
            id: asked.id.clone(),
            title: asked.title.clone(),
            kind: match asked.method.as_str() {
                _ if asked.cut => QuestionKind::OpenSession,
                "select" => QuestionKind::list(&asked.options),
                "confirm" => QuestionKind::Confirm {
                    message: asked.message.clone(),
                },
                "input" => QuestionKind::Write { placeholder: None },
                _ => QuestionKind::OpenSession,
            },
            asked_at: asked.asked.unwrap_or_default(),
            since: asked.asked,
        }
    }

    /// Its title and its options as the user reads them, as its tab's card
    /// shows them. Only to show: it is answered with the option as it came.
    pub(crate) fn shown(&self, cx: &App) -> (String, Vec<String>) {
        let options = match &self.kind {
            QuestionKind::Choose(options) | QuestionKind::Several(options) => &options[..],
            _ => &[],
        };
        match select_labels(&self.title, options, cx) {
            Some((title, labels, _)) => (title, labels),
            None => (self.title.clone(), options.to_vec()),
        }
    }
}

impl QuestionKind {
    fn list(options: &[String]) -> Self {
        if options.iter().any(|o| checkbox_option(o).is_some()) {
            Self::Several(options.to_vec())
        } else {
            Self::Choose(options.to_vec())
        }
    }
}

/// What a session told about a question, to answer it knowing more.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct QuestionContext {
    /// Which one it is, from 1, and of how many, when they were asked in one
    /// go.
    pub(crate) step: Option<(usize, usize)>,
    pub(crate) options: Vec<QuestionOption>,
    /// It takes several options.
    pub(crate) several: bool,
    /// What the agent said about it.
    pub(crate) about: SessionQuestionContext,
}

impl QuestionContext {
    /// The same of a `question` that is only listed, from the `details` its
    /// server gives of the session.
    pub(crate) fn listed(question: &SessionQuestion, details: &Value) -> Self {
        let told = &details["question"];
        let told = (told["id"] == question.id.as_str()).then_some(told);
        let option = |marked, label: &str| QuestionOption {
            label: label.into(),
            description: told
                .and_then(|told| told["descriptions"][label].as_str())
                .filter(|means| !means.is_empty())
                .map(str::to_string),
            preview: None,
            marked,
        };
        let options = match &question.kind {
            QuestionKind::Choose(options) => options.iter().map(|o| option(false, o)).collect(),
            QuestionKind::Several(options) => {
                let rows = options.iter().filter_map(|o| checkbox_option(o));
                rows.map(|(marked, label)| option(marked, label)).collect()
            }
            _ => Vec::new(),
        };
        let place = |name: &str| told?[name].as_u64()?.try_into().ok();
        Self {
            step: place("number")
                .zip(place("of"))
                .filter(|(_, total)| *total > 1),
            options,
            several: false,
            about: told
                .and_then(|told| serde_json::from_value(told["context"].clone()).ok())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) struct QuestionOption {
    pub(crate) label: String,
    pub(crate) description: Option<String>,
    /// How it would look, as text.
    pub(crate) preview: Option<String>,
    pub(crate) marked: bool,
}

/// One of a session's subagents.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SessionSubagent {
    pub(crate) id: String,
    /// What people call it (`Explore 2`, [`AgentNumbers::name`]).
    pub(crate) name: String,
    /// The same as its session knows it (`gentle-ai-explore 2`).
    pub(crate) real_name: String,
    /// What it was started for, when that is known: its label, else the start
    /// of its task.
    pub(crate) label: Option<String>,
    pub(crate) state: SubagentState,
    /// The last step it reported, unless it only repeats its state.
    pub(crate) doing: Option<String>,
}

/// What a subagent is about, to read before writing to its session.
#[derive(Debug, PartialEq)]
pub(crate) struct SubagentContext {
    pub(crate) needs: Needs,
    /// What it was asked to do.
    pub(crate) asked: Option<String>,
    pub(crate) did: Did,
    /// The last thing it said: its result, once it finished.
    pub(crate) said: Option<String>,
    /// Why it failed.
    pub(crate) failure: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Needs {
    /// Nothing: it works, or it ended.
    Nothing,
    /// Its turn to start.
    Turn,
    /// An answer, to this question when it is known.
    Answer(Option<String>),
}

/// What is known of what a subagent did.
#[derive(Debug, PartialEq)]
pub(crate) enum Did {
    /// It was asked for, and it didn't come yet.
    Reading,
    /// Its latest steps, and whether there were `more` before.
    Steps { steps: Vec<Step>, more: bool },
    /// Its session can't tell.
    Unreadable,
}

/// A tool a subagent used.
#[derive(Debug, PartialEq)]
pub(crate) struct Step {
    pub(crate) text: String,
    pub(crate) running: bool,
    pub(crate) failed: bool,
}

/// The steps of a subagent told at most.
const STEPS: usize = 6;

/// The most letters of a task that stand for a label.
const TASK_START: usize = 120;

/// With it a subagent asks its session, and waits for the reply.
const ASKS_SESSION: &str = "subagent_parent_message";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubagentState {
    Running,
    /// Queued, or waiting on something.
    Waiting,
    Finished,
    Failed,
    /// Cancelled before it finished.
    Stopped,
}

/// When a session that took a message sends it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Taken {
    Now,
    /// Once its agent is up, or its machine sent its conversation.
    OnceUp,
}

/// Why a session didn't take a message: nothing was sent or kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NotTaken {
    /// It says nothing: blank, or a `!` with no command.
    Empty,
    /// It opens another conversation, or a queued message is being edited.
    Busy,
    /// An earlier one still waits for its agent.
    OneWaits,
    /// Its machine is out of reach.
    Away,
    /// Its agent stopped or couldn't start.
    Stopped,
    /// What goes with it can't go to this session, and why.
    Unfit(String),
}

/// Why a message a session took didn't go after all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// What its agent said.
    Agent(String),
    /// What goes with it can't, as [`NotTaken::Unfit`] says.
    Unfit(String),
}

/// What the tab holds of its session's conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Loaded {
    /// Nothing, and nothing is on its way ([`SessionView::load`]).
    No,
    Loading,
    /// Its agent stopped or couldn't start before it told it, and why.
    Failed(String),
    Yes,
}

impl SubagentState {
    fn of(status: &str) -> Self {
        match status {
            "running" => Self::Running,
            "queued" | "waiting" => Self::Waiting,
            "failed" | "error" | "timed_out" | "interrupted" => Self::Failed,
            "cancelled" | "stopped" | "aborted" => Self::Stopped,
            // Any other word is no longer at work (`is_active_status`).
            _ => Self::Finished,
        }
    }
}

impl SessionView {
    /// What the session asks now, or `None` when it waits on no answer.
    pub(crate) fn question(&self) -> Option<SessionQuestion> {
        let Some(dialog) = self.extension.dialogs.front() else {
            let sections = self.desktop.sections();
            let question = sections.pending_question(Instant::now())?;
            return Some(SessionQuestion {
                id: question.opened_at.clone(),
                title: question.question.clone(),
                kind: QuestionKind::OpenSession,
                asked_at: sections.question_since()?,
                since: gentle_core::sessions::parse_iso_ms(&question.opened_at)
                    .and_then(|opened| opened.try_into().ok()),
            });
        };
        let (title, kind) = match &dialog.method {
            UiMethod::Select { title, options } => (title, QuestionKind::list(options)),
            UiMethod::Confirm { title, message } => (
                title,
                QuestionKind::Confirm {
                    message: message.clone(),
                },
            ),
            UiMethod::Input { title, placeholder } => (
                title,
                QuestionKind::Write {
                    placeholder: placeholder.clone(),
                },
            ),
            UiMethod::Editor { title, .. } => (title, QuestionKind::OpenSession),
            // Not dialogs: they never wait in the queue.
            _ => return None,
        };
        Some(SessionQuestion {
            id: dialog.id.clone(),
            title: title.clone(),
            kind,
            asked_at: dialog.asked_at,
            since: dialog.known.then_some(dialog.asked_at),
        })
    }

    /// What its session told about `question`: the feed describes the whole
    /// questionnaire, and only the one that reads the same says anything.
    pub(crate) fn question_context(&self, question: &SessionQuestion) -> QuestionContext {
        let sections = self.desktop.sections();
        let feed = sections.questionnaire().or_else(|| {
            // Without a dialog, the question itself is the feed's.
            sections.pending_question(Instant::now())
        });
        let found = feed.and_then(|feed| {
            let asked = feed.questions.iter();
            let mut asked = asked
                .map(|asked| (asked.header.as_deref(), asked.question.as_str()))
                .collect::<Vec<_>>();
            // Without a dialog, it is the first one of the feed.
            if question.id == feed.opened_at {
                return (!asked.is_empty()).then_some((feed, 0));
            }
            // It looks for one among several: the only one is found too.
            asked.push((None, ""));
            let step = questionnaire::step(&question.title, asked.into_iter())?;
            (step.index < feed.questions.len()).then_some((feed, step.index))
        });
        let told = found.map(|(feed, at)| &feed.questions[at]);
        let dialog = self.extension.dialogs.front();
        let dialog = dialog.filter(|dialog| dialog.id == question.id);
        let rows: Vec<(bool, &str)> = match dialog.map(|dialog| &dialog.method) {
            Some(UiMethod::Select { options, .. }) => match question.kind {
                QuestionKind::Several(_) => {
                    options.iter().filter_map(|o| checkbox_option(o)).collect()
                }
                _ => options.iter().map(|option| (false, &option[..])).collect(),
            },
            Some(_) => Vec::new(),
            None => {
                let told = told.iter().flat_map(|told| &told.options);
                told.map(|option| (false, &option.label[..])).collect()
            }
        };
        let previews = found.and_then(|(feed, at)| {
            let call = self.tool_args(feed.tool_call_id.as_deref()?)?;
            call["questions"][at]["options"].as_array()
        });
        let options = rows.into_iter().enumerate().map(|(ix, (marked, label))| {
            // The feed cuts long labels.
            let same = |known: &str| match known.strip_suffix('…') {
                Some(cut) => label.starts_with(cut),
                None => label == known,
            };
            let told = told.and_then(|told| told.options.get(ix));
            let described = told.filter(|option| same(&option.label));
            let previewed = previews.and_then(|options| options.get(ix));
            let previewed = previewed.filter(|option| option["label"] == label);
            QuestionOption {
                label: label.to_string(),
                description: described.and_then(|option| option.description.clone()),
                preview: previewed
                    .and_then(|option| option["preview"].as_str())
                    .map(str::to_string),
                marked,
            }
        });
        let options = options.collect();
        // A choice's dialog has the question alone for a title, as one with an
        // empty header.
        let choice = sections.choice().and_then(|feed| {
            let asked = feed.questions.first()?;
            let both = [(None, &asked.question[..]), (None, "")];
            let same = questionnaire::step(&format!(": {}", question.title), both.into_iter());
            same.map(|_| asked)
        });
        let about = told.or(choice).and_then(|asked| asked.context.clone());
        QuestionContext {
            step: found
                .map(|(feed, at)| (at + 1, feed.questions.len()))
                .filter(|(_, total)| *total > 1),
            several: dialog.is_none() && told.is_some_and(|told| told.multi),
            options,
            about: about.unwrap_or_default(),
        }
    }

    /// Whether its session is on record as waiting on a questionnaire, also
    /// between two of its questions.
    ///
    /// It is the id [`Self::question`] gives it while no dialog of its shows.
    pub(crate) fn on_a_questionnaire(&self) -> Option<String> {
        let feed = self.desktop.sections().questionnaire()?;
        Some(feed.opened_at.clone())
    }

    /// The arguments of the tool call `id` of the conversation on screen.
    fn tool_args(&self, id: &str) -> Option<&Value> {
        let transcript = self.history.live().unwrap_or(&self.transcript);
        transcript.items.iter().rev().find_map(|item| match item {
            Item::Tool { call_id, args, .. } if call_id == id => Some(args),
            _ => None,
        })
    }

    /// Whether the Command center shows in its window, and so what the session
    /// asks, its tasks and how it ended: no toast repeats it.
    pub(super) fn told_by_command_center(&self, cx: &App) -> bool {
        let window = self.window_handle.window_id();
        cx.try_global::<Showing>()
            .is_some_and(|showing| showing.0.contains(&window))
    }

    /// The conversation its backend shows, by an id of this tab that is never
    /// reused. One being opened isn't it yet ([`Self::conversation`]).
    pub(crate) fn conversation_shown(&self) -> u64 {
        self.identity.shown()
    }

    /// The Pi id of its session, by which the others write to it.
    pub(crate) fn pi_id(&self) -> Option<&str> {
        self.identity.session_id()
    }

    /// Whether `id` is what the others write to it by: Pi's, or the one of its
    /// agent's own.
    pub(crate) fn answers_to(&self, id: &str) -> bool {
        self.identity.answers_to(id)
    }

    /// Tell who wrote to whom with this `event` of the agent, if somebody did,
    /// what the user wrote to it, and where the `ssh` it runs goes and the ids of
    /// the sessions it names: nothing else of its command.
    pub(super) fn tell_letters(&mut self, event: &Value, cx: &mut Context<Self>) {
        let part = |key: &str| event[key].as_str().unwrap_or_default();
        let (call, tool) = (part("toolCallId"), part("toolName"));
        let letters = match part("type") {
            "tool_execution_start" if writes(tool) => {
                let now = self.listed_helpers();
                let launches = &mut self.activity.launches;
                launches.started(call, tool, &event["args"], &now);
                Vec::new()
            }
            "tool_execution_start" if matches!(tool, "bash" | "bash_background") => {
                let command = event["args"]["command"].as_str().unwrap_or_default();
                for to in ssh_destinations(command) {
                    let sessions = rpc_sessions(command);
                    cx.emit(SessionEvent::RanSsh { to, sessions });
                }
                return;
            }
            "tool_execution_end" if writes(tool) => {
                let args = self.tool_args(call).cloned().unwrap_or_default();
                let failed = event["isError"] == true;
                let (details, text) = (&event["result"]["details"], tool_output(event));
                let launches = &mut self.activity.launches;
                launches.ended(call, tool, &args, failed, details, &text)
            }
            "message_end" if event["message"]["role"] == "custom" => {
                let message = &event["message"];
                let kind = message["customType"].as_str().unwrap_or_default();
                let text = content_text(&message["content"]);
                let letter = Letter::received(kind, &message["details"], &text);
                letter.into_iter().collect()
            }
            "message_end" if event["message"]["role"] == "user" => {
                let text = content_text(&event["message"]["content"]);
                if !is_agent_wake(text.trim()) {
                    cx.emit(SessionEvent::UserWrote);
                }
                return;
            }
            _ => return,
        };
        for letter in letters {
            cx.emit(SessionEvent::Wrote(letter));
        }
        self.tell_launched(cx);
    }

    /// Tell what the helpers that are listed by now were launched for.
    pub(super) fn tell_launched(&mut self, cx: &mut Context<Self>) {
        if self.activity.launches.is_empty() {
            return;
        }
        let now = self.listed_helpers();
        for letter in self.activity.launches.listed(&now) {
            cx.emit(SessionEvent::Wrote(letter));
        }
    }

    /// The id and the agent of each helper.
    fn listed_helpers(&self) -> Vec<(String, String)> {
        let helpers = self.helpers().into_iter();
        let listed = helpers.map(|helper| (helper.id().into(), helper.agent().into()));
        listed.collect()
    }

    /// Whether its agent stopped or couldn't start: it asks nothing more.
    pub(crate) fn stopped(&self) -> bool {
        matches!(
            self.backend.status,
            BackendStatus::Failed(_) | BackendStatus::Exited(_) | BackendStatus::FolderMissing
        )
    }

    /// Whether its agent was ever asked to start, or its session followed.
    pub(crate) fn started(&self) -> bool {
        self.backend.started
    }

    /// Whether its conversation is still to come: before it does, not even
    /// whether a turn runs is known.
    fn conversation_due(&self) -> bool {
        matches!(self.backend.status, BackendStatus::Starting)
            || self.awaiting_workspace_snapshot
            || (self.remote.is_some() && self.remote_shown.is_none())
    }

    /// What it holds of its session, to be read without its tab. One that
    /// starts with a message for it says so instead of loading.
    pub(crate) fn loaded(&self, cx: &App) -> Loaded {
        if !self.started() {
            return Loaded::No;
        }
        // What the tab says of an exit is no conversation.
        let mut items = self.transcript.items.iter();
        let holds = items.any(|item| !matches!(item, Item::Notice { .. }));
        if self.stopped() {
            if self.remote_shown.is_some() || (holds && !self.follows_a_server()) {
                return Loaded::Yes;
            }
            let why = self.failure(cx);
            let why = why.or_else(|| Some(self.stopped_card_text(cx)?.1));
            return Loaded::Failed(why.unwrap_or_default());
        }
        let due = self.conversation_due() || self.backend.preload == Preload::Reading;
        // What was read stays to be read while its agent starts again.
        if self.holds_message() || holds || !due {
            return Loaded::Yes;
        }
        // Asleep when its machine came back, awake by now or not: nothing
        // attached it again, or nothing answered.
        if self.reconnecting && self.attaches_when_asked(cx) {
            return Loaded::No;
        }
        Loaded::Loading
    }

    /// Bring its conversation, as showing its tab does: its agent starts
    /// unless a server runs it already, and one asleep wakes.
    pub(crate) fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reconnecting {
            self.attach_deferred(true, cx);
        } else {
            self.ensure_started(window, cx);
        }
    }

    /// Whether a message it took waits for its agent to be up.
    pub(crate) fn message_waits(&self) -> bool {
        self.holds_message() && !self.stopped()
    }

    /// Whether it has a message its agent didn't get, up or not.
    pub(crate) fn holds_message(&self) -> bool {
        self.backend.pending_prompt.is_some()
    }

    #[cfg(test)]
    pub(super) fn waiting_text(&self) -> Option<&str> {
        let waiting = self.backend.pending_prompt.as_ref();
        waiting.map(|message| message.text.as_str())
    }

    /// Take back the message that waits for its agent: it gets it no more.
    pub(crate) fn take_waiting_message(&mut self) -> Option<Message> {
        self.backend.pending_prompt.take()
    }

    /// The error its last turn ended in. None while another one runs or was
    /// asked for, and none for a turn the user stopped.
    pub(super) fn turn_error(&self) -> Option<&str> {
        let transcript = self.history.live().unwrap_or(&self.transcript);
        if transcript.running {
            return None;
        }
        let mut items = transcript.items.iter().rev();
        items.find_map(|item| match item {
            // How the transcript keeps a message the user cut short.
            Item::Assistant { error, .. } => {
                Some(error.as_deref().filter(|error| *error != "Aborted"))
            }
            Item::User { .. } => Some(None),
            _ => None,
        })?
    }

    /// What its tab calls starting its agent again, when it offers that.
    pub(crate) fn restart_label(&self) -> Option<&'static str> {
        match self.backend.status {
            BackendStatus::Exited(_) => Some("session.view.restart"),
            BackendStatus::Failed(_) | BackendStatus::FolderMissing => {
                Some("session.view.try_again")
            }
            BackendStatus::Starting | BackendStatus::Ready(_) => None,
        }
    }

    /// Start its agent again, as its tab's button does.
    pub(crate) fn start_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.backend.status, BackendStatus::FolderMissing) {
            self.retry_start(window, cx);
        } else {
            self.restart_stopped(window, cx);
        }
    }

    /// Its list of tasks, as its tab has it.
    pub(crate) fn to_do(&self) -> Option<ToDo<'_>> {
        ToDo::of(&self.todo.tasks)
    }

    /// Its subagents, in the order they were launched.
    pub(crate) fn subagents(&self) -> Vec<SessionSubagent> {
        let helpers = self.helpers();
        let mut numbers = self.agents_panel.numbers.borrow_mut();
        let conversation = self.conversation_shown();
        if numbers.0 != conversation {
            *numbers = (conversation, AgentNumbers::default());
        }
        let listed = helpers.iter();
        let listed = listed.map(|helper| (helper.id(), helper.agent(), helper.launched_at()));
        numbers.1.see(listed);
        let start = |task: &str| first_line(task.trim(), TASK_START);
        // As launched, which nothing they do changes.
        let mut helpers = helpers;
        helpers.sort_by_key(|helper| numbers.1.place(helper.id()));
        helpers
            .iter()
            .map(|helper| SessionSubagent {
                id: helper.id().to_string(),
                name: numbers.1.name(helper.id(), helper.agent()),
                real_name: numbers.1.real_name(helper.id(), helper.agent()),
                label: helper
                    .label()
                    .filter(|label| !label.trim().is_empty())
                    .map(str::to_string)
                    .or_else(|| helper.prompt().map(start))
                    .filter(|label| !label.is_empty()),
                state: SubagentState::of(helper.status()),
                doing: helper
                    .last_step()
                    .filter(|step| *step != helper.status().replace('_', " ")),
            })
            .collect()
    }

    /// Read what the subagent `id` does while the Command center shows it, or
    /// stop reading. Only this asks for it, and only when the
    /// `gentle-agents` widget doesn't have it.
    pub(crate) fn read_subagent(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        if self.agents_panel.read_outside.as_deref() != id {
            self.agents_panel.read_outside = id.map(str::to_string);
            self.sync_subagent_thread(cx);
        }
    }

    /// What the subagent `id` is about; none once it isn't listed.
    pub(crate) fn subagent_context(&self, id: &str) -> Option<SubagentContext> {
        let helpers = self.helpers();
        let helper = helpers.iter().find(|helper| helper.id() == id)?;
        let output = self.desktop.output();
        let read = output.thread().filter(|read| read.id == id);
        let (thread, cut) = match (helper.live(), read) {
            (Some(live), _) => (Some(&live.thread), false),
            (None, Some(read)) => (read.thread.as_ref(), read.truncated),
            (None, None) => (None, false),
        };
        let items = thread.map(|thread| &thread.items[..]).unwrap_or_default();
        let question = items.iter().rev().find_map(|item| match item {
            ThreadItem::Tool {
                name,
                args,
                running: true,
                ..
            } if name == ASKS_SESSION => {
                let args: Value = serde_json::from_str(args).unwrap_or_default();
                // A notification waits for nobody.
                let asks = args["kind"] != "notification";
                asks.then(|| args["message"].as_str().map(str::to_string))
            }
            _ => None,
        });
        let needs = match (helper.status(), question) {
            (_, Some(question)) if helper.is_active() => Needs::Answer(question),
            ("waiting", _) => Needs::Answer(None),
            ("queued", _) => Needs::Turn,
            _ => Needs::Nothing,
        };
        let did = match thread {
            Some(thread) => {
                let steps = items.iter().filter_map(step).collect::<Vec<_>>();
                let from = steps.len().saturating_sub(STEPS);
                Did::Steps {
                    more: cut || thread.dropped > 0 || from > 0,
                    steps: steps.into_iter().skip(from).collect(),
                }
            }
            None if read.is_some_and(|read| read.failure.is_some()) => Did::Unreadable,
            None if output.thread_supported() => Did::Reading,
            None => Did::Unreadable,
        };
        let said = items.iter().rev().find_map(|item| match item {
            ThreadItem::Text { text } if !text.trim().is_empty() => Some(text.trim().to_string()),
            _ => None,
        });
        let asked = self.launch_task(id).or(helper.prompt());
        Some(SubagentContext {
            needs,
            asked: asked.map(|asked| asked.trim().to_string()),
            did,
            said,
            failure: helper.error().map(str::to_string),
        })
    }

    /// The whole task the call that launched the subagent `id` gave it, when
    /// the conversation on screen has that call and it says which one it was.
    fn launch_task(&self, id: &str) -> Option<&str> {
        let transcript = self.history.live().unwrap_or(&self.transcript);
        transcript.items.iter().rev().find_map(|item| match item {
            Item::Tool {
                name,
                args,
                details,
                ..
            } if name == "subagent_run" && details["gentleAgents"]["taskId"] == id => {
                let task = ["prompt", "task"]
                    .iter()
                    .find_map(|key| args[*key].as_str());
                task.filter(|task| !task.trim().is_empty())
            }
            _ => None,
        })
    }

    /// The last text the assistant wrote, also while it is still writing it.
    /// Reading it looks at one message ([`Self::sync_last_said`] finds it).
    pub(crate) fn last_said(&self) -> Option<&str> {
        let transcript = self.history.live().unwrap_or(&self.transcript);
        let at = self.said_at.and_then(|ix| transcript.items.get(ix));
        at.and_then(said).or_else(|| self.history.last_said())
    }

    /// The pages its conversation names and the files it wrote, as far as it is
    /// loaded.
    pub(crate) fn points(&self) -> Vec<Resource> {
        let live = self.points.iter().map(|(_, resource)| resource);
        let mut latest = resources::latest(self.history.points().iter().chain(live));
        // One file may be written by two paths.
        let mut files = HashSet::new();
        latest.retain(|one| {
            let file = (one.kind == Kind::File).then(|| self.paths.of_tool(&one.at));
            file.flatten().is_none_or(|file| files.insert(file.path))
        });
        latest
    }

    /// The last notice it wrote to other sessions, as far as its conversation
    /// is loaded.
    pub(crate) fn notice(&self) -> Option<Notice> {
        notices::latest(self.marks())
    }

    /// What its machine calls this session, once one of another machine wrote
    /// to it.
    pub(crate) fn activation(&self) -> Option<&str> {
        let heard = self.marks().filter_map(|mark| match mark {
            Mark::Heard(heard) => heard.activation.as_deref(),
            _ => None,
        });
        heard.last()
    }

    fn marks(&self) -> impl Iterator<Item = &Mark> {
        let live = self.marks.iter().map(|(_, mark)| mark);
        self.history.marks().iter().chain(live)
    }

    /// Open `resource` where the links of its conversation do. A file or a
    /// local page of another machine isn't here: its address is copied.
    pub(crate) fn open_resource(&mut self, resource: &Resource, cx: &mut Context<Self>) {
        let at = resource.at.clone();
        match resource.kind {
            Kind::File | Kind::Local if self.is_remote() => self.copy_text(at, cx),
            Kind::File => {
                if let Some(found) = self.paths.of_tool(&at) {
                    cx.emit(SessionEvent::OpenFile {
                        path: found.path,
                        line: found.line,
                    });
                }
            }
            _ if self.is_remote() || external::agent_pages(cx).outside() => {
                external::open(&at, cx);
            }
            _ => cx.emit(SessionEvent::OpenWeb(at)),
        }
    }

    /// Bring [`Self::last_said`], [`Self::points`] and [`Self::notice`] up to
    /// date with what changed in the conversation: `dirty` on screen, or in the
    /// live end while older pages are.
    pub(super) fn sync_last_said(&mut self, dirty: Option<Dirty>) {
        let (transcript, dirty) = match self.history.detached() {
            Some(live) => {
                let dirty = live.take_dirty();
                (&*live, dirty)
            }
            None => (&self.transcript, dirty),
        };
        let Some(dirty) = dirty else {
            return;
        };
        let find = |items: &[Item]| items.iter().rposition(|item| said(item).is_some());
        let from = dirty.from.min(transcript.items.len());
        let (before, changed) = transcript.items.split_at(from);
        self.points.retain(|(ix, _)| *ix < from);
        self.marks.retain(|(ix, _)| *ix < from);
        for (ix, item) in changed.iter().enumerate() {
            let points = points_to(item).into_iter();
            self.points.extend(points.map(|to| (from + ix, to)));
            let marks = notices::marks(item).into_iter();
            self.marks.extend(marks.map(|mark| (from + ix, mark)));
        }
        self.said_at = match (find(changed), self.said_at) {
            (Some(ix), _) => Some(from + ix),
            (None, Some(ix)) if ix < from => Some(ix),
            // It was one of the changed ones, and says nothing any more.
            (None, Some(_)) => find(before),
            (None, None) => None,
        };
    }

    /// Send `message` as typing it in the composer would (a steer while a turn
    /// runs, a `!command`, a native command), leaving the composer as it is.
    /// A session not up yet starts, or attaches again, and gets it then.
    /// An error says why it can't take it: nothing was sent or kept. What only
    /// the disk or its agent can tell comes with [`SessionEvent::Settled`].
    pub(crate) fn send_message(
        &mut self,
        message: impl Into<Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Taken, NotTaken> {
        let mut message = message.into();
        message.text = message.text.trim().to_string();
        let no_command = |command| shell_command(command).is_none();
        if message.is_blank() || message.text.strip_prefix('!').is_some_and(no_command) {
            return Err(NotTaken::Empty);
        }
        let switching = self.conversation() != self.conversation_shown();
        if switching || self.fork_pending || self.going_to().is_some() || self.edit_waiting() {
            return Err(NotTaken::Busy);
        }
        if self.backend.pending_prompt.is_some() {
            return Err(NotTaken::OneWaits);
        }
        if let Some(why) = self.unfit(&message, cx) {
            return Err(NotTaken::Unfit(why));
        }
        if self.reconnecting && !self.attach_deferred(false, cx) {
            return Err(NotTaken::Away);
        }
        let waits = self.reconnecting
            || match self.backend.status {
                _ if !self.backend.started => true,
                BackendStatus::Starting | BackendStatus::Ready(_) => self.conversation_due(),
                BackendStatus::Failed(_)
                | BackendStatus::Exited(_)
                | BackendStatus::FolderMissing => return Err(NotTaken::Stopped),
            };
        self.backend.pending_prompt = Some(message);
        self.backend.prompt_for = self.conversation();
        if !waits {
            self.run_pending_prompt(cx);
            return Ok(Taken::Now);
        }
        self.ensure_started(window, cx);
        if matches!(
            self.backend.status,
            BackendStatus::Failed(_) | BackendStatus::FolderMissing
        ) {
            self.backend.pending_prompt = None;
            return Err(NotTaken::Stopped);
        }
        Ok(Taken::OnceUp)
    }
}

/// A tool a subagent used, as its card is headed in a tab. What it asked its
/// session is told on its own.
fn step(item: &ThreadItem) -> Option<Step> {
    let ThreadItem::Tool {
        name,
        args,
        running,
        is_error,
        ..
    } = item
    else {
        return None;
    };
    if name == ASKS_SESSION {
        return None;
    }
    // Long arguments come cut, and then only the tool is known.
    let args = serde_json::from_str(args).unwrap_or_default();
    let summary = tools::summarize(name, &args, &Value::Null);
    let text = format!("{} {}", summary.title, summary.subject);
    Some(Step {
        text: text.trim().to_string(),
        running: *running,
        failed: *is_error,
    })
}

/// Why the session its server lists as failed did.
pub(crate) fn listed_failure(info: &SessionInfo, cx: &App) -> String {
    let stopped = || language::text(cx, "session.view.stopped");
    info.error.clone().unwrap_or_else(stopped)
}

/// The pages that `item` names, when somebody wrote it, or the file it wrote.
/// What a command prints or a file holds isn't the session's.
pub(super) fn points_to(item: &Item) -> Vec<Resource> {
    match item {
        Item::User { text, .. } | Item::Custom { text, .. } => resources::links(text),
        Item::Assistant { blocks, .. } => {
            let texts = blocks.iter().filter_map(|block| match block {
                Block::Text(text) => Some(resources::links(text)),
                _ => None,
            });
            texts.flatten().collect()
        }
        Item::Tool {
            name,
            args,
            status: ToolStatus::Done,
            ..
        } if matches!(name.as_str(), "edit" | "write") => {
            let path = args["path"].as_str().map(str::trim);
            let path = path.filter(|path| !path.is_empty());
            path.map(Resource::file).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// What an assistant message says: its last text that isn't blank.
pub(super) fn said(item: &Item) -> Option<&str> {
    let Item::Assistant { blocks, .. } = item else {
        return None;
    };
    blocks.iter().rev().find_map(|block| match block {
        Block::Text(text) if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })
}
