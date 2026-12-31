//! Profiles: the native `/gentle:profiles` models screen. Profiles are named
//! routing snapshots in `<config home>/profiles.json`: a library finds one
//! (search, makers, in use, groups), and the editor beside it sets where it
//! applies and its models by job, or all of them at once. Semantics follow gentle-pi `lib/agent-profiles.ts`,
//! `lib/model-routing-authority.ts`, `lib/agent-profile-pin.ts`,
//! `lib/profiles-orchestrator.ts` and the `RoutingTablePanel` handler in
//! `extensions/gentle-ai.ts`.
//!
//! The pure model (routing entries, the store format, pins, agent
//! frontmatter) is `gentle_core::profiles`. Here, `env` resolves the homes
//! and discovers agents, `files` reads and writes the store, routing and Pi
//! settings, `pins` the repository pin files, and `apply` materializes routes
//! and runs Make default. `ProfilesView` keeps its state and queries here; its
//! draft edits (`draft`), store actions (`actions`), the list's own state
//! (`library`), the composer's quick switch (`switch`), the unsaved edits kept
//! when the screen goes (`parked`) and render (`view`) live in child modules.
//!
//! When the tab's Gentle Shell serves its config over Desktop RPC
//! (`get_config`/`set_config`), the `profiles`, `profile_fallbacks` and
//! `pins` stores are read and written through it by name ([`Backend::Rpc`]),
//! and `models`, `subagents` and `managed_assets` are shown read-only;
//! publishing to the repository is its `repo` pin layer. The files are
//! written directly only when the Shell confirms it lacks those methods.
//! When the Shell also advertises `apply_profile`, Make default and Use in
//! this session are its own `/gentle:profiles` actions: the screen saves the
//! draft, sends the request, and shows the Shell's confirmation and notes.
//! An older Shell keeps the screen's own Make default (routing
//! materialization and Pi's settings on the files) and its `set_model`
//! switch. `list_agent_definitions` gives the agent list and Pi's default
//! orchestrator, and `clear_profile_binding` clears the session binding,
//! each only where advertised.
//!
//! A tab of another machine edits that machine's profiles only: its Gentle
//! Shell over the relayed Desktop channel, never this computer's files,
//! homes or Claude accounts. When that Shell can't serve them (no Desktop
//! extension, too old, or its session is gone) the screen says so, naming
//! the machine, instead of showing this computer's, and decides again once
//! the tab's session changes (it reconnects, its Shell is probed again) or
//! on Retry.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gentle_core::profiles::{
    ClaudeAccounts, Job, ORCHESTRATOR, OrchestratorMode, PinStatus, ProfilesFile, RouteEntry,
    Routing, agent_jobs, assignment_names, evaluate_pin,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use pi_rpc::desktop_rpc::{ConfigStore, ConfigWrite, DesktopMethod, SetConfigResult};

use crate::features::session::{ReadOutcome, ReadRequest, ReadSupport, ReadTicket, SessionView};
use crate::shared::language;

mod actions;
mod apply;
mod draft;
mod env;
mod files;
mod library;
mod parked;
mod pins;
mod row;
mod switch;
#[cfg(test)]
mod tests;
mod view;
#[cfg(test)]
mod view_tests;

pub(crate) use env::{
    ConfigChange, ConfigFailure, ConfigOutcome, ConfigSupport, ConfigTicket, ProfileApply,
};
pub use gentle_core::profiles::ModelChoice;

use apply::DefaultPlan;
use env::{ConfigPort, Env, Landed, Remote, SCREEN_STORES, discover_agents};
pub(crate) use files::read_claude_accounts;
use files::{
    Loaded, RpcLoad, load_screen, orchestrator_route, profiles_write, read_orchestrator_settings,
    reported_names, rpc_load,
};
use library::Library;
use parked::ParkedDraft;
pub(crate) use switch::{CloseSwitch, ProfileSwitch};

/// How long the screen waits for the tab's Shell to report whether it serves
/// the config stores before saying so instead of spinning.
const SUPPORT_DEADLINE: Duration = Duration::from_secs(15);

/// Another machine's Shell confirms it doesn't serve its profiles.
const UNSERVED: &str = "profiles.error.remote_unserved";

/// Why another machine's profiles can't be read, from its tab's session:
/// its connection is down, its Desktop channel failed, its Shell hasn't
/// said yet, or its Shell doesn't serve them.
fn unserved_key(support: ConfigSupport, up: bool) -> &'static str {
    match support {
        _ if !up => "profiles.error.remote_down",
        ConfigSupport::Unavailable => "profiles.error.remote_channel_failed",
        ConfigSupport::NotReady => "profiles.error.remote_not_reported",
        ConfigSupport::Legacy | ConfigSupport::Rpc => UNSERVED,
    }
}

/// The text for `key` with `{machine}` in it filled with `machine`.
fn machine_text(cx: &App, key: &'static str, machine: &str) -> String {
    language::text(cx, key).replace("{machine}", machine)
}

/// What the screen does once one of its config writes lands.
type Then = Box<dyn FnOnce(&mut ProfilesView, &SetConfigResult, &mut Context<ProfilesView>)>;

/// Where the screen's stores are read and written.
enum Backend {
    /// The tab's Shell has not said yet whether it serves them.
    Undecided,
    /// Directly in the files (`env`, `files`, `pins`).
    Legacy,
    /// Through the tab's Desktop RPC session.
    Rpc(Box<Remote<Then>>),
    /// Another machine's Shell isn't serving its config: nothing is read or
    /// written, and the screen says why. `support` and `up` are the tab's
    /// session as that reason was decided from: once either changes (it
    /// reconnects, its Shell is probed again) or on Retry, the screen
    /// decides again.
    Unserved { support: ConfigSupport, up: bool },
}

/// The tab's session as the screen's [`ConfigPort`].
struct SessionPort<'a> {
    session: &'a Entity<SessionView>,
    cx: &'a mut App,
}

