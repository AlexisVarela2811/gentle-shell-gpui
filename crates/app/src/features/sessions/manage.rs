//! Renaming and deleting a saved session from the browser, as Pi's own
//! session picker does it (`gentle_core::sessions::manage` holds the rules):
//! a rename appends Pi's `session_info` entry to the file, or goes through
//! `set_session_name` when a tab here runs that session; a delete moves the
//! file to the system's trash once no tab shows it and no Gentle Shell runs
//! it. The file work runs off the UI thread.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gentle_core::sessions::SessionSummary;
use gentle_core::sessions::manage::{self, DeleteBlocker, Publisher};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use super::discovery::find_session;
use super::view::{Row, Target, same_file};
use super::{Renaming, RowKey, SessionsEvent, SessionsView};
use crate::features::session::{RunningConversation, SessionView};
use crate::shared::language;

/// Why a name could not be written.
#[derive(Debug)]
pub(super) enum RenameError {
    /// The file does not start with a session header.
    NotASession,
    /// Its Gentle Shell kept writing to it while the name was placed.
    Busy,
    /// The tab that has it open closed or changed before the name was sent.
    TabChanged,
    /// The agent that runs it said no, and why.
    Refused(String),
    /// The agent that runs it went before it answered.
    NoAnswer,
    Io(io::Error),
}

impl From<io::Error> for RenameError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Why a session was not deleted.
#[derive(Debug)]
pub(super) enum DeleteError {
    Blocked(DeleteBlocker),
    Trash(String),
}

/// An entry id like Pi's (`randomUUID().slice(0, 8)`): 8 hex characters.
fn short_id() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u128(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{:08x}", hasher.finish() as u32)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Name the session in `path` (an already cleaned name) by appending Pi's
/// `session_info` entry. The entry hangs under the file's last entry, so the
/// file is read again if it grew before the write (its Gentle Shell wrote a
/// message meanwhile). The file is opened for appending only: one that
/// vanished is not created again. Blocking: call off the UI thread.
pub(super) fn append_name(path: &Path, name: &str) -> Result<(), RenameError> {
    for _ in 0..3 {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let ends_with_newline = len == 0 || {
            let mut last = [0u8; 1];
            file.seek(SeekFrom::Start(len - 1))?;
            file.read_exact(&mut last)?;
            file.rewind()?;
            last[0] == b'\n'
        };
        let lines = BufReader::new(file.take(len))
            .split(b'\n')
            .map_while(Result::ok)
            .map(|line| {
                String::from_utf8(line)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
            });
        let timestamp = gentle_core::usage::time::format_iso_ms(now_ms());
        let entry =
            manage::session_info_append(lines, ends_with_newline, name, &timestamp, short_id)
                .map_err(|_| RenameError::NotASession)?;
        let mut out = OpenOptions::new().append(true).open(path)?;
        if out.metadata()?.len() != len {
            continue;
        }
        out.write_all(entry.as_bytes())?;
        return Ok(());
    }
    Err(RenameError::Busy)
}

/// Whether `pid` is a process of this computer that still runs.
fn process_exists(pid: u32) -> bool {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

    let pid = Pid::from_u32(pid);
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), ProcessRefreshKind::new());
    system.process(pid).is_some()
}

/// The publishers of the live Gentle Shell desktop snapshots for session
/// `id` under the agent home: one per Gentle Shell that runs it, in a
/// terminal or in an app (`<agent>/desktop/sessions/*.json`).
fn publishers(agent: &Path, id: &str) -> Vec<Publisher> {
    /// Gentle Shell's own bound for a snapshot it would sweep.
    const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024;
    let Ok(entries) = std::fs::read_dir(agent.join("desktop").join("sessions")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter(|path| {
            std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_SNAPSHOT_BYTES)
        })
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|text| manage::feed_publisher(&text, id))
        .collect()
}

/// What stops `session` from being deleted now: a tab of this window that
/// shows it (`open`, the tabs' conversation files), or a Gentle Shell that
/// runs it. A snapshot's pid proves its Gentle Shell gone only when agents
/// run on this computer (`local_pids`): a WSL distro's or a VM's pids are
/// not this computer's. Blocking: call off the UI thread.
pub(super) fn delete_blocker(
    session: &SessionSummary,
    open: &[PathBuf],
    agent: &Path,
    local_pids: bool,
) -> Option<DeleteBlocker> {
    let open_in_tab = open.iter().any(|file| same_file(file, &session.path));
    manage::delete_blocker(open_in_tab, &publishers(agent, &session.id), |pid| {
        local_pids && !process_exists(pid)
    })
}

