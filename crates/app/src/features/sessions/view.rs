//! Browser state and actions: construction, choosing who lists the sessions,
//! background reload, scope switch, search filtering and opening a session.

use std::path::{Path, PathBuf};

use gentle_core::backend::Backend;
use gentle_core::sessions::{SessionSummary, listed_matches, project_name, sort_newest_first};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use pi_rpc::desktop_rpc::{
    DesktopErrorCode, DesktopMethod, ListSessionsQuery, MAX_SESSIONS_LIMIT, SessionEntry,
    SessionsScope,
};

use super::discovery::{find_session, list_others, list_sessions, others_dir};
use super::{OpenTab, Pending, RowKey, Scope, SessionsEvent, SessionsView, Source};
use crate::features::session::{
    READ_DECIDE_WAIT, ReadFailure, ReadOutcome, ReadRequest, ReadSupport, SessionView,
};
use crate::shared::language;

/// Whether `a` and `b` name the same file, also when spelled differently.
/// Blocking when they differ (it resolves both): call off the UI thread.
pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((dunce::canonicalize(a), dunce::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// The paths in `sessions` that are the file `current`, also when spelled
/// differently (a symlinked folder, a `..`). Blocking (it resolves every
/// path): call off the UI thread.
pub(super) fn current_rows(current: Option<&Path>, sessions: &[SessionSummary]) -> Vec<PathBuf> {
    let Some(current) = current else {
        return Vec::new();
    };
    sessions
        .iter()
        .filter(|s| same_file(current, &s.path))
        .map(|s| s.path.clone())
        .collect()
}

/// One listed session, from either source.
#[derive(Clone, Copy)]
pub(super) enum Row<'a> {
    File(&'a SessionSummary),
    Shell(&'a SessionEntry),
}

impl Row<'_> {
    /// When it was last used, in Unix milliseconds.
    fn modified(self) -> i64 {
        match self {
            Row::File(session) => session.modified_ms,
            Row::Shell(entry) => entry.modified as i64,
        }
    }

    /// The session to open, owned (a click handler outlives the list).
    pub(super) fn target(self) -> Target {
        match self {
            Row::File(session) => Target::File(Box::new(session.clone())),
            Row::Shell(entry) => Target::Shell(Box::new(entry.clone())),
        }
    }
}

/// A session to open, rename or delete, from either source.
#[derive(Clone)]
pub(super) enum Target {
    File(Box<SessionSummary>),
    Shell(Box<SessionEntry>),
}

impl Target {
    pub(super) fn key(&self) -> RowKey {
        match self {
            Target::File(session) => RowKey::File(session.path.clone()),
            Target::Shell(entry) => RowKey::Shell(entry.id.clone()),
        }
    }
}

/// Who should list the sessions of `cwd`, given the agent tab (if any):
/// its Shell only when it browses the same folder (Gentle Shell's project
/// is the tab's) and offers both methods; the files when it cannot. A tab
/// following another machine's session (`remote`) browses its folder
/// there, which is not the tab's own: its Shell lists, or nobody does, and
/// never this computer's files.
pub(super) fn choose_source(
    tab_cwd: Option<&Path>,
    cwd: &Path,
    support: [ReadSupport; 2],
    remote: bool,
) -> Source {
    if remote && support.contains(&ReadSupport::Legacy) {
        Source::Unserved
    } else if !remote && (tab_cwd != Some(cwd) || support.contains(&ReadSupport::Legacy)) {
        Source::Files
    } else if support.contains(&ReadSupport::NotReady) {
        Source::Undecided
    } else {
        Source::Shell
    }
}

/// Where a switch to `entry` is resolved, or `None` when it belongs to
/// another project and opens in a new tab instead. In "This project" the
/// server's default (the project) applies; in "All" a session named after
/// another project is known to be elsewhere, and one with this project's
/// name is tried here first (another folder may share the name).
pub(super) fn switch_scope(
    scope: Scope,
    entry: &SessionEntry,
    cwd: &Path,
) -> Option<Option<SessionsScope>> {
    match scope {
        Scope::Project => Some(None),
        Scope::All if entry.project == project_name(cwd) => Some(Some(SessionsScope::Project)),
        Scope::All => None,
    }
}

/// Whether a refused switch means the session is another project's: not in
/// this project (`not_found` where only the project was searched), or a
/// Shell that turned out not to switch by id at all.
pub(super) fn opens_elsewhere(failure: &ReadFailure, scope: Option<SessionsScope>) -> bool {
    match failure {
        ReadFailure::Unsupported | ReadFailure::NotOffered => true,
        _ => {
            failure.code() == Some(DesktopErrorCode::NotFound)
                && scope == Some(SessionsScope::Project)
        }
    }
}

#[cfg(test)]
impl SessionsView {
    /// The ids of the sessions listed, from either source.
    pub(crate) fn listed_ids(&self) -> Vec<String> {
        match self.source {
            Source::Shell => self.entries.iter().map(|e| e.id.clone()).collect(),
            _ => self.sessions.iter().map(|s| s.id.clone()).collect(),
        }
    }

    /// Why the last list or open did not happen, when the screen says so.
    pub(crate) fn error_text(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Whether the screen took this computer's session files: as its
    /// source, or rows read from them.
    pub(crate) fn on_this_computers_files(&self) -> bool {
        self.source == Source::Files || !self.sessions.is_empty()
    }

    /// Click the listed row of session `id`, when there is one.
    pub(crate) fn press_open(&mut self, id: &str, cx: &mut Context<Self>) {
        let target = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .map(|e| Row::Shell(e).target())
            .or_else(|| {
                self.sessions
                    .iter()
                    .find(|s| s.id == id)
                    .map(|s| Row::File(s).target())
            });
        if let Some(target) = target {
            self.open_target(&target, cx);
        }
    }

    /// Pick "This project" or "All".
    pub(crate) fn press_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        self.set_scope(scope, cx);
    }
}

impl SessionsView {
    pub fn new(
        cwd: PathBuf,
        current_session_file: Option<PathBuf>,
        session: Option<Entity<SessionView>>,
        open_tabs: Vec<OpenTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::empty(cwd, current_session_file, session, window, cx);
        this.open_tabs = open_tabs;
        this.source = this.decide(cx);
        this.reload(cx);
        this
    }

    /// The conversations of the machine browsed that the window's tabs show,
    /// or are about to, by id.
    pub fn set_shown(&mut self, ids: Vec<String>) {
        self.shown = ids;
    }

    /// The screen with nothing listed or asked yet.
    pub(super) fn empty(
        cwd: PathBuf,
        current_session_file: Option<PathBuf>,
        session: Option<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = language::text(cx, "sessions.filter.placeholder");
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let mut subscriptions = vec![cx.subscribe_in(
            &filter,
            window,
            |this: &mut Self, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.open_first(cx);
                }
                cx.notify();
            },
        )];
        if let Some(session) = &session {
            subscriptions.push(cx.observe(session, |this, _, cx| this.session_changed(cx)));
        }
        let machine = session
            .as_ref()
            .and_then(|s| s.read(cx).remote_machine().map(str::to_string));
        Self {
            cwd,
            current: current_session_file,
            scope: Scope::Project,
            session,
            machine,
            source: Source::Files,
            sessions: Vec::new(),
            current_rows: Vec::new(),
            entries: Vec::new(),
            next_cursor: None,
            pending: None,
            error: None,
            loading: false,
            filter,
            open_tabs: Vec::new(),
            shown: Vec::new(),
            renaming: None,
            _load: Task::ready(()),
            _others: Task::ready(()),
            _manage: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    fn decide(&self, cx: &App) -> Source {
        let Some(session) = &self.session else {
            return Source::Files;
        };
        let session = session.read(cx);
        // Another agent's would only list its own, which the files have too,
        // with everyone's.
        let lists_all = session.agent().is_none();
        let own_cwd = lists_all.then(|| session.cwd().as_path());
        choose_source(
            own_cwd,
            &self.cwd,
            [DesktopMethod::ListSessions, DesktopMethod::SwitchSession]
                .map(|method| session.read_support(method)),
            session.is_remote(),
        )
    }

    pub(super) fn reload(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        if self.source == Source::Unserved {
            // The tab may be back, or its Shell updated, since it said no.
            self.source = self.decide(cx);
        }
        match self.source {
            Source::Files => self.reload_files(cx),
            Source::Unserved => self.use_files(None, cx),
            Source::Shell => {
                self.reload_others(cx);
                self.list_page(false, cx)
            }
            Source::Undecided => {
                self.loading = true;
                self._load = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(READ_DECIDE_WAIT).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.source == Source::Undecided {
                            this.use_files(None, cx);
                        }
                    });
                });
                cx.notify();
            }
        }
    }

    /// The agent tab changed: a probe that just answered decides who lists
    /// (also for another machine's tab whose Shell could not, once it is
    /// back), and Gentle Shell's answer to the read in flight is taken.
    fn session_changed(&mut self, cx: &mut Context<Self>) {
        match self.source {
            Source::Undecided | Source::Unserved => {
                let source = self.decide(cx);
                if source != self.source && source != Source::Undecided {
                    self.source = source;
                    self.reload(cx);
                }
            }
            Source::Shell => self.take_answer(cx),
            Source::Files => {}
        }
    }

    /// The text for `key`, naming the machine of another machine's tab.
    pub(super) fn machine_text(&self, key: &'static str, cx: &App) -> String {
        let machine = self.machine.as_deref().unwrap_or_default();
        language::text(cx, key).replace("{machine}", machine)
    }

    /// Why another machine's tab lists or opens nothing: its session is
    /// gone, its Shell hasn't said or can't list and switch by id, or the
    /// read (`failure`) didn't answer.
    fn remote_reason(&self, failure: Option<&ReadFailure>, cx: &App) -> String {
        let up = self
            .session
            .as_ref()
            .is_some_and(|session| session.read(cx).backend_up());
        match failure {
            _ if !up => self.machine_text("sessions.error.remote_down", cx),
            None if self.source == Source::Undecided => {
                self.machine_text("sessions.error.remote_not_reported", cx)
            }
            None | Some(ReadFailure::Unsupported | ReadFailure::NotOffered) => {
                self.machine_text("sessions.error.remote_unserved", cx)
            }
            Some(failure) => self
                .machine_text("sessions.error.remote_failed", cx)
                .replace("{reason}", &failure.message(&ReadFailure::words(cx))),
        }
    }

    /// From here on the app reads the files: the tab's Shell cannot list
    /// (`failure`, when a read said so). Another machine's tab reads none of
    /// this computer's: it lists nothing and says why.
    fn use_files(&mut self, failure: Option<&ReadFailure>, cx: &mut Context<Self>) {
        if self.machine.is_some() {
            self.error = Some(self.remote_reason(failure, cx));
            self.pending = None;
            self.entries.clear();
            self.next_cursor = None;
            self.loading = false;
            cx.notify();
            return;
        }
        self.source = Source::Files;
        self.pending = None;
        self.entries.clear();
        self.next_cursor = None;
        self.reload_files(cx);
    }

    fn reload_files(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let agent = pi_rpc::resolve_homes().agent;
        let cwd = self.cwd.clone();
        let scope = self.scope;
        let current = self.current.clone();
        // Replacing the task drops (cancels) any load still in flight.
        self._load = cx.spawn(async move |this, cx| {
            let (sessions, current_rows) = cx
                .background_executor()
                .spawn(async move {
                    let mut sessions = list_sessions(&agent, &cwd, scope);
                    sessions.extend(list_others(others_dir().as_deref(), &cwd, scope));
                    sort_newest_first(&mut sessions);
                    let current_rows = current_rows(current.as_deref(), &sessions);
                    (sessions, current_rows)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.sessions = sessions;
                this.current_rows = current_rows;
                this.loading = false;
                cx.notify();
            });
        });
        cx.notify();
    }

    /// Beside Gentle Shell's own list, which has only its own: the
    /// conversations of the other agents on this computer.
    fn reload_others(&mut self, cx: &mut Context<Self>) {
        if self.machine.is_some() {
            return;
        }
        let (cwd, scope) = (self.cwd.clone(), self.scope);
        self._others = cx.spawn(async move |this, cx| {
            let sessions = cx
                .background_executor()
                .spawn(async move { list_others(others_dir().as_deref(), &cwd, scope) })
                .await;
            let _ = this.update(cx, |this, cx| {
                // The files have them all by themselves.
                if this.source == Source::Shell {
                    this.sessions = sessions;
                    cx.notify();
                }
            });
        });
    }

    /// Ask Gentle Shell for the first page of the scope, or (`more`) the page
    /// after the ones shown.
    pub(super) fn list_page(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return self.use_files(None, cx);
        };
        if matches!(self.pending, Some(Pending::Switch { .. })) {
            return;
        }
        let cursor = match (more, &self.next_cursor) {
            (false, _) => None,
            (true, Some(cursor)) => Some(cursor.clone()),
            (true, None) => return,
        };
        let query = ListSessionsQuery {
            scope: Some(self.scope.wire()),
            limit: Some(MAX_SESSIONS_LIMIT),
            cursor,
        };
        match session.update(cx, |session, cx| {
            session.read(ReadRequest::ListSessions(query), cx)
        }) {
            Ok(ticket) => {
                self.pending = Some(Pending::List {
                    ticket,
                    scope: self.scope,
                    more,
                });
                self.loading = true;
                cx.notify();
            }
            Err(failure) => self.use_files(Some(&failure), cx),
        }
    }

    /// Gentle Shell's answer to the read in flight, once it arrived. A page
    /// that cannot be read hands the list to the files; a switch that did
    /// not happen says why, or opens the session in a new tab when it is
    /// another project's.
    fn take_answer(&mut self, cx: &mut Context<Self>) {
        let (Some(session), Some(pending)) = (self.session.clone(), self.pending.as_ref()) else {
            return;
        };
        let ticket = match pending {
            Pending::List { ticket, .. } | Pending::Switch { ticket, .. } => *ticket,
        };
        let Some(outcome) = session.update(cx, |session, _| session.take_read(ticket)) else {
            return;
        };
        match (self.pending.take(), outcome) {
            (Some(Pending::List { scope, more, .. }), ReadOutcome::Sessions(list)) => {
                if scope == self.scope {
                    if !more {
                        self.entries.clear();
                    }
                    self.entries.extend(list.sessions);
                    self.next_cursor = list.next_cursor;
                }
                self.loading = false;
            }
            (Some(Pending::List { .. }), ReadOutcome::Failed(failure)) => {
                self.use_files(Some(&failure), cx)
            }
            (Some(Pending::List { .. }), _) => self.use_files(None, cx),
            (Some(Pending::Switch { .. }), ReadOutcome::Switched(result)) => {
                if result.cancelled {
                    self.error = Some(language::text(cx, "sessions.error.switch_cancelled"));
                } else {
                    // The tab replaced its session (or already ran it).
                    cx.emit(SessionsEvent::Close);
                }
            }
            (Some(Pending::Switch { entry, scope, .. }), ReadOutcome::Failed(failure)) => {
                if self.machine.is_some()
                    && matches!(failure, ReadFailure::Unsupported | ReadFailure::NotOffered)
                {
                    self.error = Some(self.remote_reason(Some(&failure), cx));
                } else if opens_elsewhere(&failure, scope) {
                    self.open_from_file(entry, cx);
                } else {
                    self.error = Some(failure.message(&ReadFailure::words(cx)));
                }
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scope != scope {
            self.scope = scope;
            self.sessions.clear();
            self.entries.clear();
            self.next_cursor = None;
            self.reload(cx);
        }
    }

    /// Whether `row` is the tab's session; drawn per row, so it compares
    /// paths resolved when the list loaded.
    pub(super) fn is_current(&self, row: Row) -> bool {
        match row {
            Row::File(session) => self.current_rows.contains(&session.path),
            Row::Shell(entry) => entry.current,
        }
    }

    /// Whether a switch to `entry` is in flight.
    pub(super) fn is_opening(&self, entry: &SessionEntry) -> bool {
        matches!(&self.pending, Some(Pending::Switch { entry: e, .. }) if e.id == entry.id)
    }

    /// How many sessions are listed (loaded pages, for Gentle Shell).
    pub(super) fn count(&self) -> usize {
        match self.source {
            Source::Shell => self.entries.len() + self.sessions.len(),
            Source::Undecided | Source::Files | Source::Unserved => self.sessions.len(),
        }
    }

    /// Whether Gentle Shell has older sessions than the pages shown.
    pub(super) fn has_more(&self) -> bool {
        self.source == Source::Shell && self.next_cursor.is_some()
    }

    pub(super) fn visible(&self, cx: &App) -> Vec<Row<'_>> {
        let query = self.filter.read(cx).value().trim().to_lowercase();
        match self.source {
            Source::Shell => {
                let entries = self.entries.iter().filter(|e| {
                    listed_matches(&query, e.name.as_deref(), &e.first_message, &e.project)
                });
                let others = self.sessions.iter().filter(|s| s.matches(&query));
                let mut rows: Vec<_> = entries
                    .map(Row::Shell)
                    .chain(others.map(Row::File))
                    .collect();
                // Stable: Gentle Shell's own keep its order.
                if !self.sessions.is_empty() {
                    rows.sort_by_key(|row| std::cmp::Reverse(row.modified()));
                }
                rows
            }
            Source::Undecided | Source::Files | Source::Unserved => self
                .sessions
                .iter()
                .filter(|s| s.matches(&query))
                .map(Row::File)
                .collect(),
        }
    }

    /// What Enter in the filter does: open the first visible match.
    pub(super) fn open_first(&mut self, cx: &mut Context<Self>) {
        if let Some(target) = self.visible(cx).first().map(|row| row.target()) {
            self.open_target(&target, cx);
        }
    }

    pub(super) fn open_target(&mut self, target: &Target, cx: &mut Context<Self>) {
        match target {
            Target::File(session) => self.open(session, cx),
            Target::Shell(entry) => self.open_entry(entry, cx),
        }
    }

    pub(super) fn open(&mut self, session: &SessionSummary, cx: &mut Context<Self>) {
        // Not `is_current`: a session found by id may not be listed.
        if self
            .current
            .as_deref()
            .is_some_and(|c| same_file(c, &session.path))
        {
            cx.emit(SessionsEvent::Close);
            return;
        }
        let cwd = if session.cwd.as_os_str().is_empty() {
            self.cwd.clone()
        } else {
            session.cwd.clone()
        };
        cx.emit(SessionsEvent::Open {
            path: session.path.clone(),
            cwd,
        });
    }

    /// Open a session Gentle Shell listed: `switch_session` by id in the
    /// agent tab while it is blank, or another tab when it isn't, when one
    /// shows that session already, or when it is another project's.
    pub(super) fn open_entry(&mut self, entry: &SessionEntry, cx: &mut Context<Self>) {
        if entry.current {
            cx.emit(SessionsEvent::Close);
            return;
        }
        if matches!(self.pending, Some(Pending::Switch { .. })) {
            return;
        }
        self.error = None;
        let (Some(scope), Some(session)) = (
            switch_scope(self.scope, entry, &self.cwd),
            self.session.clone(),
        ) else {
            return self.open_from_file(entry.clone(), cx);
        };
        if !session.read(cx).is_blank() || self.shown.contains(&entry.id) {
            return self.open_apart(entry, scope, cx);
        }
        let request = ReadRequest::SwitchSession {
            id: entry.id.clone(),
            scope,
        };
        match session.update(cx, |session, cx| session.read(request, cx)) {
            Ok(ticket) => {
                // A page still loading is not worth waiting for: the screen
                // closes once the switch lands.
                self.loading = false;
                self.pending = Some(Pending::Switch {
                    ticket,
                    entry: entry.clone(),
                    scope,
                });
            }
            Err(failure) if self.machine.is_some() => {
                self.error = Some(self.remote_reason(Some(&failure), cx));
            }
            Err(_) => self.open_from_file(entry.clone(), cx),
        }
        cx.notify();
    }

    /// Open `entry`, one of the browsed folder's that the Shell finds in
    /// `scope`, leaving the agent tab as it is. In a new tab, from its file
    /// when this computer has it: an agent launched on it keeps the saved
    /// permission mode, which one that switches to it doesn't.
    fn open_apart(
        &mut self,
        entry: &SessionEntry,
        scope: Option<SessionsScope>,
        cx: &mut Context<Self>,
    ) {
        let (id, cwd) = (entry.id.clone(), self.cwd.clone());
        if self.machine.is_some() || self.shown.contains(&id) {
            cx.emit(SessionsEvent::OpenById { id, scope, cwd });
            return;
        }
        let agent = pi_rpc::resolve_homes().agent;
        self._load = cx.spawn(async move |this, cx| {
            let (id, cwd, found) = cx
                .background_executor()
                .spawn(async move {
                    let here = crate::features::backend::for_tab(&cwd) == Backend::Local;
                    let found = here.then(|| find_session(&agent, &id)).flatten();
                    (id, cwd, found)
                })
                .await;
            let _ = this.update(cx, |this, cx| match found {
                Some(mut session) => {
                    // The Shell listed it for this folder, however its file
                    // spells it.
                    if scope.is_none() {
                        session.cwd = cwd;
                    }
                    this.open(&session, cx);
                }
                None => cx.emit(SessionsEvent::OpenById { id, scope, cwd }),
            });
        });
    }

    /// Whether this is another machine's tab, where a session that doesn't
    /// switch by id in it (another project's there) can't open: no file of
    /// this computer stands for it, and no tab here runs that machine's
    /// agent. It says so, naming the machine.
    fn refuse_elsewhere(&mut self, cx: &mut Context<Self>) -> bool {
        if self.machine.is_none() {
            return false;
        }
        self.error = Some(self.machine_text("sessions.error.remote_elsewhere", cx));
        cx.notify();
        true
    }

    /// Find `entry`'s file by its id and open it the files' way: in a new tab
    /// rooted at its folder (or, for this folder, Pi's `switch_session
    /// {sessionPath}`).
    fn open_from_file(&mut self, entry: SessionEntry, cx: &mut Context<Self>) {
        if self.refuse_elsewhere(cx) {
            return;
        }
        let agent = pi_rpc::resolve_homes().agent;
        let id = entry.id;
        self._load = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { find_session(&agent, &id) })
                .await;
            let _ = this.update(cx, |this, cx| match found {
                Some(session) => this.open(&session, cx),
                None => {
                    this.error = Some(language::text(cx, "sessions.error.file_not_found"));
                    cx.notify();
                }
            });
        });
    }
}