impl ConfigPort for SessionPort<'_> {
    fn get(&mut self, store: ConfigStore) -> Result<ConfigTicket, ConfigFailure> {
        self.session
            .update(self.cx, |session, cx| session.config_get(store, cx))
    }

    fn set(
        &mut self,
        write: ConfigWrite,
        expected_revision: String,
    ) -> Result<ConfigTicket, ConfigFailure> {
        self.session.update(self.cx, |session, cx| {
            session.config_set(write, expected_revision, cx)
        })
    }

    fn apply(&mut self, request: ProfileApply) -> Result<ConfigTicket, ConfigFailure> {
        self.session.update(self.cx, |session, cx| {
            session.config_apply_profile(request, cx)
        })
    }
}

pub enum ProfilesEvent {
    Close,
    /// Apply the profile to the running session: send RPC `set_model` with
    /// `model` (provider, id) and then `set_thinking_level` with `thinking`.
    /// `None` means the profile leaves the orchestrator untouched. The draft
    /// was saved to `profiles.json` first when it had edits. Only for a Shell
    /// without `apply_profile`, which otherwise switches the session itself.
    UseInSession {
        profile: String,
        model: Option<(String, String)>,
        thinking: Option<String>,
    },
    /// Make default finished outside a pinned repository: the TUI also moves
    /// the running session to the new default orchestrator. Send RPC
    /// `set_model` (provider, id) and, when `thinking` is set,
    /// `set_thinking_level`. Files were already written (`Changed` follows).
    /// Only for a Shell without `apply_profile`.
    SwitchOrchestrator {
        model: (String, String),
        thinking: Option<String>,
    },
    /// Send this slash command as a prompt (`/gentle:profiles clear`,
    /// `/gentle:profiles publish <name>`).
    RunCommand(String),
    /// `profiles.json`, routing, pins or Pi settings were written.
    Changed,
    /// Open the Sign in screen for the tab's machine (this computer's for
    /// a local tab): an apply kept the session's model for want of a
    /// sign-in there.
    SignIn,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    Info,
    Good,
    /// Done, but not all of it: the profile applied while the session's
    /// model stayed.
    Warn,
    Bad,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NameMode {
    New,
    Duplicate,
    Rename,
}

#[derive(Clone, PartialEq, Eq)]
enum Leave {
    Switch(String),
    New,
    Duplicate,
    Close,
}

enum Confirm {
    Unsaved(Leave),
    Delete(String),
    MakeDefault(DefaultPlan),
    /// An import names a profile that exists: replace its routing?
    ReplaceImport(gentle_core::profiles::ProfileExport),
    /// Gentle Shell's own dialog for an `apply_profile`, shown exactly:
    /// Apply resends `retry` (the same request with the token), Cancel sends
    /// nothing.
    ApplyProfile {
        title: String,
        message: String,
        retry: ProfileApply,
    },
}

/// The row of every agent, the orchestrator included.
const ALL_ROW: &str = "__all";

/// The row of one job, for all the agents that do it. The other rows are one
/// agent's, keyed by its name.
fn job_row(job: Job) -> String {
    format!("__job:{job:?}")
}

/// The levels a model of `models` takes; an unknown one takes every level
/// (`None`).
fn supported_levels(models: &[ModelChoice], model: Option<&str>) -> Option<Vec<&'static str>> {
    let model = model?;
    let choice = models.iter().find(|choice| choice.route_id() == model)?;
    Some(choice.thinking_levels.clone())
}

/// The models `session`'s agent offers, as the screen lists them.
pub(crate) fn session_models(session: &SessionView) -> Vec<ModelChoice> {
    session.model_choices()
}

pub struct ProfilesView {
    env: Option<Env>,
    cwd: PathBuf,
    /// The tab whose Gentle Shell owns the config, when there is one.
    session: Option<Entity<SessionView>>,
    /// The machine that tab's session runs on, when it is another one: its
    /// files are never this computer's.
    machine: Option<String>,
    backend: Backend,
    /// The agent names and Pi's default were read (they are not config
    /// stores: Gentle Shell's `list_agent_definitions` where it offers that,
    /// else the files).
    local_loaded: bool,
    /// The `list_agent_definitions` read in flight, and whether its answer
    /// is a full load (names too) or only Pi's default after an apply.
    definitions: Option<(ReadTicket, bool)>,
    /// The `clear_profile_binding` in flight.
    clearing: Option<ConfigTicket>,
    /// The `apply_profile` in flight in a session that keeps no profiles
    /// (Claude's and Antigravity's), off the RPC path.
    asked: Option<(ConfigTicket, ProfileApply)>,
    /// A seed for a missing `profiles` store is being written.
    seeding: bool,
    /// The `profiles` store was read while other reads were in flight; the
    /// last one to land re-selects ([`Self::adopt_rpc`]).
    profiles_moved: bool,
    /// Background file jobs still running.
    io_jobs: usize,
    models: Rc<Vec<ModelChoice>>,
    loading: bool,
    error: Option<String>,
    file: ProfilesFile,
    names: Vec<String>,
    pin: Option<PinStatus>,
    notices: Vec<String>,
    /// Pi's current `settings.json` default orchestrator.
    pi_default: Option<RouteEntry>,
    /// The profile the tab's session is bound to (see
    /// [`SessionView::session_profile`]).
    in_session: Option<String>,
    /// Gentle Shell's Claude account per profile (names only), when its
    /// `claude-profile-accounts.json` exists and reads.
    claude_accounts: Option<ClaudeAccounts>,
    /// The read of that file in flight.
    _accounts_read: Task<()>,
    selected: Option<String>,
    /// The list's search aside: its maker, folds, focus and scroll.
    library: Library,
    /// Unsaved edits of an earlier screen, until their profile shows again.
    parked: Option<ParkedDraft>,
    /// The screen's own focus: what holds the keyboard when none of its
    /// controls does, and what keeps Tab inside it.
    focus: FocusHandle,
    stored: Routing,
    draft: Routing,
    /// The shown profile's orchestrator mode as saved, and as edited.
    stored_mode: OrchestratorMode,
    draft_mode: OrchestratorMode,
    /// The shown profile's Controlled Engineering option as saved, and as
    /// edited.
    stored_controlled: bool,
    draft_controlled: bool,
    status: Option<(String, Tone)>,
    /// The status line offers Sign in: the session's model stayed for want
    /// of a sign-in on its machine. Cleared with every new status.
    sign_in: bool,
    busy: bool,
    name_mode: Option<NameMode>,
    name_input: Entity<InputState>,
    profile_search: Entity<InputState>,
    custom_target: Option<String>,
    custom_input: Entity<InputState>,
    confirm: Option<Confirm>,
    /// The route row whose model picker is open, and the picker's search,
    /// highlighted row and scroll.
    model_menu: Option<String>,
    model_search: Entity<InputState>,
    model_cursor: usize,
    model_scroll: ScrollHandle,
    /// The route row whose effort menu is open.
    effort_menu: Option<String>,
    _subscriptions: Vec<Subscription>,
    _deadline: Task<()>,
}