/// Whether this computer's server keeps `session`, one of another agent,
/// going in one of the files `served`: those agents publish no snapshot, and
/// no tab may show it. Blocking: call off the UI thread.
pub(super) fn on_server(session: &SessionSummary, served: &[PathBuf]) -> Option<DeleteBlocker> {
    let kept = session.agent.is_some() && served.iter().any(|file| same_file(file, &session.path));
    kept.then_some(DeleteBlocker::OnServer)
}

/// The files of the sessions this computer's server lists.
fn served_files(cx: &App) -> Vec<PathBuf> {
    let machines = crate::features::remote::get(cx).map_or(&[][..], |state| state.machines());
    let ours = machines.iter().filter(|m| m.saved.is_this_machine());
    let sessions = ours.flat_map(|machine| &machine.sessions);
    let files = sessions.filter_map(|session| session.session_file.as_ref());
    files.map(PathBuf::from).collect()
}

/// Move `session`'s file to the trash, checking the guard again right
/// before. Blocking: call off the UI thread.
pub(super) fn trash_session(
    session: &SessionSummary,
    open: &[PathBuf],
    agent: &Path,
    local_pids: bool,
) -> Result<(), DeleteError> {
    if let Some(blocker) = delete_blocker(session, open, agent, local_pids) {
        return Err(DeleteError::Blocked(blocker));
    }
    crate::platform::trash::move_to_trash(&session.path).map_err(DeleteError::Trash)
}

/// The listed session's file: its own for a file row, found by id for one
/// Gentle Shell listed. Blocking: call off the UI thread.
fn locate(target: Target, agent: &Path) -> Option<SessionSummary> {
    match target {
        Target::File(session) => Some(*session),
        Target::Shell(entry) => find_session(agent, &entry.id),
    }
}

/// Whether agents run on this computer, where a snapshot's pid can be
/// looked up.
fn local_pids() -> bool {
    crate::features::backend::saved() == gentle_core::backend::Backend::Local
}

impl SessionsView {
    /// Whether this is another machine's tab, whose sessions are files on
    /// that machine: renaming or deleting one would look for it on this
    /// computer. It says so, naming the machine.
    fn refuse_remote_manage(&mut self, cx: &mut Context<Self>) -> bool {
        if self.machine.is_none() {
            return false;
        }
        self.error = Some(self.machine_text("sessions.error.remote_manage", cx));
        cx.notify();
        true
    }

    fn open_files(&self) -> Vec<PathBuf> {
        self.open_tabs.iter().map(|tab| tab.file.clone()).collect()
    }

    /// The name field of `row`, when its name is being edited.
    pub(super) fn renaming_input(&self, row: Row) -> Option<Entity<InputState>> {
        let renaming = self.renaming.as_ref()?;
        let same = match (row, &renaming.target) {
            (Row::File(session), Target::File(target)) => session.path == target.path,
            (Row::Shell(entry), Target::Shell(target)) => entry.id == target.id,
            _ => false,
        };
        same.then(|| renaming.input.clone())
    }