impl EventEmitter<ProfilesEvent> for ProfilesView {}

#[cfg(test)]
impl ProfilesView {
    /// Why the screen shows no profiles, when it says so.
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The models its picker lists.
    #[cfg(all(test, unix))]
    pub(crate) fn models_listed(&self) -> Vec<String> {
        self.models.iter().map(ModelChoice::route_id).collect()
    }

    /// Whether the stores are read through the tab's Gentle Shell.
    pub(crate) fn on_rpc(&self) -> bool {
        self.is_rpc()
    }

    /// Whether the screen took this computer's files: the direct-file path,
    /// or the homes resolved here.
    pub(crate) fn on_this_computers_files(&self) -> bool {
        matches!(self.backend, Backend::Legacy) || self.env.is_some()
    }

    /// The profiles listed, and the one shown.
    pub(crate) fn listed(&self) -> (Vec<String>, Option<&str>) {
        let names = self.file.names().map(str::to_string).collect();
        (names, self.selected.as_deref())
    }

    /// The status line, when there is one.
    pub(crate) fn status(&self) -> Option<&str> {
        self.status.as_ref().map(|(text, _)| text.as_str())
    }

    /// The status line's tone: `info`, `good`, `warn` or `bad`.
    pub(crate) fn status_tone(&self) -> Option<&'static str> {
        self.status.as_ref().map(|(_, tone)| match tone {
            Tone::Info => "info",
            Tone::Good => "good",
            Tone::Warn => "warn",
            Tone::Bad => "bad",
        })
    }

    /// Whether the status line offers Sign in.
    pub(crate) fn offers_sign_in(&self) -> bool {
        self.sign_in
    }

    /// Whether it asks to confirm Gentle Shell's own dialog.
    pub(crate) fn asks_to_confirm(&self) -> bool {
        matches!(self.confirm, Some(Confirm::ApplyProfile { .. }))
    }

    /// Set every agent's effort, unsaved.
    pub(crate) fn edit_effort(&mut self, level: &str, cx: &mut Context<Self>) {
        self.set_thinking(ALL_ROW, Some(level.into()), cx);
    }

    /// The efforts offered for `agent`, or for every agent at once.
    pub(crate) fn offered_efforts(&self, agent: Option<&str>) -> Vec<&'static str> {
        self.row_levels(agent.unwrap_or(ALL_ROW))
    }

    /// Set `agent`'s model, unsaved.
    pub(crate) fn edit_model(&mut self, agent: &str, model: &str, cx: &mut Context<Self>) {
        self.set_model(agent, Some(model.into()), cx);
    }

    /// Press Save.
    pub(crate) fn press_save(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
    }

    pub(crate) fn has_unsaved_edits(&self) -> bool {
        self.change_count() > 0
    }

    /// Press Use in this session.
    pub(crate) fn press_use_in_session(&mut self, cx: &mut Context<Self>) {
        self.use_in_session(cx);
    }

    /// Press Make default.
    pub(crate) fn press_make_default(&mut self, cx: &mut Context<Self>) {
        self.request_make_default(cx);
    }

    /// Press Retry, or the header's refresh: both re-read.
    pub(crate) fn press_refresh(&mut self, cx: &mut Context<Self>) {
        self.reload(cx);
    }

    /// The folder Export opens in.
    pub(crate) fn export_folder(&self) -> Option<PathBuf> {
        self.export_location()
    }
}

impl ProfilesView {
    /// The folder it is about.
    #[cfg(all(test, unix))]
    pub fn folder(&self) -> PathBuf {
        self.cwd.clone()
    }

    /// The tab it is opened on, when there is one.
    pub(crate) fn session(&self) -> Option<&Entity<SessionView>> {
        self.session.as_ref()
    }

    pub fn new(
        cwd: PathBuf,
        models: Vec<ModelChoice>,
        session: Option<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("profile-name"));
        let profile_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "profiles.list.search"))
        });
        let custom_input = cx.new(|cx| InputState::new(window, cx).placeholder("provider/model"));
        let model_search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "profiles.search_models"))
        });
        let weak = cx.entity().downgrade();
        let mut subscriptions = vec![
            cx.subscribe(&model_search, |this, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    this.model_cursor = 0;
                    this.model_scroll.scroll_to_item(0);
                    cx.notify();
                }
            }),
            cx.subscribe(&profile_search, |_, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            }),
            // ↑/↓/Enter/Esc in the open picker beat its focused search field
            // and the workspace's Esc, which would close the whole screen.
            cx.intercept_keystrokes(move |event, window, cx| {
                let consumed = weak
                    .update(cx, |this, cx| {
                        this.model_menu_key(&event.keystroke, window, cx)
                            || this.search_key(&event.keystroke, window, cx)
                    })
                    .unwrap_or(false);
                if consumed {
                    cx.stop_propagation();
                }
            }),
            cx.subscribe_in(
                &name_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_name(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &custom_input,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_custom(window, cx);
                    }
                },
            ),
        ];
        subscriptions.push(cx.on_release(|this, cx| this.park(cx)));
        if let Some(session) = &session {
            subscriptions.push(cx.observe(session, |this, _, cx| this.session_changed(cx)));
        }
        let in_session = session
            .as_ref()
            .and_then(|s| s.read(cx).session_profile().map(str::to_string));
        let machine = session
            .as_ref()
            .and_then(|s| s.read(cx).remote_machine().map(str::to_string));
        let machine_key = machine.clone();
        let mut this = Self {
            env: None,
            cwd,
            session,
            machine,
            backend: Backend::Undecided,
            local_loaded: false,
            definitions: None,
            clearing: None,
            asked: None,
            seeding: false,
            profiles_moved: false,
            io_jobs: 0,
            models: Rc::new(models),
            loading: true,
            error: None,
            file: ProfilesFile::default(),
            names: Vec::new(),
            pin: None,
            notices: Vec::new(),
            pi_default: None,
            in_session,
            claude_accounts: None,
            _accounts_read: Task::ready(()),
            selected: None,
            library: Library::opening(),
            parked: parked::take(machine_key.as_deref(), cx),
            focus: cx.focus_handle(),
            stored: Routing::default(),
            draft: Routing::default(),
            stored_mode: OrchestratorMode::default(),
            draft_mode: OrchestratorMode::default(),
            stored_controlled: false,
            draft_controlled: false,
            status: None,
            sign_in: false,
            busy: false,
            name_mode: None,
            name_input,
            profile_search,
            custom_target: None,
            custom_input,
            confirm: None,
            model_menu: None,
            model_search,
            model_cursor: 0,
            model_scroll: ScrollHandle::new(),
            effort_menu: None,
            _subscriptions: subscriptions,
            _deadline: Task::ready(()),
        };
        this.reload(cx);
        this
    }

    /// Run blocking file work off the UI thread, then apply its result. The
    /// task is detached so a write already under way finishes even if the
    /// screen closes (the result is then dropped).
    fn run_io<R: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> R + Send + 'static,
        done: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        self.io_jobs += 1;
        self.sync_busy();
        let job = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                this.io_jobs -= 1;
                this.sync_busy();
                done(this, result, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Busy while a file job runs or a config request is open.
    fn sync_busy(&mut self) {
        let remote = match &self.backend {
            Backend::Rpc(remote) => remote.writing() || remote.loading() || remote.applying(),
            _ => self.asked.is_some(),
        };
        self.busy = self.io_jobs > 0 || remote;
    }

    /// Re-read the stores, agents and pins; unsaved edits to the shown
    /// profile survive when that profile still exists. Which path reads them
    /// is decided here, once, from what the tab's Shell reports.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.machine.is_none() {
            self.read_claude_accounts(cx);
        }
        match self.backend {
            Backend::Legacy => return self.reload_files(cx),
            Backend::Rpc(_) => return self.reload_rpc(cx),
            // Retry: what failed may have been passing.
            Backend::Unserved { .. } => self.backend = Backend::Undecided,
            Backend::Undecided => {}
        }
        let support = match &self.session {
            Some(session) => session.read(cx).config_support(),
            None => ConfigSupport::Legacy,
        };
        if let Some(machine) = self.machine.clone()
            && matches!(support, ConfigSupport::Legacy | ConfigSupport::Unavailable)
        {
            return self.remote_unserved(&machine, None, cx);
        }
        match support {
            ConfigSupport::Legacy => {
                self.backend = Backend::Legacy;
                self.reload_files(cx);
            }
            ConfigSupport::Rpc => {
                self.backend = Backend::Rpc(Box::new(Remote::new()));
                self.reload_rpc(cx);
            }
            ConfigSupport::NotReady => {
                self.loading = true;
                self.error = None;
                let machine = self.machine.clone();
                self._deadline = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SUPPORT_DEADLINE).await;
                    let _ = this.update(cx, |this, cx| {
                        if matches!(this.backend, Backend::Undecided) {
                            this.loading = false;
                            this.error = Some(match &machine {
                                Some(machine) => {
                                    machine_text(cx, "profiles.error.remote_not_reported", machine)
                                }
                                None => language::text(cx, "profiles.error.not_reported"),
                            });
                            cx.notify();
                        }
                    });
                });
            }
            ConfigSupport::Unavailable => {
                self.loading = false;
                self.error = Some(language::text(cx, "profiles.error.channel_failed"));
            }
        }
        cx.notify();
    }

    /// Another machine's Shell can't serve its config now (no extension,
    /// no config methods, a failed channel, its connection down, or no
    /// session to ask): say why, naming it, with what its Shell answered
    /// (`failure`) when that is the reason. Nothing of this computer's is
    /// read in its place; the screen decides again when the tab's session
    /// changes, or on Retry.
    fn remote_unserved(
        &mut self,
        machine: &str,
        failure: Option<&ConfigFailure>,
        cx: &mut Context<Self>,
    ) {
        let (support, up) = self.session_state(cx);
        let key = unserved_key(support, up);
        let reason = machine_text(cx, key, machine);
        self.backend = Backend::Unserved { support, up };
        self.loading = false;
        self.error = Some(match failure {
            Some(failure) if key == UNSERVED => format!("{} {reason}", failure.message()),
            _ => reason,
        });
        self.sync_busy();
        cx.notify();
    }

    /// Why another machine's profiles can't be read or changed now, naming
    /// it.
    fn remote_reason(&self, machine: &str, cx: &App) -> String {
        let (support, up) = self.session_state(cx);
        machine_text(cx, unserved_key(support, up), machine)
    }

    /// The tab's session as a reason is decided from: where its config is
    /// served, and whether its backend is up.
    fn session_state(&self, cx: &App) -> (ConfigSupport, bool) {
        match &self.session {
            Some(session) => {
                let session = session.read(cx);
                (session.config_support(), session.backend_up())
            }
            None => (ConfigSupport::Legacy, false),
        }
    }

    /// Re-read which Claude account each profile uses. The file is Gentle
    /// Shell's and never written here; a missing or unusable one shows
    /// nothing.
    fn read_claude_accounts(&mut self, cx: &mut Context<Self>) {
        let agent = self.env.as_ref().map(|env| env.agent_home.clone());
        let job = cx.background_executor().spawn(async move {
            let agent = agent.unwrap_or_else(|| pi_rpc::resolve_homes().agent);
            read_claude_accounts(&agent).and_then(Result::ok)
        });
        self._accounts_read = cx.spawn(async move |this, cx| {
            let accounts = job.await;
            let _ = this.update(cx, |this, cx| {
                this.claude_accounts = accounts;
                cx.notify();
            });
        });
    }

    /// The tab's session changed: follow its profile binding, decide the
    /// path once its Shell has said, and on the RPC path take the answers and
    /// store changes meant for the screen.
    fn session_changed(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let in_session = session.read(cx).session_profile().map(str::to_string);
        if in_session != self.in_session {
            self.in_session = in_session;
            cx.notify();
        }
        match self.backend {
            Backend::Legacy => self.take_asked(&session, cx),
            Backend::Unserved { support, up } => {
                if self.session_state(cx) != (support, up) {
                    self.backend = Backend::Undecided;
                    self.reload(cx);
                }
            }
            Backend::Undecided => {
                if session.read(cx).config_support() != ConfigSupport::NotReady {
                    self.reload(cx);
                }
            }
            Backend::Rpc(_) => {
                let (outcomes, changes) = session.update(cx, |session, _| {
                    (
                        session.take_config_outcomes(),
                        session.take_config_changes(),
                    )
                });
                for (ticket, outcome) in outcomes {
                    if self.clearing == Some(ticket) {
                        self.clearing = None;
                        self.binding_cleared(outcome, cx);
                    } else {
                        self.land(ticket, outcome, cx);
                    }
                }
                self.take_definitions(&session, cx);
                if !changes.is_empty() {
                    // A `config_changed` (or a gap) reloads what moved.
                    let read = self.with_remote(cx, |remote, port| remote.changed(port, &changes));
                    if let Some(Err(failure)) = read {
                        self.say(failure.message(), Tone::Bad);
                    }
                }
                self.sync_busy();
                cx.notify();
            }
        }
    }

    /// Run `f` with the RPC stores and the tab's session as their port; `None`
    /// off the RPC path.
    fn with_remote<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Remote<Then>, &mut dyn ConfigPort) -> R,
    ) -> Option<R> {
        let session = self.session.clone()?;
        let Backend::Rpc(remote) = &mut self.backend else {
            return None;
        };
        let mut port = SessionPort {
            session: &session,
            cx,
        };
        Some(f(remote, &mut port))
    }

    fn remote(&self) -> Option<&Remote<Then>> {
        match &self.backend {
            Backend::Rpc(remote) => Some(remote),
            _ => None,
        }
    }

    fn is_rpc(&self) -> bool {
        matches!(self.backend, Backend::Rpc(_))
    }

    /// Whether Make default and Use in this session are Gentle Shell's own
    /// actions (`apply_profile`). Only on the RPC path: a Shell that does not
    /// serve its config cannot apply it either.
    fn shell_applies(&self, cx: &App) -> bool {
        self.is_rpc()
            && self
                .session
                .as_ref()
                .is_some_and(|session| session.read(cx).profile_apply_supported())
    }

    /// Whether the tab's session takes a profile itself, whatever runs it. On
    /// another machine only one read there.
    fn session_applies(&self, cx: &App) -> bool {
        let session = self.session.as_ref();
        let session = session.filter(|_| self.is_rpc() || self.machine.is_none());
        session.is_some_and(|session| session.read(cx).profile_apply_supported())
    }

    /// Read every store over RPC, and the agent names and Pi's default
    /// (neither is a config store).
    fn reload_rpc(&mut self, cx: &mut Context<Self>) {
        self.reread(&SCREEN_STORES, cx);
        self.read_agents(true, cx);
    }

    /// The agent names (when `full`) and Pi's default orchestrator: Gentle
    /// Shell's `list_agent_definitions` where it advertises it, else the
    /// agent files and Pi's `settings.json`, as before. Another machine's
    /// tab never reads this computer's: without that read it lists no
    /// agents beyond the orchestrator, and no Pi default.
    fn read_agents(&mut self, full: bool, cx: &mut Context<Self>) {
        if let Some(session) = self.session.clone()
            && session
                .read(cx)
                .read_support(DesktopMethod::ListAgentDefinitions)
                == ReadSupport::Rpc
            && let Ok(ticket) = session.update(cx, |session, cx| {
                session.read(ReadRequest::AgentDefinitions, cx)
            })
        {
            self.definitions = Some((ticket, full));
            return;
        }
        self.read_agent_files(full, cx);
    }

    fn read_agent_files(&mut self, full: bool, cx: &mut Context<Self>) {
        if self.machine.is_some() {
            return self.agents_read(None, full.then(Vec::new), None, cx);
        }
        let env = self.env.clone();
        let cwd = self.cwd.clone();
        self.run_io(
            cx,
            move || {
                let env = env.unwrap_or_else(|| Env::resolve(cwd));
                let names = full.then(|| assignment_names(&discover_agents(&env)));
                let pi_default = read_orchestrator_settings(&env.settings_path());
                (env, names, pi_default)
            },
            |this, (env, names, pi_default), cx| this.agents_read(Some(env), names, pi_default, cx),
        );
    }

    /// Gentle Shell answered `list_agent_definitions`: its agents (joined
    /// with the roots an older Shell's read does not cover, see
    /// [`reported_names`]) and its default orchestrator. A failed read takes
    /// the files instead, as an older Shell would.
    fn take_definitions(&mut self, session: &Entity<SessionView>, cx: &mut Context<Self>) {
        let Some((ticket, full)) = self.definitions else {
            return;
        };
        let Some(outcome) = session.update(cx, |session, _| session.take_read(ticket)) else {
            return;
        };
        self.definitions = None;
        let ReadOutcome::AgentDefinitions(definitions) = outcome else {
            return self.read_agent_files(full, cx);
        };
        let pi_default = orchestrator_route(&definitions.default_orchestrator);
        if !full {
            self.pi_default = pi_default;
            return;
        }
        if self.machine.is_some() {
            // Its own agents only: the roots an older Shell does not read
            // are that machine's too, not this computer's.
            let names = reported_names(&definitions, None);
            return self.agents_read(None, Some(names), pi_default, cx);
        }
        let env = self.env.clone();
        let cwd = self.cwd.clone();
        self.run_io(
            cx,
            move || {
                let env = env.unwrap_or_else(|| Env::resolve(cwd));
                let names = reported_names(&definitions, Some(&env));
                (env, Some(names), pi_default)
            },
            |this, (env, names, pi_default), cx| this.agents_read(Some(env), names, pi_default, cx),
        );
    }

    fn agents_read(
        &mut self,
        env: Option<Env>,
        names: Option<Vec<String>>,
        pi_default: Option<RouteEntry>,
        cx: &mut Context<Self>,
    ) {
        if env.is_some() {
            self.env = env;
        }
        self.pi_default = pi_default;
        if let Some(names) = names {
            self.names = names;
            self.local_loaded = true;
            self.adopt_rpc(true, cx);
        }
    }

    /// Ask for `stores` again over RPC.
    fn reread(&mut self, stores: &[ConfigStore], cx: &mut Context<Self>) {
        let read = self.with_remote(cx, |remote, port| remote.read(port, stores));
        match read {
            Some(Err(failure)) if failure.is_legacy() => self.fall_back_to_files(&failure, cx),
            Some(Err(failure)) => {
                if self.loading {
                    self.loading = false;
                    self.error = Some(format!(
                        "{} {}",
                        language::text(cx, "profiles.error.cannot_open_prefix"),
                        failure.message()
                    ));
                } else {
                    self.say(failure.message(), Tone::Bad);
                }
            }
            _ => {}
        }
        self.sync_busy();
        cx.notify();
    }

    /// Send one store write over RPC; `then` runs once it lands. Nothing is
    /// written to a file here, whatever the answer. Whether it went out.
    fn rpc_write(
        &mut self,
        write: ConfigWrite,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut ProfilesView, &SetConfigResult, &mut Context<ProfilesView>) + 'static,
    ) -> bool {
        let then: Then = Box::new(then);
        let sent = self.with_remote(cx, |remote, port| remote.write(port, write, then));
        match &sent {
            Some(Err(failure)) if failure.is_legacy() => self.fall_back_to_files(failure, cx),
            Some(Err(failure)) => self.say(
                format!(
                    "{} {}",
                    language::text(cx, "profiles.error.not_saved_prefix"),
                    failure.message()
                ),
                Tone::Bad,
            ),
            _ => {}
        }
        self.sync_busy();
        cx.notify();
        matches!(sent, Some(Ok(_)))
    }

    /// One config ticket was answered.
    fn land(&mut self, ticket: ConfigTicket, outcome: ConfigOutcome, cx: &mut Context<Self>) {
        let Some(landed) = self.with_remote(cx, |remote, port| remote.land(port, ticket, outcome))
        else {
            return;
        };
        self.landed(landed, cx);
    }

    /// The answer to [`Self::asked`], once it came.
    fn take_asked(&mut self, session: &Entity<SessionView>, cx: &mut Context<Self>) {
        let Some((asked, _)) = &self.asked else {
            return;
        };
        let outcomes = session.update(cx, |session, _| session.take_config_outcomes());
        let mut outcomes = outcomes.into_iter();
        let Some((_, outcome)) = outcomes.find(|(ticket, _)| ticket == asked) else {
            return;
        };
        let Some((_, request)) = self.asked.take() else {
            return;
        };
        match outcome {
            ConfigOutcome::Applied(result) => self.landed(Landed::Applied(request, result), cx),
            ConfigOutcome::Failed(why) => self.landed(Landed::ApplyFailed(request, why), cx),
            _ => self.sync_busy(),
        }
        cx.notify();
    }

    fn landed(&mut self, landed: Landed<Then>, cx: &mut Context<Self>) {
        match landed {
            Landed::Ignored => {}
            Landed::Read(store) | Landed::Refreshed(store) => {
                self.adopt_rpc(store == ConfigStore::Profiles, cx);
            }
            Landed::ReadFailed(store, failure) => {
                // While loading, the load says it; afterwards the last good
                // state stays shown and the failure is said once.
                if !self.loading {
                    self.say(
                        format!(
                            "{}{store}{} {}",
                            language::text(cx, "profiles.error.reread_prefix"),
                            language::text(cx, "profiles.error.reread_mid"),
                            failure.message()
                        ),
                        Tone::Bad,
                    );
                }
                self.adopt_rpc(store == ConfigStore::Profiles, cx);
            }
            Landed::Written(then, result) => {
                then(self, &result, cx);
                cx.emit(ProfilesEvent::Changed);
                self.adopt_rpc(false, cx);
            }
            Landed::Conflict(_, store) => {
                self.seeding = false;
                self.say(
                    format!(
                        "{}{store}{}",
                        language::text(cx, "profiles.error.conflict_prefix"),
                        language::text(cx, "profiles.error.conflict_suffix")
                    ),
                    Tone::Bad,
                );
            }
            Landed::Busy(_, store) => {
                if std::mem::take(&mut self.seeding) {
                    self.loading = false;
                    self.error = Some(language::text(cx, "profiles.error.busy_create"));
                } else {
                    self.say(
                        format!(
                            "{}{store}{}",
                            language::text(cx, "profiles.error.busy_save_prefix"),
                            language::text(cx, "profiles.error.busy_save_suffix")
                        ),
                        Tone::Bad,
                    );
                }
            }
            Landed::Rejected(_, failure) => {
                if std::mem::take(&mut self.seeding) {
                    self.loading = false;
                    self.error = Some(format!(
                        "{} {}",
                        language::text(cx, "profiles.error.could_not_create_prefix"),
                        failure.message()
                    ));
                } else {
                    self.say(
                        format!(
                            "{} {}",
                            language::text(cx, "profiles.error.not_saved_prefix"),
                            failure.message()
                        ),
                        Tone::Bad,
                    );
                }
            }
            Landed::Legacy(failure) => self.fall_back_to_files(&failure, cx),
            Landed::Applied(request, result) => self.apply_answered(request, result, cx),
            // A timeout or a restart abandons the wait, not Shell's apply: it may
            // still finish, so the outcome is unknown rather than "not applied".
            Landed::ApplyFailed(request, failure) => {
                let verdict = if matches!(failure, ConfigFailure::Timeout | ConfigFailure::Dropped)
                {
                    language::text(cx, "profiles.error.not_confirmed")
                } else {
                    language::text(cx, "profiles.error.not_applied")
                };
                self.say(
                    format!("\"{}\" {verdict}: {}", request.profile, failure.message()),
                    Tone::Bad,
                );
            }
        }
        self.sync_busy();
    }

    /// The Shell confirmed it lacks the config methods: forget the open
    /// tickets and edit the files directly from here on.
    fn fall_back_to_files(&mut self, failure: &ConfigFailure, cx: &mut Context<Self>) {
        if let Backend::Rpc(remote) = &mut self.backend {
            remote.forget();
        }
        self.seeding = false;
        // Another machine's files are not here to fall back to.
        if let Some(machine) = self.machine.clone() {
            return self.remote_unserved(&machine, Some(failure), cx);
        }
        self.backend = Backend::Legacy;
        self.say(
            format!(
                "{} {}",
                failure.message(),
                language::text(cx, "profiles.error.fallback_suffix")
            ),
            Tone::Info,
        );
        self.reload_files(cx);
    }

    /// Show the stores last read over RPC once every read has landed.
    /// `full` re-selects like a reload (the `profiles` store moved); otherwise
    /// only the pin and the notes follow. A `profiles` read that lands while
    /// other stores are still in flight is remembered, so the batch that ends
    /// last still re-selects (Make default re-reads five stores at once).
    fn adopt_rpc(&mut self, full: bool, cx: &mut Context<Self>) {
        self.profiles_moved |= full;
        let Some(loading) = self.remote().map(|remote| remote.loading()) else {
            return;
        };
        if loading || !self.local_loaded {
            return;
        }
        let full = std::mem::take(&mut self.profiles_moved);
        let Some(remote) = self.remote() else { return };
        match rpc_load(remote) {
            Err(error) => {
                if full || self.loading {
                    self.loading = false;
                    self.error = Some(error);
                }
            }
            Ok(RpcLoad::Seed(file)) => {
                if self.seeding {
                    return;
                }
                match profiles_write(&file) {
                    Err(error) => {
                        self.loading = false;
                        self.error = Some(format!(
                            "{} {error}",
                            language::text(cx, "profiles.error.could_not_create_prefix")
                        ));
                    }
                    Ok(write) => {
                        self.seeding = true;
                        let seeded = language::text(cx, "profiles.notice.seeded");
                        let sent = self.rpc_write(write, cx, move |this, _, _| {
                            this.seeding = false;
                            this.say(seeded, Tone::Info);
                        });
                        if !sent && self.is_rpc() {
                            self.seeding = false;
                            self.loading = false;
                            self.error = Some(format!(
                                "{} {}",
                                language::text(cx, "profiles.error.could_not_create_prefix"),
                                language::text(cx, "profiles.error.seed_not_taken")
                            ));
                        }
                    }
                }
            }
            Ok(RpcLoad::Ready { file, pin, notices }) => {
                if full || self.loading {
                    let loaded = Loaded {
                        file,
                        names: self.names.clone(),
                        pin,
                        notices,
                        pi_default: self.pi_default.clone(),
                        status: None,
                    };
                    self.apply_loaded(loaded, cx);
                } else {
                    self.pin = pin;
                    self.notices = notices;
                }
            }
        }
        cx.notify();
    }

    /// Re-read the store, agents and pins from the files.
    fn reload_files(&mut self, cx: &mut Context<Self>) {
        let env = self.env.clone();
        let cwd = self.cwd.clone();
        self.run_io(
            cx,
            move || {
                let env = env.unwrap_or_else(|| Env::resolve(cwd));
                let loaded = load_screen(&env);
                (env, loaded)
            },
            |this, (env, loaded), cx| {
                this.env = Some(env);
                match loaded {
                    Err(error) => {
                        this.loading = false;
                        this.error = Some(error);
                    }
                    Ok(loaded) => this.apply_loaded(loaded, cx),
                }
            },
        );
    }

    /// Show what a load read, from either path. The shown profile stays
    /// selected when it still exists, and its unsaved edits survive against
    /// the fresh store.
    fn apply_loaded(&mut self, loaded: Loaded, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = None;
        let dirty = self.change_count() > 0;
        let shown = self.selected.clone();
        let waiting = self.parked.is_some();
        self.file = loaded.file;
        self.names = loaded.names;
        self.pin = loaded.pin;
        self.notices = loaded.notices;
        self.pi_default = loaded.pi_default;
        if let Some(status) = loaded.status {
            self.say(status, Tone::Info);
            cx.emit(ProfilesEvent::Changed);
        }
        self.reselect(dirty);
        if waiting && self.parked.is_none() {
            self.say(
                language::text(cx, "profiles.say.restored")
                    .replace("{profile}", self.selected.as_deref().unwrap_or_default()),
                Tone::Info,
            );
        }
        if self.selected != shown || !self.library.revealed {
            self.reveal_selected();
        }
    }

    /// Show `profile`, for whoever opens the library on one: at once when it
    /// is listed, else as soon as the list is read.
    pub(crate) fn show_profile(&mut self, profile: String, cx: &mut Context<Self>) {
        self.library.editing = true;
        if self.file.has(&profile) {
            self.set_aside();
            self.select(Some(profile), false);
            self.reveal_selected();
        } else {
            self.selected = Some(profile);
        }
        cx.notify();
    }

    /// It shows as a screen from here on (the composer's quick switch uses
    /// it undrawn). A control that had the keyboard may go with it (a
    /// confirmation, a name being typed): the screen takes it, not what is
    /// behind.
    pub(crate) fn keep_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._subscriptions
            .push(cx.on_focus_lost(window, |this, window, cx| {
                this.focus.focus(window, cx);
            }));
    }

    /// The screen's focus, for the workspace to give it the keyboard.
    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// After `file` (and `pin`) changed: keep the shown profile while it
    /// still exists, and its unsaved edits (`dirty`) against the fresh store;
    /// otherwise show the one whose edits an earlier screen left unsaved,
    /// this session's, the pin winner, the active profile or the first one.
    fn reselect(&mut self, dirty: bool) {
        let keep = self.selected.clone().filter(|s| self.file.has(s));
        let target = keep
            .clone()
            .or_else(|| self.parked.as_ref().map(|parked| parked.profile.clone()))
            .filter(|name| self.file.has(name))
            .or_else(|| self.in_session.clone().filter(|s| self.file.has(s)))
            .or_else(|| self.pin_winner())
            .or_else(|| self.file.active.clone().filter(|a| self.file.has(a)))
            .or_else(|| self.file.names().next().map(str::to_string));
        let keep_draft = dirty && keep.is_some() && keep == target;
        self.select(target, keep_draft);
    }

    fn select(&mut self, name: Option<String>, keep_draft: bool) {
        self.stored = name
            .as_deref()
            .and_then(|n| self.file.get(n))
            .cloned()
            .unwrap_or_default();
        self.stored_mode = name
            .as_deref()
            .map(|n| self.file.orchestrator_mode(n))
            .unwrap_or_default();
        self.stored_controlled = name
            .as_deref()
            .is_some_and(|n| self.file.controlled_engineering(n));
        if !keep_draft {
            self.reset_draft();
        }
        self.selected = name;
        self.unpark();
        self.custom_target = None;
    }

    /// Forget the shown profile's unsaved edits.
    fn reset_draft(&mut self) {
        self.draft = self.stored.clone();
        self.draft_mode = self.stored_mode;
        self.draft_controlled = self.stored_controlled;
    }

    fn say(&mut self, message: impl Into<String>, tone: Tone) {
        self.status = Some((message.into(), tone));
        self.sign_in = false;
    }

    fn pin_winner(&self) -> Option<String> {
        evaluate_pin(self.pin.as_ref(), &self.file)
            .winner
            .map(|w| w.1)
    }

    fn catalog_model(&self, model: &str) -> Option<&ModelChoice> {
        self.models.iter().find(|m| m.route_id() == model)
    }

    fn fast_capable(&self, model: Option<&str>) -> bool {
        model
            .and_then(|m| self.catalog_model(m))
            .is_some_and(ModelChoice::supports_fast)
    }

    fn row_keys(&self) -> Vec<String> {
        let mut keys = vec![ORCHESTRATOR.to_string()];
        keys.extend(self.names.iter().cloned());
        keys
    }

    fn change_count(&self) -> usize {
        let routes: usize = self
            .row_keys()
            .iter()
            .map(|key| {
                let (d, s) = (self.draft.get(key), self.stored.get(key));
                let field = |f: fn(&RouteEntry) -> &Option<String>| {
                    d.and_then(|e| f(e).as_ref()) != s.and_then(|e| f(e).as_ref())
                };
                usize::from(field(|e| &e.model))
                    + usize::from(field(|e| &e.thinking))
                    + usize::from(field(|e| &e.tier))
            })
            .sum();
        routes
            + usize::from(self.draft_mode != self.stored_mode)
            + usize::from(self.draft_controlled != self.stored_controlled)
    }

    /// Each job with the agents known here that do it.
    fn jobs(&self) -> Vec<(Job, Vec<String>)> {
        agent_jobs(&self.names)
    }

    /// The agents row `key` sets: every one, a job's, or the one it names.
    fn target_keys(&self, key: &str) -> Vec<String> {
        if key == ALL_ROW {
            return self.row_keys();
        }
        self.jobs()
            .into_iter()
            .find(|(job, _)| job_row(*job) == key)
            .map_or_else(|| vec![key.to_string()], |(_, agents)| agents)
    }

    fn row_label(key: &str, cx: &App) -> String {
        match key {
            ORCHESTRATOR => language::text(cx, "profiles.job.orchestrator"),
            ALL_ROW => language::text(cx, "profiles.row.all"),
            other => Job::ALL
                .into_iter()
                .find(|job| job_row(*job) == other)
                .map_or_else(
                    || other.to_string(),
                    |job| language::text(cx, library::job_texts(job).0),
                ),
        }
    }
}