    /// Edit `target`'s name in its row, starting from the name it has.
    pub(super) fn start_rename(
        &mut self,
        target: &Target,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_rename(false, window, cx);
        if self.refuse_remote_manage(cx) {
            return;
        }
        let name = match target {
            Target::File(session) => session.name.clone(),
            Target::Shell(entry) => entry.name.clone(),
        }
        .unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(name)
                .placeholder(title)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                // Enter saves, and so does clicking away, as in the Files tree.
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.error = None;
        self.renaming = Some(Renaming {
            target: target.clone(),
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// End the rename in progress, saving the typed name when `commit` (a
    /// blank one saves nothing, as in Pi).
    pub(super) fn finish_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(renaming) = self.renaming.take() else {
            return;
        };
        if renaming.input.focus_handle(cx).is_focused(window) {
            self.filter.update(cx, |state, cx| state.focus(window, cx));
        }
        cx.notify();
        let typed = renaming.input.read(cx).value().to_string();
        let Some(name) = commit.then(|| manage::clean_name(&typed)).flatten() else {
            return;
        };
        let unchanged = match &renaming.target {
            Target::File(session) => session.name.as_deref() == Some(name.as_str()),
            Target::Shell(entry) => entry.name.as_deref() == Some(name.as_str()),
        };
        if !unchanged {
            self.rename(renaming.target, name, cx);
        }
    }

    /// Name `target`: through the tab whose backend runs it (it keeps the
    /// session in memory and its title follows), else in the file. The row
    /// takes the name once it is written or that backend confirms it.
    fn rename(&mut self, target: Target, name: String, cx: &mut Context<Self>) {
        let key = target.key();
        let agent = pi_rpc::resolve_homes().agent;
        // What each tab runs now, which it may not once the files are
        // compared.
        let open: Vec<_> = self
            .open_tabs
            .iter()
            .map(|tab| {
                let running = tab.session.as_ref().and_then(|tab| {
                    let running = tab.upgrade()?.read(cx).running_conversation()?;
                    Some((tab.clone(), running))
                });
                (tab.file.clone(), running)
            })
            .collect();
        self._manage = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let session = locate(target, &agent)?;
                    let (shown, running): (Vec<PathBuf>, Vec<_>) = open
                        .into_iter()
                        .filter(|(file, _)| same_file(file, &session.path))
                        .unzip();
                    let running = running
                        .into_iter()
                        .flatten()
                        .find(|(_, running)| shown.contains(&running.file));
                    Some((session.path, shown, running))
                })
                .await;
            let Some((path, shown, running)) = found else {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(language::text(cx, "sessions.error.missing"));
                    cx.notify();
                });
                return;
            };
            let sent = this.update(cx, |this, cx| match &running {
                Some((tab, running)) => this
                    .rename_in_tab(tab, running, &key, &name, cx)
                    .map(|()| true),
                // Its agent started meanwhile: the file is no longer the
                // app's to write.
                None if this.runs_one_of(&shown, cx) => Err(RenameError::TabChanged),
                None => Ok(false),
            });
            let written = match sent {
                // Its answer settles it, or the screen closed.
                Ok(Ok(true)) | Err(_) => return,
                Ok(Ok(false)) => {
                    let name = name.clone();
                    cx.background_executor()
                        .spawn(async move { append_name(&path, &name) })
                        .await
                }
                Ok(Err(error)) => Err(error),
            };
            let _ = this.update(cx, |this, cx| {
                let named = written.is_ok();
                this.rename_ended(&key, &name, written, cx);
                if named && !shown.is_empty() {
                    cx.emit(SessionsEvent::Renamed { files: shown, name });
                }
            });
        });
    }

    /// Whether a tab's running backend has one of `files` open now.
    fn runs_one_of(&self, files: &[PathBuf], cx: &App) -> bool {
        self.open_tabs.iter().any(|tab| {
            tab.session
                .as_ref()
                .and_then(|tab| tab.upgrade())
                .is_some_and(|tab| {
                    let file = tab.read(cx).live_session_file();
                    file.is_some_and(|file| files.contains(file))
                })
        })
    }

    /// Rename through `tab`, as long as its backend still has `running`
    /// open: the command names whatever that backend shows. The row `key`
    /// follows its answer.
    fn rename_in_tab(
        &self,
        tab: &WeakEntity<SessionView>,
        running: &RunningConversation,
        key: &RowKey,
        name: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), RenameError> {
        let tab = tab
            .upgrade()
            .filter(|tab| tab.read(cx).still_runs(running))
            .ok_or(RenameError::TabChanged)?;
        let answered = tab.update(cx, |tab, cx| tab.rename_answered(name.to_string(), cx));
        let (key, name) = (key.clone(), name.to_string());
        cx.spawn(async move |this, cx| {
            let named = match answered.recv().await {
                Ok(answer) => answer.map_err(RenameError::Refused),
                Err(_) => Err(RenameError::NoAnswer),
            };
            let _ = this.update(cx, |this, cx| this.rename_ended(&key, &name, named, cx));
        })
        .detach();
        Ok(())
    }

    /// Show the new name in the row `key`, or why it keeps the one it has.
    fn rename_ended(
        &mut self,
        key: &RowKey,
        name: &str,
        named: Result<(), RenameError>,
        cx: &mut Context<Self>,
    ) {
        match named {
            Ok(()) => self.renamed(key, name),
            Err(error) => self.error = Some(rename_error(&error, cx)),
        }
        cx.notify();
    }

    /// Show the new name in the row, without reading the list again.
    fn renamed(&mut self, key: &RowKey, name: &str) {
        match key {
            RowKey::File(path) => {
                for session in self.sessions.iter_mut().filter(|s| &s.path == path) {
                    session.name = Some(name.to_string());
                }
            }
            RowKey::Shell(id) => {
                for entry in self.entries.iter_mut().filter(|e| &e.id == id) {
                    entry.name = Some(name.to_string());
                }
            }
        }
    }

    /// Ask before deleting `target` (titled `title`), once nothing stops it;
    /// otherwise say what does.
    pub(super) fn ask_delete(
        &mut self,
        target: &Target,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.refuse_remote_manage(cx) {
            return;
        }
        self.error = None;
        let target = target.clone();
        let agent = pi_rpc::resolve_homes().agent;
        let open = self.open_files();
        let served = served_files(cx);
        self._manage = cx.spawn_in(window, async move |this, cx| {
            let checked = cx
                .background_executor()
                .spawn(async move {
                    let session = locate(target, &agent)?;
                    let blocker = delete_blocker(&session, &open, &agent, local_pids())
                        .or_else(|| on_server(&session, &served));
                    Some((session, blocker))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match checked {
                    None => this.error = Some(language::text(cx, "sessions.error.missing")),
                    Some((_, Some(blocker))) => this.error = Some(blocked(blocker, &title, cx)),
                    Some((session, None)) => this.confirm_delete(session, title, window, cx),
                }
                cx.notify();
            });
        });
    }

    fn confirm_delete(
        &mut self,
        session: SessionSummary,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let heading = format!(
            "{} \u{201c}{title}\u{201d}?",
            language::text(cx, "sessions.delete.title_prefix")
        );
        let description = language::text(cx, "sessions.delete.why");
        let ok = language::text(cx, "sessions.delete.ok");
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, session, title) = (this.clone(), session.clone(), title.clone());
            alert
                .title(heading.clone())
                .description(description.clone())
                .ok_text(ok.clone())
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let (session, title) = (session.clone(), title.clone());
                    let _ = this.update(cx, |this, cx| this.delete(session, title, cx));
                    true
                })
        });
    }

    fn delete(&mut self, session: SessionSummary, title: String, cx: &mut Context<Self>) {
        let agent = pi_rpc::resolve_homes().agent;
        let open = self.open_files();
        let served = served_files(cx);
        self._manage = cx.spawn(async move |this, cx| {
            let path = session.path.clone();
            let id = session.id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    if let Some(blocker) = on_server(&session, &served) {
                        return Err(DeleteError::Blocked(blocker));
                    }
                    trash_session(&session, &open, &agent, local_pids())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.deleted(&path, &id),
                    Err(DeleteError::Blocked(blocker)) => {
                        this.error = Some(blocked(blocker, &title, cx))
                    }
                    Err(DeleteError::Trash(error)) => {
                        this.error = Some(format!(
                            "{} \u{201c}{title}\u{201d} {}: {error}",
                            language::text(cx, "sessions.delete.failed_prefix"),
                            language::text(cx, "sessions.delete.failed_suffix")
                        ))
                    }
                }
                cx.notify();
            });
        });
    }

    /// Drop the deleted session's row, from either source.
    fn deleted(&mut self, path: &Path, id: &str) {
        self.entries.retain(|entry| entry.id != id);
        self.sessions.retain(|session| session.path != path);
    }
}

/// What a blocked delete says.
fn blocked(blocker: DeleteBlocker, title: &str, cx: &App) -> String {
    let suffix = match blocker {
        DeleteBlocker::OpenInTab => "sessions.delete.open_in_tab",
        DeleteBlocker::Running => "sessions.delete.running",
        DeleteBlocker::OnServer => "sessions.delete.on_server",
    };
    format!("\u{201c}{title}\u{201d} {}", language::text(cx, suffix))
}

fn rename_error(error: &RenameError, cx: &App) -> String {
    let why = match error {
        RenameError::NotASession => language::text(cx, "sessions.rename.not_a_session"),
        RenameError::Busy => language::text(cx, "sessions.rename.busy"),
        RenameError::TabChanged => language::text(cx, "sessions.rename.tab_changed"),
        RenameError::Refused(why) => why.clone(),
        RenameError::NoAnswer => language::text(cx, "sessions.rename.no_answer"),
        RenameError::Io(error) => error.to_string(),
    };
    format!("{}: {why}", language::text(cx, "sessions.rename.failed"))
}
