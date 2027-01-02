//! The Command center as the window's home: when it shows, its entry in the
//! navigators and what leaves it. While it shows [`Workspace::tab`] is none,
//! so nothing acts on the tab behind it.

use std::time::Instant;

use gentle_core::command_center::tell_sites_apart;
use gentle_core::remote_machines::THIS_MACHINE;

use super::view::TITLE_ITEM;
use super::*;
use crate::features::command_center::{self, CommandCenter, CommandCenterEvent, Whom};
use crate::features::remote;
use crate::features::session::message::Message;

/// Narrowest window (px at 100 %) whose title bar names the entry; below it
/// the icon and the count leave the room to the tabs.
pub(super) const TITLE_NAME_MIN_WIDTH: f32 = 1000.;

/// That the machine whose key is `machine` isn't connected, unless it is.
pub(super) fn not_connected(machine: &str, cx: &App) -> Option<String> {
    let mut machines = remote::get(cx).into_iter().flat_map(|it| it.machines());
    let found = machines.find(|it| it.saved.fingerprint == machine);
    if found.is_some_and(|it| it.state == remote::MachineState::Connected) {
        return None;
    }
    let name = found.map_or(machine, |it| it.saved.name.as_str());
    let says = language::text(cx, "workspace.machines.not_connected");
    Some(says.replace("{}", name))
}

/// Where an entry is drawn.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Entry {
    /// The vertical navigator.
    Row,
    /// The compact rail, `width` px wide at 100 %.
    Tile { width: f32 },
    /// The title bar, with horizontal tabs; `named` while there is room.
    Title { named: bool },
}

impl Workspace {
    /// Show the Command center in the place of the shown tab, which stays as
    /// it is behind it.
    pub(super) fn show_command_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A tab that was never shown is none the user came from.
        let from = self.home.is_none().then(|| {
            let tab = self.tab().filter(|tab| tab.is_built())?;
            let keyboard = window.focused(cx);
            Some((tab.id, keyboard.map(|keyboard| keyboard.downgrade())))
        });
        self.close_popups(window, cx);
        self.clear_tab_selection(cx);
        self.finish_workspace_rename(true, window, cx);
        self.pane_mode = false;
        self.take_pane_mode_card(cx);
        self.home = Some(Instant::now());
        self.make_command_center(window, cx);
        self.sync_command_center(cx);
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, cx| {
                if let Some(from) = from {
                    view.came_from = from;
                }
                view.shown(window, cx)
            });
        }
        // One selection: the Command center, not a machine.
        self.selected_machine = None;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Its screen, made the first time.
    fn make_command_center(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CommandCenter> {
        if let Some((view, _)) = &self.command_center {
            return view.clone();
        }
        let view = cx.new(|cx| CommandCenter::new(window, cx));
        let events = cx.subscribe_in(&view, window, Self::on_command_center);
        cx.observe_global_in::<remote::Remote>(window, Self::pass_own_words)
            .detach();
        self.command_center = Some((view.clone(), events));
        view
    }

    /// Its screen, for what the sessions tell each other: they may do it before
    /// it was ever shown, as in an app opened on a folder.
    pub(super) fn listening_command_center(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<CommandCenter> {
        let view = self.make_command_center(window, cx);
        // While it isn't shown nothing else tells it of a new session.
        self.sync_command_center(cx);
        view
    }

    /// What is written there and wasn't sent, to save with `spaces`, the
    /// workspaces as they are saved.
    pub(super) fn unsent(&self, spaces: &[SavedWorkspace], cx: &App) -> Vec<SavedMessage> {
        let Some((view, _)) = &self.command_center else {
            return Vec::new();
        };
        view.read(cx).unsent(cx, |whom| match whom {
            Whom::New(None) => SavedRecipient::New,
            Whom::New(Some(id)) => {
                let mut sites = self.spaces.iter().map(all_sessions::space_site);
                match sites.position(|site| site.id == id) {
                    Some(workspace) => SavedRecipient::NewIn { workspace },
                    None => SavedRecipient::NewOn { machine: id.into() },
                }
            }
            Whom::Session { key, conversation } => self
                .saved_recipient(key, conversation, spaces, cx)
                .unwrap_or(SavedRecipient::Gone),
        })
    }

    /// The session `key`, by what tells it once the app opens again; none
    /// when it is gone, or no longer shows `conversation`.
    fn saved_recipient(
        &self,
        key: &SessionKey,
        conversation: u64,
        spaces: &[SavedWorkspace],
        cx: &App,
    ) -> Option<SavedRecipient> {
        match key {
            SessionKey::Detached { machine, session } => {
                return Some(SavedRecipient::Session {
                    machine: machine.clone(),
                    session: session.clone(),
                });
            }
            SessionKey::Pane(pane) => {
                let agent = self.pane_agent(*pane, cx)?;
                let agent = agent.read(cx);
                if [agent.conversation(), agent.conversation_shown()] != [conversation; 2] {
                    return None;
                }
                // Its tab isn't saved: that machine has it.
                if let Some(at) = agent.remote_session() {
                    return Some(SavedRecipient::Session {
                        machine: at.machine.clone(),
                        session: at.session.clone(),
                    });
                }
            }
            SessionKey::Saved { .. } => {}
        }
        self.spaces.iter().enumerate().find_map(|(ix, space)| {
            // The panes of each tab that is saved, as they are.
            let tabs = space.tabs.iter().map(|tab| match &tab.state {
                TabState::Built { tree, .. } => {
                    let panes = tree.leaves().into_iter();
                    let panes = panes.filter(|id| self.saved_pane(*id, cx).is_some());
                    panes.map(SessionKey::Pane).collect::<Vec<_>>()
                }
                TabState::Unbuilt(saved) => {
                    let leaves = 0..saved.layout.leaves().len();
                    let tab = tab.id;
                    leaves.map(|leaf| SessionKey::Saved { tab, leaf }).collect()
                }
            });
            let mut tabs = tabs.filter(|panes| !panes.is_empty()).enumerate();
            let (tab, leaf) = tabs.find_map(|(tab, panes)| {
                let leaf = panes.iter().position(|pane| pane == key)?;
                Some((tab, leaf))
            })?;
            let pane = spaces.get(ix)?.tabs.get(tab)?.layout.leaves();
            Some(SavedRecipient::Tab {
                workspace: ix,
                tab,
                leaf,
                pane: pane.into_iter().nth(leaf)?,
            })
        })
    }

    /// Have there again what wasn't sent when the app closed, with every tab
    /// as it was saved. It starts and sends nothing.
    pub(super) fn restore_unsent(
        &mut self,
        messages: Vec<SavedMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if messages.is_empty() {
            return;
        }
        let messages: Vec<_> = messages
            .into_iter()
            .map(|message| {
                let (key, new_in) = self.restored_recipient(&message.to);
                (message, key, new_in)
            })
            .collect();
        let view = self.make_command_center(window, cx);
        view.update(cx, |view, cx| view.restore(messages, window, cx));
    }

    /// Who `to` is now: the session, or where the new one goes.
    fn restored_recipient(&mut self, to: &SavedRecipient) -> (Option<SessionKey>, Option<String>) {
        let key = match to {
            SavedRecipient::New => return (None, None),
            SavedRecipient::NewIn { workspace } => {
                let space = self.spaces.get(*workspace);
                return (None, space.map(|space| all_sessions::space_site(space).id));
            }
            SavedRecipient::NewOn { machine } => return (None, Some(machine.clone())),
            SavedRecipient::Session { machine, session } => {
                let tab = self.saved_tab_with(machine, session);
                Some(tab.unwrap_or_else(|| SessionKey::Detached {
                    machine: machine.clone(),
                    session: session.clone(),
                }))
            }
            SavedRecipient::Tab {
                workspace,
                tab,
                leaf,
                pane,
            } => self.spaces.get(*workspace).and_then(|space| {
                let tab = space.tabs.get(*tab)?;
                let panes = tab.state.unbuilt()?.layout.leaves();
                (panes.get(*leaf)? == pane).then_some(SessionKey::Saved {
                    tab: tab.id,
                    leaf: *leaf,
                })
            }),
            SavedRecipient::Gone => None,
        };
        // Of a tab that isn't there.
        let gone = |this: &mut Self| SessionKey::Saved {
            tab: this.alloc_id(),
            leaf: 0,
        };
        (Some(key.unwrap_or_else(|| gone(self))), None)
    }

    /// The tab not built yet that has `session` of `machine`: no tab had it
    /// when it was saved as its recipient, and one did later.
    fn saved_tab_with(&self, machine: &str, session: &str) -> Option<SessionKey> {
        if machine != THIS_MACHINE {
            return None;
        }
        let mut tabs = self.spaces.iter().flat_map(|space| &space.tabs);
        tabs.find_map(|tab| {
            let panes = tab.state.unbuilt()?.layout.leaves();
            let mut panes = panes.into_iter();
            let leaf = panes.position(|pane| pane.served.as_deref() == Some(session))?;
            Some(SessionKey::Saved { tab: tab.id, leaf })
        })
    }

    /// Show the Command center, or go back from it to the tab the user came
    /// from, with the keyboard where it was. With that one closed, it stays.
    pub(super) fn toggle_command_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.is_none() || self.selected_machine.is_some() {
            self.show_command_center(window, cx);
            return;
        }
        let view = self.command_center.as_ref().map(|(view, _)| view);
        let Some((tab, keyboard)) = view.and_then(|view| view.read(cx).came_from.clone()) else {
            return;
        };
        self.go_to_tab(tab, window, cx);
        let keyboard = keyboard.and_then(|keyboard| keyboard.upgrade());
        if let Some(keyboard) = keyboard.filter(|_| self.home.is_none()) {
            keyboard.focus(window, cx);
        }
    }

    /// What the machines list changed: the user's words that wait for one of
    /// their questions go on, also while the Command center doesn't show.
    fn pass_own_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.command_center.as_ref().map(|(view, _)| view.clone());
        let Some(view) = view.filter(|view| view.read(cx).own_words_wait()) else {
            return;
        };
        self.sync_command_center(cx);
        view.update(cx, |view, cx| view.follow_own_words(window, cx));
    }

    fn on_command_center(
        &mut self,
        _: &Entity<CommandCenter>,
        event: &CommandCenterEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            CommandCenterEvent::Unsent => self.schedule_save(cx),
            CommandCenterEvent::Workspaces => {
                self.open_workspace_switcher(window, cx);
                self.wait_for_pick(cx);
            }
            CommandCenterEvent::Folder => self.choose_first_folder(window, cx),
            CommandCenterEvent::Profiles => self.open_profiles_of_new(window, cx),
            CommandCenterEvent::Providers => self.open_providers_here(window, cx),
            CommandCenterEvent::ChooseModel => self.choose_model_in_new(window, cx),
            CommandCenterEvent::NewSession(message, space) => {
                let sites = self.spaces.iter().map(all_sessions::space_site);
                let place = |id: &String| sites.clone().position(|site| site.id == *id);
                let at = space.as_ref().and_then(place);
                let machine = space.as_ref().filter(|id| {
                    let mut machines = remote::get(cx).into_iter().flat_map(|it| it.machines());
                    at.is_none() && machines.any(|machine| machine.saved.fingerprint == **id)
                });
                match (machine, at) {
                    (Some(machine), _) => self.ask_for_folder_there(machine, message, window, cx),
                    (None, None) if space.is_some() => {
                        if let Some((view, _)) = &self.command_center {
                            let why = language::text(cx, "command_center.refused.place_gone");
                            view.update(cx, |view, cx| view.refused(why, cx));
                        }
                    }
                    (None, at) => self.start_with(message, at.unwrap_or(self.current), window, cx),
                }
            }
            CommandCenterEvent::Open(key) => self.open_by_key(key, window, cx),
            CommandCenterEvent::Close(key) => self.close_session(key, window, cx),
            CommandCenterEvent::OpenAgents(key, id) => {
                // The window shows over its tab only.
                self.open_by_key(key, window, cx);
                if let SessionKey::Pane(pane) = key
                    && let Some(agent) = self.pane_agent(*pane, cx)
                {
                    agent.update(cx, |agent, cx| agent.open_agents(Some(id.clone()), cx));
                }
            }
            CommandCenterEvent::OpenBehind(key, message) => {
                self.open_behind(key, window, cx);
                self.sync_command_center(cx);
                if let Some((view, _)) = &self.command_center {
                    view.update(cx, |view, cx| match message {
                        Some(message) => view.send_opened(message, window, cx),
                        None => view.load_opened(window, cx),
                    });
                }
                cx.notify();
            }
            CommandCenterEvent::LoadAll => {
                let Some((view, _)) = &self.command_center else {
                    return;
                };
                let view = view.clone();
                for key in view.read(cx).to_load(cx) {
                    self.open_behind(&key, window, cx);
                }
                self.sync_command_center(cx);
                view.update(cx, |view, cx| view.load_all(window, cx));
                cx.notify();
            }
        }
    }

    /// The explorer, to pick the folder the first session goes to: it becomes a
    /// workspace, and nothing opens in it until something is sent.
    fn choose_first_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (dir, recent) = (self.active_cwd(cx), self.recent_folders(cx));
        let backend = crate::features::backend::saved();
        let view = cx.new(|cx| ExplorerView::new(dir, recent, backend, window, cx).picking());
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ExplorerEvent, window, cx| match event {
                ExplorerEvent::Pick(folder) => {
                    let space = this.workspace_at(folder.clone(), cx);
                    this.close_overlay(window, cx);
                    this.pick_space(space, window, cx);
                }
                ExplorerEvent::Close => this.close_overlay(window, cx),
                _ => {}
            },
        );
        self.show_overlay(Overlay::Explorer(view), subscription, window, cx);
    }

    /// The message that waits for a folder to be chosen, now that one was.
    pub(super) fn message_for_the_folder(&self, cx: &mut Context<Self>) -> Option<Message> {
        let (view, _) = self.command_center.as_ref()?;
        view.update(cx, |view, _| view.take_first_message())
    }

    /// A new session with its model picker open, in the workspace a new one
    /// goes to; with none, once its folder is chosen.
    pub(super) fn choose_model_in_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let view = view.clone();
        if self.ask_for_workspace(window, cx) {
            view.update(cx, |view, _| view.wait_to_choose_model());
            return;
        }
        let cwd = self.new_session_cwd(cx);
        let pane = self.new_agent_pane(cwd, None, None, true, window, cx);
        let session = self.pane_agent(pane, cx);
        let into = view.read(cx).new_session_in();
        let space = self
            .spaces
            .iter()
            .position(|space| Some(all_sessions::space_site(space).id.as_str()) == into);
        self.push_tab_in(space.unwrap_or(self.current), pane);
        self.reveal_pane(pane, window, cx);
        if let Some(session) = session {
            session.update(cx, |view, cx| view.choose_first_model(window, cx));
        }
    }

    /// Whether the model picker waited for the folder just chosen.
    pub(super) fn takes_model_choice(&self, cx: &mut Context<Self>) -> bool {
        let view = self.command_center.as_ref();
        view.is_some_and(|(view, _)| view.update(cx, |view, _| view.take_model_choice()))
    }

    /// What is picked in the panel or the explorer that just opened is for the
    /// Command center, until it closes ([`Self::no_folder_chosen`]).
    fn wait_for_pick(&self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, _| view.wait_for_pick());
        }
    }

    /// Whether what was just picked is for the Command center.
    pub(super) fn takes_pick(&self, cx: &mut Context<Self>) -> bool {
        let view = self.command_center.as_ref();
        view.is_some_and(|(view, _)| view.update(cx, |view, _| view.take_pick()))
    }

    /// Do what a row of the panel does without leaving the Command center,
    /// which talks to what it opens, or to a new session there. False for what
    /// it does as from anywhere.
    pub(super) fn pick(
        &mut self,
        action: &PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            PaletteAction::SwitchWorkspace(space) => self.pick_space(*space, window, cx),
            PaletteAction::CreateWorkspace { name } => {
                let root = self.active_cwd(cx);
                let space = self.add_workspace(Some(name.clone()), root, cx);
                self.pick_space(space, window, cx);
            }
            PaletteAction::OpenFolder(folder) => {
                let space = self.workspace_at(folder.clone(), cx);
                self.pick_space(space, window, cx);
            }
            PaletteAction::OpenExplorer => {
                self.open_explorer(window, cx);
                self.wait_for_pick(cx);
            }
            PaletteAction::SelectMachine(machine) => match not_connected(machine, cx) {
                Some(why) => self.not_picked(why, cx),
                None => self.pick_place(Some(machine.clone()), window, cx),
            },
            PaletteAction::OpenRemoteSession(at) => {
                match self.session_behind(&at.machine, &at.session, window, cx) {
                    Ok(pane) => self.pick_pane(pane, window, cx),
                    Err(why) => self.not_picked(why, cx),
                }
            }
            PaletteAction::NewRemoteSession(machine) => {
                let why = not_connected(machine, cx).or_else(|| {
                    let none = self.spaces.is_empty();
                    none.then(|| language::text(cx, "command_center.not_loaded.no_workspace"))
                });
                if let Some(why) = why {
                    self.not_picked(why, cx);
                } else {
                    self.open_remote_explorer(machine.clone(), None, window, cx);
                    self.wait_for_pick(cx);
                }
            }
            _ => return false,
        }
        true
    }

    /// The same of what the explorer that the panel led to opens here.
    pub(super) fn pick_in_explorer(
        &mut self,
        event: &ExplorerEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (kind, target) = match event {
            ExplorerEvent::OpenAgent(folder) => return self.pick_folder(folder, window, cx),
            ExplorerEvent::OpenTerminal(folder) => (PaneKind::Terminal, folder),
            ExplorerEvent::OpenFile(path) => (PaneKind::File, path),
            ExplorerEvent::ShowInTab(_) | ExplorerEvent::Pick(_) | ExplorerEvent::Close => return,
        };
        let Some(pane) = self.new_pane(kind, target.clone(), None, None, window, cx) else {
            return;
        };
        if let Some(why) = self.panes[&pane].refused(cx) {
            self.drop_pane(pane, cx);
            self.not_picked(why, cx);
            return;
        }
        let space = match kind {
            // A file goes in the shown workspace.
            PaneKind::File if !self.spaces.is_empty() => self.current,
            _ => self.workspace_at(self.panes[&pane].cwd.clone(), cx),
        };
        self.push_tab_in(space, pane);
        self.schedule_save(cx);
        if kind == PaneKind::Terminal {
            self.pick_space(space, window, cx);
        }
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, cx| {
                view.opened_behind(SessionKey::Pane(pane), cx)
            });
        }
        cx.notify();
    }

    /// "Open Gentle Shell in this folder", as the explorer does it: a
    /// workspace that has no agent yet gets one.
    fn pick_folder(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let root = workspaces::root_key(folder.to_path_buf());
        let space = workspaces::find_root(self.spaces.iter().map(|s| &s.root), &root);
        if let Some(space) = space
            && self.agent_tabs_in(&self.spaces[space]).contains(&true)
        {
            self.pick_space(space, window, cx);
            return;
        }
        let pane = self.new_agent_pane(folder.to_path_buf(), None, None, true, window, cx);
        if self
            .pane_agent(pane, cx)
            .is_some_and(|agent| agent.read(cx).stopped())
        {
            self.drop_pane(pane, cx);
            let why = language::text(cx, "command_center.not_opened.folder");
            self.not_picked(why, cx);
            return;
        }
        let space = self.workspace_at(root, cx);
        self.push_tab_in(space, pane);
        self.schedule_save(cx);
        self.pick_pane(pane, window, cx);
    }

    /// Start a session in `folder` on the machine whose key is `machine`, in a
    /// tab behind the Command center, which talks to it once it started unless
    /// the user chose somebody else meanwhile.
    pub(super) fn pick_folder_there(
        &mut self,
        machine: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let view = view.clone();
        let answer = match remote::start_there(machine, folder, None, cx) {
            Ok(answer) => answer,
            Err(why) => {
                // It may have dropped while the user chose the folder.
                match not_connected(machine, cx) {
                    Some(why) => self.not_picked(why, cx),
                    None => {
                        view.update(cx, |view, cx| view.not_opened_there(machine, Some(why), cx))
                    }
                }
                return;
            }
        };
        view.update(cx, |view, cx| view.opens_there(machine, cx));
        let wrote_to = view.read(cx).writes_to();
        let machine = machine.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let started = answer.recv().await;
            let _ = this.update_in(cx, |this, window, cx| {
                let session = match started {
                    Ok(Ok(session)) => session,
                    not => {
                        // With none the connection ended first.
                        let why = not.ok().and_then(Result::err);
                        view.update(cx, |view, cx| view.not_opened_there(&machine, why, cx));
                        return;
                    }
                };
                match this.session_behind(&machine, &session, window, cx) {
                    Ok(pane) if view.read(cx).writes_to() == wrote_to => {
                        this.pick_pane(pane, window, cx)
                    }
                    Ok(pane) => view.update(cx, |view, cx| {
                        view.opened_behind(SessionKey::Pane(pane), cx)
                    }),
                    Err(why) => {
                        view.update(cx, |view, cx| view.started_without_tab(&machine, &why, cx))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The pane of `session` of `machine`: the tab that has it, or a new one
    /// behind what is shown. Else why not.
    fn session_behind(
        &mut self,
        machine: &str,
        session: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<PaneId, String> {
        let Some(at) = all_sessions::session_ref(machine, session, cx) else {
            return Err(language::text(cx, "command_center.closed"));
        };
        if let Some(pane) = self.remote_session_pane(&at.machine, &at.session, cx) {
            return Ok(pane);
        }
        if let Some(why) = not_connected(&at.machine, cx) {
            return Err(why);
        }
        if !self.open_relay_session_behind(at.clone(), window, cx) {
            return Err(language::text(cx, "command_center.not_loaded.no_workspace"));
        }
        self.remote_session_pane(&at.machine, &at.session, cx)
            .ok_or_else(|| language::text(cx, "command_center.not_loaded.no_tab"))
    }

    /// The Command center talks to the agent of `pane`.
    fn pick_pane(&mut self, pane: PaneId, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_command_center(cx);
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, cx| {
                view.picked(&SessionKey::Pane(pane), window, cx)
            });
        }
        self.focus_picked(window, cx);
    }

    /// A new session of the Command center goes to the workspace `space`,
    /// which isn't shown for it.
    fn pick_space(&mut self, space: usize, window: &mut Window, cx: &mut Context<Self>) {
        let site = self.spaces.get(space).map(all_sessions::space_site);
        let site = site.filter(|_| space != self.current);
        self.pick_place(site.map(|site| site.id), window, cx);
    }

    fn pick_place(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_command_center(cx);
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, cx| view.picked_place(id, cx));
        }
        self.focus_picked(window, cx);
    }

    /// The keyboard goes to the message, unless the user left meanwhile.
    fn focus_picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.is_some() {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    /// Nothing was opened, and `why`: the Command center says so, as it was.
    fn not_picked(&self, why: String, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, cx| view.refused(why, cx));
        }
    }

    /// The panel or the explorer goes: nothing more is picked in it, and the
    /// message that waited for its folder stays.
    pub(super) fn no_folder_chosen(&self, cx: &mut Context<Self>) {
        if let Some((view, _)) = &self.command_center {
            view.update(cx, |view, cx| view.no_folder(cx));
        }
    }

    /// Send `message` to a new session of the workspace `space`, in a tab that
    /// waits behind the Command center. With no workspace it waits for the
    /// folder the explorer asks for.
    pub(super) fn start_with(
        &mut self,
        message: &Message,
        space: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let view = view.clone();
        if self.ask_for_workspace(window, cx) {
            view.update(cx, |view, cx| {
                view.wait_for_folder(message);
                if !matches!(self.overlay, Some((Overlay::Explorer(_), _))) {
                    view.no_folder(cx);
                }
            });
            return;
        }
        let site = all_sessions::space_site(&self.spaces[space]).id;
        let root = self.spaces[space].root.clone();
        let pane = self.new_agent_pane(root, None, None, false, window, cx);
        let Some(agent) = self.pane_agent(pane, cx) else {
            return;
        };
        let taken = agent.update(cx, |agent, cx| {
            agent.send_message(message.clone(), window, cx)
        });
        if let Err(why) = taken {
            self.drop_pane(pane, cx);
            view.update(cx, |view, cx| view.not_started(why, cx));
            return;
        }
        self.push_tab_in(space, pane);
        self.schedule_save(cx);
        view.update(cx, |view, cx| {
            let key = SessionKey::Pane(pane);
            view.sent_to_new(key, &agent, message, (&site, None), window, cx)
        });
        cx.notify();
    }

    /// A new session of the workspace `space`, which starts with `prompt`, in
    /// a tab that waits behind the Command center.
    pub(super) fn open_session_behind(
        &mut self,
        space: usize,
        prompt: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.spaces[space].root.clone();
        let pane = self.new_agent_pane(root, prompt, None, true, window, cx);
        self.push_tab_in(space, pane);
        self.schedule_save(cx);
        cx.notify();
    }

    /// `message`, for a new session on the machine whose key is `machine`,
    /// waits for the folder there that the explorer asks for, as the machine's
    /// **+** in the sidebar does.
    fn ask_for_folder_there(
        &mut self,
        machine: &str,
        message: &Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let view = view.clone();
        // Its tab goes in one.
        if self.spaces.is_empty() {
            let why = language::text(cx, "command_center.refused.no_workspace");
            view.update(cx, |view, cx| view.refused(why, cx));
            return;
        }
        self.open_remote_explorer(machine.to_owned(), None, window, cx);
        view.update(cx, |view, cx| {
            view.wait_for_folder(message);
            if !matches!(self.overlay, Some((Overlay::Explorer(_), _))) {
                view.no_folder(cx);
            }
        });
    }

    /// Send `message` to a new session in `folder` on the machine whose key is
    /// `machine`, once it started there, in a tab behind the Command center.
    pub(super) fn start_there(
        &mut self,
        machine: &str,
        folder: &str,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let view = view.clone();
        let answer = match remote::start_there(machine, folder, None, cx) {
            Ok(answer) => answer,
            Err(why) => {
                view.update(cx, |view, cx| {
                    // It dropped while the user chose the folder.
                    if why == remote::NOT_CONNECTED {
                        view.refused(language::text(cx, "command_center.refused.away"), cx);
                    } else {
                        view.not_started_there(machine, message, Some(why), window, cx)
                    }
                });
                return;
            }
        };
        view.update(cx, |view, cx| view.starts_there(machine, &message, cx));
        let machine = machine.to_owned();
        cx.spawn_in(window, async move |this, cx| {
            let started = answer.recv().await;
            let _ = this.update_in(cx, |this, window, cx| {
                let session = match started {
                    Ok(Ok(session)) => session,
                    not => {
                        // With none the connection ended first.
                        let why = not.ok().and_then(Result::err);
                        view.update(cx, |view, cx| {
                            view.not_started_there(&machine, message, why, window, cx)
                        });
                        cx.notify();
                        return;
                    }
                };
                let given = this.give_to_new(&machine, &session, &message, window, cx);
                view.update(cx, |view, cx| match given {
                    Ok((pane, agent)) => {
                        let key = SessionKey::Pane(pane);
                        let there = ("", Some(machine.as_str()));
                        view.sent_to_new(key, &agent, &message, there, window, cx)
                    }
                    Err(not) => view.started_without(&machine, message, not, window, cx),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// Give `message` to `session`, which `machine` just started, in its tab: the
    /// one the user opened meanwhile, or a new one behind what is shown. Else
    /// why not, and that tab, if it has one.
    fn give_to_new(
        &mut self,
        machine: &str,
        session: &str,
        message: &Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(PaneId, Entity<SessionView>), (String, Option<SessionKey>)> {
        let refused = |why: &'static str, cx: &App| (language::text(cx, why), None);
        let Some(at) = all_sessions::session_ref(machine, session, cx) else {
            return Err(refused("command_center.closed", cx));
        };
        if self.remote_session_pane(machine, session, cx).is_none() {
            self.open_relay_session_behind(at, window, cx);
        }
        let pane = self.remote_session_pane(machine, session, cx);
        let agent = pane.and_then(|pane| Some((pane, self.pane_agent(pane, cx)?)));
        let Some((pane, agent)) = agent else {
            return Err(refused("command_center.refused.no_workspace", cx));
        };
        let taken = agent.update(cx, |agent, cx| {
            agent.send_message(message.clone(), window, cx)
        });
        match taken {
            Ok(_) => Ok((pane, agent)),
            Err(why) => {
                let why = command_center::refusal(why, cx);
                Err((why, Some(SessionKey::Pane(pane))))
            }
        }
    }

    /// Tell the screen which sessions there are.
    pub(super) fn sync_command_center(&self, cx: &mut Context<Self>) {
        let Some((view, _)) = &self.command_center else {
            return;
        };
        let (sessions, spaces) = self.all_sessions(cx);
        let agents = sessions.iter().filter_map(|entry| match entry.key {
            SessionKey::Pane(id) => Some((entry.key.clone(), self.pane_agent(id, cx)?.downgrade())),
            _ => None,
        });
        let agents = agents.collect();
        let tabs = self.spaces.iter().flat_map(|space| &space.tabs);
        let unbuilt = tabs.filter_map(|tab| match &tab.state {
            TabState::Unbuilt(saved) => Some((tab.id, saved.layout.leaves())),
            TabState::Built { .. } => None,
        });
        let shared_tabs = unbuilt.clone().filter(|(_, panes)| panes.len() > 1);
        let shared_tabs = shared_tabs.map(|(tab, _)| tab).collect();
        let served = unbuilt.flat_map(|(tab, panes)| {
            let panes = panes.into_iter().enumerate();
            panes.filter_map(move |(leaf, pane)| {
                Some((SessionKey::Saved { tab, leaf }, pane.served?))
            })
        });
        let served = served.collect();
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        let names = machines.iter().filter(|machine| machine.is_this_computer());
        let names: Vec<_> = names.map(|m| m.saved.fingerprint.clone()).collect();
        // The one name this computer's sessions go by now, and those that have
        // a tab by the one it was opened with.
        let mut now = Vec::new();
        // The tabs that gave way to what another address lists.
        let mut gone = Vec::new();
        for entry in sessions.iter().filter(|_| names.len() > 1) {
            let at = match &entry.key {
                SessionKey::Detached { machine, session } => {
                    let tabs = self.panes.iter().filter(|(_, pane)| {
                        let agent = pane.session.as_ref().map(|agent| agent.read(cx));
                        agent.is_some_and(|agent| {
                            let at = agent.remote_session();
                            let at = at.filter(|at| names.contains(&at.machine));
                            let at = at.map(|at| at.session.as_str());
                            agent.served().or(at) == Some(session)
                        })
                    });
                    let ours = names.contains(machine);
                    let tabs = tabs.filter(|_| ours).map(|(id, _)| SessionKey::Pane(*id));
                    gone.extend(tabs.map(|tab| (tab, entry.key.clone())));
                    Some((machine.clone(), session.clone()))
                }
                SessionKey::Pane(id) => self.pane_agent(*id, cx).and_then(|agent| {
                    let agent = agent.read(cx);
                    let served = agent
                        .served()
                        .map(|id| (THIS_MACHINE.to_owned(), id.to_owned()));
                    let at = agent.remote_session();
                    served.or(at.map(|at| (at.machine.clone(), at.session.clone())))
                }),
                SessionKey::Saved { .. } => None,
            };
            now.extend(at.filter(|(machine, _)| names.contains(machine)));
        }
        let others = machines.iter().filter(|m| !m.is_this_computer());
        let mut others: Vec<_> = others.map(all_sessions::machine_site).collect();
        tell_sites_apart(others.iter_mut().collect());
        view.update(cx, |view, cx| {
            for (tab, session) in gone {
                view.rekey(&tab, session, cx);
            }
            for (machine, session) in now {
                let by = |machine: &String| SessionKey::Detached {
                    machine: machine.clone(),
                    session: session.clone(),
                };
                for name in names.iter().filter(|name| **name != machine) {
                    view.rekey(&by(name), by(&machine), cx);
                }
            }
            view.shared_tabs = shared_tabs;
            let spaces = (spaces, self.current);
            view.sync(sessions, agents, served, spaces, others, cx)
        });
    }

    pub(super) fn render_command_center(&self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_command_center(cx);
        let view = self.command_center.as_ref().map(|(view, _)| view.clone());
        // The welcome asks for the folder in its box.
        let welcomes = view
            .as_ref()
            .is_some_and(|it| it.read(cx).draws_welcome(cx));
        v_flex()
            .size_full()
            .min_w_0()
            .children(view.map(|view| div().flex_1().min_h_0().min_w_0().child(view)))
            .when(self.spaces.is_empty() && !welcomes, |screen| {
                screen.child(self.no_workspace(cx).flex_none().pb_4())
            })
            .into_any_element()
    }

    /// Go back from the Command center to the tab it was on.
    pub(super) fn leave_command_center(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.home.take().is_some() {
            let active = self.space().map_or(0, |space| space.active);
            self.activate(active, window, cx);
        }
    }

    /// Whether the Command center hides a tool last asked for at `asked`:
    /// those open when it came on screen, not one asked for there. Hiding
    /// closes nothing: the tool is back with the tabs.
    pub(super) fn home_hides(&self, asked: Option<Instant>) -> bool {
        self.home.is_some_and(|since| asked <= Some(since))
    }

    pub(super) fn home_hides_devices(&self, cx: &App) -> bool {
        self.home_hides(Some(self.devices.read(cx).requested_at()))
    }

    /// Whether the right tool is on, and the Command center doesn't hide it.
    pub(super) fn right_tool_on(&self) -> bool {
        self.sidebar_visible && !self.home_hides(self.files_sidebar_motion.requested_at)
    }

    /// The devices button: hides the panel, or shows it, also when only the
    /// Command center hides it.
    pub(super) fn toggle_devices(&mut self, cx: &mut Context<Self>) {
        let hidden = self.home_hides_devices(cx);
        self.devices.update(cx, |panel, cx| {
            if hidden {
                panel.show(cx)
            } else {
                panel.toggle(cx)
            }
        });
    }

    /// The way back to the Command center, above the workspaces, with how
    /// many sessions need the user.
    pub(super) fn command_center_entry(
        &self,
        entry: Entry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // One selection: a machine chosen while it shows is it.
        let shown = self.home.is_some() && self.selected_machine.is_none();
        let needs_you = self.sessions_needing_you(cx);
        let name = language::text(cx, "command_center.name");
        let label = if needs_you > 0 {
            format!("{name} · {}", command_center::needs_you_text(needs_you, cx))
        } else {
            name.clone()
        };
        let tip = ui::with_action_keys(&label, &ShowCommandCenter, None, cx);
        let named = match entry {
            Entry::Row => true,
            Entry::Tile { .. } => false,
            Entry::Title { named } => named,
        };
        h_flex()
            .id("command-center-entry")
            .debug_selector(|| "command-center-entry".into())
            .role(Role::Button)
            .aria_label(label)
            .aria_toggled(shown.into())
            .flex_none()
            .rounded_md()
            .cursor_pointer()
            .map(|d| match entry {
                Entry::Row => d
                    .mx_2()
                    .mb_1p5()
                    .h(rems(sidebars::parts::ROW / 16.))
                    .px_2()
                    .gap_1p5()
                    .text_xs(),
                // Every tile of the rail has a background: the border says
                // which one is selected, as on the workspaces'.
                Entry::Tile { width } => d
                    .w(rems(width / 16.))
                    .h(rems(width / 16.))
                    .gap_px()
                    .justify_center()
                    .text_xs()
                    .border_1()
                    .border_color(if shown {
                        ui::petal()
                    } else {
                        gpui_kit::transparent_black()
                    }),
                // Keep clicks from turning into window drags (see the
                // workspace chip).
                Entry::Title { .. } => d
                    .h(rems(TITLE_ITEM / 16.))
                    .px_2()
                    .gap(rems(7. / 16.))
                    .text_size(rems(12.5 / 16.))
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            })
            .when(shown, |d| d.bg(ui::raised()))
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .on_click(cx.listener(|this, _, window, cx| this.show_command_center(window, cx)))
            .child(Icon::new(IconName::Radar).xsmall().text_color(if shown {
                ui::petal()
            } else {
                ui::muted()
            }))
            .when(named, |d| {
                d.child(
                    div()
                        .min_w_0()
                        .when(entry == Entry::Row, |d| d.flex_1())
                        .truncate()
                        .text_color(ui::fg())
                        .child(name),
                )
            })
            .when(needs_you > 0, |d| {
                d.child(
                    div()
                        .debug_selector(|| "command-center-count".into())
                        .flex_none()
                        .text_xs()
                        .font_family(ui::mono())
                        .text_color(ui::warning())
                        .child(needs_you.to_string()),
                )
            })
            .test_support()
    }
}

#[cfg(all(test, unix))]
mod screen_tests;

#[cfg(test)]
pub(super) mod tests {
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use gentle_core::workspace_commands::TabKind;
    use gentle_core::workspaces::LastTabClose;
    use gpui_kit::{
        App, AppContext as _, Context, Entity, Modifiers, TestAppContext, VisualTestContext,
        Window, px, size,
    };

    use super::super::last_tab::Choice;
    use super::super::view::tests::{isolated, workspace_window};
    use super::super::{
        CloseTab, Invisible, NewAgentPane, NewTab, NewTerminalPane, NextTab, NextWorkspace,
        OpenTerminalAt, Overlay, PaletteAction, PaneFactories, PaneItem, PaneKind, SessionView,
        SplitRight, Tab, TabLayout, TabState, Workspace,
    };
    use crate::features::remote::{self, MachineState, OpenSession, SessionRef};
    use crate::features::session::InertTestBackend;
    use crate::features::sessions::SessionsEvent;
    use crate::features::workspaces::{SavedPane, SavedTab};
    use crate::platform::instance::OpenRequest;
    use crate::shared::pane::PaneTree;

    pub(in super::super) fn saved_agent(id: usize) -> Tab {
        Tab {
            id,
            pinned: false,
            state: TabState::Unbuilt(SavedTab {
                stamps: Default::default(),
                layout: PaneTree::Leaf(SavedPane {
                    kind: PaneKind::Agent,
                    cwd: std::env::temp_dir(),
                    path: None,
                    session: None,
                    title: None,
                    served: None,
                    agent: None,
                }),
                pinned: false,
                focused: 0,
            }),
        }
    }

    /// Change the saved pane of tab `id`, not built yet.
    pub(in super::super) fn change_saved(
        ws: &mut Workspace,
        id: usize,
        change: impl FnOnce(&mut SavedPane),
    ) {
        let mut tabs = ws.spaces.iter_mut().flat_map(|space| &mut space.tabs);
        let tab = tabs.find(|tab| tab.id == id).unwrap();
        if let TabState::Unbuilt(saved) = &mut tab.state
            && let PaneTree::Leaf(pane) = &mut saved.layout
        {
            change(pane);
        }
    }

    /// Workspace A with saved agent tabs 11 and 12, B with 21; none built.
    /// The counter says how many agents started.
    pub(in super::super) fn restored(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext, Rc<Cell<usize>>) {
        let (workspace, mut cx) = workspace_window(cx);
        let started = Rc::new(Cell::new(0));
        let counter = started.clone();
        cx.update(|window, cx| {
            cx.set_reduce_motion(true);
            cx.set_global(InertTestBackend(counter));
            crate::app::bind_keys(cx);
            window.activate_window();
            workspace.update(cx, |ws, cx| {
                // The test window's profile and layout disagree until chosen.
                ws.set_tab_layout(TabLayout::Vertical, cx);
                ws.next_id = 100;
                ws.spaces[0].tabs = [11, 12].map(saved_agent).into();
                ws.spaces[0].active = 1;
                ws.spaces[1].tabs = vec![saved_agent(21)];
            });
        });
        (workspace, cx, started)
    }

    /// `session`'s agent asks the user something.
    fn asks(session: &Entity<SessionView>, window: &mut Window, cx: &mut Context<Workspace>) {
        let question = pi_rpc::UiRequest {
            id: "q".into(),
            timeout: None,
            method: pi_rpc::UiMethod::Confirm {
                title: "Push?".into(),
                message: "To main".into(),
            },
        };
        session.update(cx, |session, cx| {
            session.handle_batch([pi_rpc::Incoming::Ui(question)], window, cx)
        });
    }

    /// Terminals that run nothing.
    fn fake_terminals(cx: &mut VisualTestContext) {
        cx.update(|_, cx| {
            cx.set_global(PaneFactories {
                terminal: Some(Rc::new(|_, _, cx| PaneItem {
                    kind: PaneKind::Terminal,
                    view: cx.new(|_| Invisible).into(),
                    focus: cx.focus_handle(),
                    title: Rc::new(|_| "Terminal".into()),
                    unsaved: None,
                })),
                ..Default::default()
            })
        });
    }

    /// The accessibility tree, whole, as text.
    pub(in super::super) fn heard(cx: &mut VisualTestContext) -> String {
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        cx.update(|window, _| window.debug_a11y_tree_json())
            .expect("an accessibility tree")
    }

    /// [`restored`] as a launch without arguments leaves it.
    pub(in super::super) fn launched(
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext, Rc<Cell<usize>>) {
        let (workspace, mut cx, started) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_launch(None, None, window, cx)
        });
        (workspace, cx, started)
    }

    pub(in super::super) fn act<R>(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let result = cx.update(|window, cx| workspace.update(cx, |ws, cx| change(ws, window, cx)));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        result
    }

    pub(in super::super) fn at_home(
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> bool {
        let state = workspace.read_with(cx, |ws, _| ws.home.is_some());
        assert_eq!(
            state,
            cx.debug_bounds("command-center").is_some(),
            "drawn exactly while it is the home"
        );
        state
    }

    /// The accessible nodes whose id holds `id`.
    pub(in super::super) fn nodes(id: &str, cx: &mut VisualTestContext) -> Vec<serde_json::Value> {
        cx.simulate_accessibility_activation();
        cx.run_until_parked();
        let tree: serde_json::Value = cx
            .update(|window, _| window.debug_a11y_tree_json())
            .and_then(|json| serde_json::from_str(&json).ok())
            .expect("an accessibility tree");
        let named = |node: &&serde_json::Value| {
            node["element_id"]
                .as_str()
                .is_some_and(|name| name.contains(id))
        };
        let nodes = tree["nodes"].as_object().expect("nodes");
        nodes.values().filter(named).cloned().collect()
    }

    /// The entry as a screen reader hears it: its name, and whether it is on.
    pub(in super::super) fn entry(cx: &mut VisualTestContext) -> (String, bool) {
        let found = nodes("command-center-entry", cx);
        assert_eq!(found.len(), 1, "one entry");
        let aria = &found[0]["aria"];
        assert_eq!(aria["role"], "Button");
        (
            aria["label"].as_str().unwrap_or_default().to_owned(),
            aria["toggled"].as_str() == Some("True"),
        )
    }

    /// S1, S8: a launch shows the Command center instead of the last tab.
    /// The tabs come back unbuilt and no agent starts until one is opened.
    #[gpui::test]
    fn a_launch_shows_the_command_center_and_starts_no_agent(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0, "no agent starts");
        workspace.read_with(&cx, |ws, cx| {
            assert!(ws.tab().is_none(), "no tab is shown");
            assert!(ws.panes.is_empty(), "no tab is built");
            assert_eq!(ws.spaces[0].tabs.len(), 2);
            // Not a tab, and not saved: what is saved is what was.
            let saved = ws.snapshot(cx);
            assert_eq!(saved.current, 0);
            assert_eq!(saved.workspaces[0].tabs.len(), 2);
            assert_eq!(saved.workspaces[0].active_tab, 1);
        });
        // The screens it opens start nothing either.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_palette(crate::features::palette::Category::All, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_overlay(window, cx)
        });
        assert!(at_home(&workspace, &mut cx), "closing a screen comes back");
        assert_eq!(started.get(), 0);
        assert!(workspace.read_with(&cx, |ws, _| ws.panes.is_empty()));

        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(1, window, cx)
        });
        assert!(!at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 1, "opening one starts it");
    }

    /// S1: a folder or a prompt on the command line opens directly.
    #[gpui::test]
    fn a_folder_or_a_prompt_on_the_command_line_opens_directly(cx: &mut TestAppContext) {
        for (folder, prompt) in [
            (Some(std::env::temp_dir()), None),
            (None, Some("hello".to_owned())),
        ] {
            let (workspace, mut cx, started) = restored(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.show_launch(folder, prompt, window, cx)
            });
            assert!(!at_home(&workspace, &mut cx));
            assert!(workspace.read_with(&cx, |ws, _| ws.focused_pane().is_some()));
            assert_eq!(started.get(), 1);
        }
    }

    /// S1: the first run shows the welcome screen, over the Command center.
    #[gpui::test]
    fn the_welcome_screen_comes_before_the_command_center(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::command_center::tests::the_welcome_screen_comes_before_the_command_center",
        ) {
            return;
        }
        cx.executor().allow_parking();
        let (_, mut cx) = workspace_window(cx);
        let workspace = cx.update(|window, cx| {
            cx.set_global(InertTestBackend(Default::default()));
            cx.new(|cx| Workspace::new(None, None, None, window, cx))
        });
        workspace.read_with(&cx, |ws, _| {
            assert!(matches!(ws.overlay, Some((Overlay::Welcome(_), _))));
        });
        // Its end leaves the Command center, with no folder asked for over it.
        cx.update(|_, cx| {
            let Some((Overlay::Welcome(view), _)) = &workspace.read(cx).overlay else {
                panic!("no welcome screen");
            };
            view.clone().update(cx, |_, cx| {
                cx.emit(crate::features::welcome::WelcomeEvent::Close)
            });
        });
        cx.run_until_parked();
        workspace.read_with(&cx, |ws, _| {
            assert!(ws.spaces.is_empty());
            assert!(ws.overlay.is_none());
            assert!(ws.home.is_some());
        });
    }

    /// S1: opening any session, tab, workspace or pane leaves it.
    #[gpui::test]
    fn every_way_of_opening_something_leaves_the_command_center(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::command_center::tests::every_way_of_opening_something_leaves_the_command_center",
        ) {
            return;
        }
        type Open = Box<dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>)>;
        fn gsd(
            ws: &mut Workspace,
            kind: TabKind,
            window: &mut Window,
            cx: &mut Context<Workspace>,
        ) {
            let root = dunce::canonicalize(ws.root()).unwrap();
            let command = gentle_core::workspace_commands::Command::OpenTab {
                root,
                kind,
                by_agent: false,
            };
            ws.workspace_command(command, window, cx).unwrap();
        }
        /// A conversation the agent saved in `folder`.
        fn save_conversation(folder: &std::path::Path) {
            let project = gentle_core::sessions::ProjectCwds::new(
                folder,
                &gentle_core::backend::Backend::Local,
            );
            let name = project.dir_names().first().unwrap().clone();
            let dir = pi_rpc::resolve_homes().agent.join("sessions").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let header = serde_json::json!({
                "type": "session", "version": 3, "id": "s1",
                "timestamp": "2026-01-01T00:00:00.000Z", "cwd": folder,
            });
            let said = serde_json::json!({
                "type": "message", "id": "u1", "parentId": null,
                "timestamp": "2026-01-01T00:00:01.000Z",
                "message": {"role": "user", "content": [{"type": "text", "text": "hi"}],
                    "timestamp": 1_767_225_601_000_i64},
            });
            std::fs::write(
                dir.join("2026-01-01T00-00-00-000Z_s1.jsonl"),
                format!("{header}\n{said}\n"),
            )
            .unwrap();
        }
        let request = |folder: Option<PathBuf>, prompt: Option<&str>| OpenRequest {
            folder,
            prompt: prompt.map(str::to_owned),
            ..Default::default()
        };
        let routes: Vec<(&str, Open)> = vec![
            (
                "the tab it was on",
                Box::new(|ws, window, cx| ws.activate(1, window, cx)),
            ),
            (
                "a tab's number",
                Box::new(|ws, window, cx| ws.activate_drawn(0, window, cx)),
            ),
            (
                "the next tab",
                Box::new(|ws, window, cx| ws.on_next_tab(&NextTab, window, cx)),
            ),
            (
                "the next agent",
                Box::new(|ws, window, cx| ws.step_agent(true, window, cx)),
            ),
            (
                "a tab in the palette",
                Box::new(|ws, window, cx| ws.go_to_tab(21, window, cx)),
            ),
            (
                "a new tab",
                Box::new(|ws, window, cx| ws.on_new_tab(&NewTab, window, cx)),
            ),
            (
                "the shown workspace's row",
                Box::new(|ws, window, cx| ws.select_workspace(0, window, cx)),
            ),
            (
                "another workspace's row",
                Box::new(|ws, window, cx| ws.select_workspace(1, window, cx)),
            ),
            (
                "a workspace's number",
                Box::new(|ws, window, cx| ws.go_to_workspace(1, window, cx)),
            ),
            (
                "the next workspace",
                Box::new(|ws, window, cx| ws.step_workspace(true, window, cx)),
            ),
            (
                "text for the composer",
                Box::new(|ws, window, cx| assert!(ws.insert_into_composer("hi", window, cx))),
            ),
            (
                "a folder from a later launch",
                Box::new(move |ws, window, cx| {
                    ws.open_request(request(Some(std::env::temp_dir()), None), window, cx)
                }),
            ),
            (
                "a prompt from a later launch",
                Box::new(move |ws, window, cx| {
                    ws.open_request(request(None, Some("hi")), window, cx)
                }),
            ),
            (
                "gsd workspace switch",
                Box::new(|ws, window, cx| {
                    let name = "A".into();
                    ws.workspace_command(
                        gentle_core::workspace_commands::Command::Switch { name },
                        window,
                        cx,
                    )
                    .unwrap();
                }),
            ),
            (
                "a split (⌘D)",
                Box::new(|ws, window, cx| ws.on_split_right(&SplitRight, window, cx)),
            ),
            (
                "gsd t",
                Box::new(|ws, window, cx| gsd(ws, TabKind::Terminal, window, cx)),
            ),
            (
                "gsd a",
                Box::new(|ws, window, cx| gsd(ws, TabKind::Agent, window, cx)),
            ),
            (
                "a closed tab reopened",
                Box::new(|ws, window, cx| {
                    ws.close_tab_by_id(12, window, cx);
                    assert!(ws.home.is_some());
                    ws.reopen_closed(window, cx);
                }),
            ),
            (
                "the last session continued",
                Box::new(|ws, window, cx| ws.continue_last_session(window, cx)),
            ),
            (
                "a session on a machine",
                Box::new(|ws, window, cx| {
                    let at = SessionRef {
                        machine: "SHA256:box".into(),
                        machine_name: "box".into(),
                        session: "s1".into(),
                        title: "far".into(),
                    };
                    ws.on_open_remote_session(&OpenSession(at), window, cx)
                }),
            ),
            (
                "a guarded create",
                Box::new(|ws, window, cx| {
                    ws.save_workspace_selection(0, false, window, cx).unwrap()
                }),
            ),
        ];
        save_conversation(&std::env::temp_dir());
        for (what, open) in routes {
            let (workspace, mut cx, _) = launched(cx);
            fake_terminals(&mut cx);
            assert!(at_home(&workspace, &mut cx), "{what}");
            act(&workspace, &mut cx, |ws, window, cx| open(ws, window, cx));
            assert!(!at_home(&workspace, &mut cx), "{what} leaves it");
            assert!(
                workspace.read_with(&cx, |ws, _| ws.tab().is_some()),
                "{what} shows a tab"
            );
        }

        // A notice's click, a deep link or a sidebar row: a pane, wherever it is.
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let pane = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.reveal_pane(pane, window, cx)
        });
        assert!(!at_home(&workspace, &mut cx));
        assert_eq!(
            workspace.read_with(&cx, |ws, _| ws.focused_pane()),
            Some(pane)
        );
    }

    /// Whether the keyboard is on the Command center's field.
    fn keyboard_there(ws: &Workspace, window: &Window, cx: &App) -> bool {
        let screen = ws.command_center.as_ref();
        screen.is_some_and(|(view, _)| view.read(cx).writing(window, cx))
    }

    /// S1: the keyboard is on the Command center: the hidden pane has no
    /// focus, and the shortcuts that act on a tab or pane don't reach it.
    #[gpui::test]
    fn the_hidden_pane_gets_no_keys(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let pane = workspace.read_with(&cx, |ws, _| ws.focused_pane().unwrap());
        let focused = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace.read(cx).panes[&pane]
                    .item
                    .focus
                    .contains_focused(window, cx)
            })
        };
        assert!(focused(&mut cx), "the shown pane has the keyboard");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.on_toggle_pane_mode(&super::super::TogglePaneMode, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        cx.update(|window, cx| {
            let ws = workspace.read(cx);
            assert!(!ws.pane_mode, "pane mode ends");
            assert!(keyboard_there(ws, window, cx));
        });
        assert!(!focused(&mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.on_close_tab(&CloseTab, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.run_palette_action(PaletteAction::ClosePane, window, cx)
        });
        assert_eq!(workspace.read_with(&cx, |ws, _| ws.spaces[0].tabs.len()), 2);
        assert!(at_home(&workspace, &mut cx), "it cannot be closed");
    }

    /// Closing is not opening: it stays on screen and starts no agent.
    #[gpui::test]
    fn closing_a_tab_or_a_workspace_keeps_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_tab_by_id(12, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.spaces[0].tabs.len(), 1));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.delete_workspace(0, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        workspace.read_with(&cx, |ws, _| {
            assert_eq!(ws.spaces.len(), 1);
            assert_eq!(ws.spaces[ws.current].name, "B");
        });
        // Its only workspace's last tab: the workspace stays, empty.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_tab_by_id(21, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
    }

    /// A session an agent opens (`gsd` run by it) joins the list, and the user
    /// stays with what they were writing. One the user opens shows its tab, as
    /// [`every_way_of_opening_something_leaves_the_command_center`] has it.
    #[gpui::test]
    fn a_session_an_agent_opens_stays_in_the_command_center(cx: &mut TestAppContext) {
        use gentle_core::workspace_commands::{Command, Output, TabKind};
        let new_folder = dunce::canonicalize(env!("CARGO_MANIFEST_DIR")).unwrap();
        let (workspace, mut cx, started) = launched(cx);
        fake_terminals(&mut cx);
        let spaces = |ws: &Workspace, _: &App| {
            let spaces = ws.spaces.iter();
            let tabs: Vec<_> = spaces.map(|it| (it.root.clone(), it.tabs.len())).collect();
            (ws.current, tabs)
        };
        let keyboard = |cx: &mut VisualTestContext| cx.update(|window, cx| window.focused(cx));
        let (shown, before) = workspace.read_with(&cx, spaces);
        let listed = nodes("command-center-card", &mut cx).len();
        let typing = keyboard(&mut cx);
        let known = before[1].0.clone();

        // A prompt for a workspace that isn't the shown one, and for a folder
        // that has none yet.
        for (at, folder) in [known, new_folder.clone()].into_iter().enumerate() {
            let request = OpenRequest {
                folder: Some(folder.clone()),
                prompt: Some("hi".into()),
                by_agent: true,
                ..Default::default()
            };
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.open_request(request, window, cx)
            });
            assert!(at_home(&workspace, &mut cx), "{folder:?}");
            let (current, tabs) = workspace.read_with(&cx, spaces);
            assert_eq!(current, shown, "the workspace behind it stays");
            assert_eq!(keyboard(&mut cx), typing, "and so does the keyboard");
            let cards = nodes("command-center-card", &mut cx).len();
            assert_eq!(cards, listed + at + 1, "its card is there");
            assert_eq!(started.get(), at + 1, "its agent starts at once");
            let place = tabs.iter().find(|(root, _)| *root == folder);
            let had = before.iter().find(|(root, _)| *root == folder);
            assert_eq!(place.unwrap().1, had.map_or(0, |it| it.1) + 1, "{folder:?}");
        }

        // `gsd a`, with no prompt.
        let command = Command::OpenTab {
            kind: TabKind::Agent,
            root: new_folder,
            by_agent: true,
        };
        let reply = act(&workspace, &mut cx, |ws, window, cx| {
            ws.workspace_command(command, window, cx)
        });
        assert!(matches!(reply, Ok(Output::Message(_))), "{reply:?}");
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(workspace.read_with(&cx, spaces).0, shown);
        let cards = nodes("command-center-card", &mut cx).len();
        assert_eq!((cards, started.get()), (listed + 3, 3));

        // Only a folder: its workspace is there, with no session.
        let folder = env!("CARGO_MANIFEST_DIR").to_owned() + "/src";
        let folder = dunce::canonicalize(folder).unwrap();
        let request = OpenRequest {
            folder: Some(folder.clone()),
            by_agent: true,
            ..Default::default()
        };
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_request(request, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        let (current, tabs) = workspace.read_with(&cx, spaces);
        assert_eq!((current, started.get()), (shown, 3));
        assert_eq!(tabs.last(), Some(&(folder, 0)));

        // Away from it, what an agent opens shows its tab, as before.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let request = OpenRequest {
            prompt: Some("hi".into()),
            by_agent: true,
            ..Default::default()
        };
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_request(request, window, cx)
        });
        workspace.read_with(&cx, |ws, _| {
            let space = ws.space().unwrap();
            assert_eq!(space.active, space.tabs.len() - 1);
        });
    }

    /// S1: with no workspace the screen still offers to open a folder, and
    /// opens none by itself: under the box, or in the box of the welcome.
    #[gpui::test]
    fn without_a_workspace_it_offers_to_open_a_folder(cx: &mut TestAppContext) {
        for (known, under, inside) in [(true, 0, 1), (false, 1, 0)] {
            let (workspace, mut cx) = workspace_window(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                cx.set_reduce_motion(true);
                if !known {
                    remote::load(None, None, false, cx);
                    remote::set_this_machine(MachineState::Connecting, cx);
                }
                ws.spaces.clear();
                ws.show_launch(None, None, window, cx);
                assert!(ws.overlay.is_none());
            });
            assert!(at_home(&workspace, &mut cx));
            assert_eq!(nodes("empty-open-folder", &mut cx).len(), under);
            let asks = nodes("command-center-target", &mut cx).into_iter();
            let asks = asks.filter(|it| it["aria"]["label"] == "in a folder you choose");
            assert_eq!(asks.count(), inside);
        }
    }

    /// S1: the count is of every workspace's sessions, and the entry says it.
    #[gpui::test]
    fn the_entry_counts_the_sessions_that_need_you_in_every_workspace(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        assert_eq!(entry(&mut cx), ("Command center".to_owned(), true));
        for tab in [11, 12, 21] {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.go_to_tab(tab, window, cx)
            });
        }
        let mut ask = |count: usize| {
            act(&workspace, &mut cx, |ws, window, cx| {
                let sessions = ws.sessions().into_iter();
                let quiet = sessions.filter(|s| s.read(cx).question().is_none());
                let asked = ws.sessions_needing_you(cx);
                for session in quiet.take(count - asked).collect::<Vec<_>>() {
                    asks(&session, window, cx);
                }
            });
            assert_eq!(
                workspace.read_with(&cx, |ws, cx| ws.sessions_needing_you(cx)),
                count
            );
            entry(&mut cx)
        };
        assert_eq!(ask(0), ("Command center".to_owned(), false));
        assert_eq!(
            ask(1),
            ("Command center · 1 session needs you".to_owned(), false)
        );
        assert_eq!(
            ask(3),
            ("Command center · 3 sessions need you".to_owned(), false)
        );
    }

    /// S1: the entry is there, whole, in the three presentations at every
    /// width and interface size; a click goes back, and then no tab is shown
    /// as the selected one.
    #[gpui::test]
    fn the_entry_shows_in_the_three_presentations(cx: &mut TestAppContext) {
        for (layout, compact) in [
            (TabLayout::Vertical, false),
            (TabLayout::Vertical, true),
            (TabLayout::Horizontal, false),
        ] {
            for width in [720., 1280.] {
                for scale in [0.8, 1., 1.5] {
                    let what = format!("{layout:?}, compact {compact}, {width} px at {scale}");
                    let (workspace, mut cx, _) = launched(cx);
                    cx.simulate_resize(size(px(width), px(600.)));
                    cx.update(|_, cx| {
                        gpui_kit::component::Theme::global_mut(cx).font_size = px(16. * scale)
                    });
                    act(&workspace, &mut cx, |ws, window, cx| {
                        ws.set_tab_layout(layout, cx);
                        ws.set_sidebar_compact(compact, cx);
                        // More tabs than the strip has room for.
                        ws.spaces[0].tabs.extend((30..38).map(saved_agent));
                        ws.activate(0, window, cx);
                    });
                    act(&workspace, &mut cx, |ws, window, cx| {
                        for session in ws.sessions() {
                            asks(&session, window, cx);
                        }
                    });
                    assert!(!at_home(&workspace, &mut cx), "{what}");
                    let bounds = cx.debug_bounds("command-center-entry").expect(&what);
                    assert!(bounds.size.width >= px(16. * scale), "{what}: {bounds:?}");
                    assert!(
                        bounds.left() >= px(0.) && bounds.right() <= px(width),
                        "{what}"
                    );
                    let count = cx.debug_bounds("command-center-count").expect(&what);
                    assert!(
                        count.left() >= bounds.left() && count.right() <= bounds.right(),
                        "{what}: the count {count:?} is cut off in {bounds:?}"
                    );
                    let in_title = bounds.bottom() <= px(36. * scale);
                    assert_eq!(
                        in_title,
                        layout == TabLayout::Horizontal,
                        "{what}: {bounds:?}"
                    );
                    if layout == TabLayout::Horizontal {
                        let actions = cx.debug_bounds("title-bar-actions").expect(&what);
                        assert!(actions.right() <= px(width), "{what}");
                        assert!(bounds.right() <= actions.left(), "{what}");
                    }
                    cx.simulate_click(bounds.center(), Modifiers::none());
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        let _ = window.draw(cx);
                    });
                    assert!(at_home(&workspace, &mut cx), "{what}");
                    let home = cx.debug_bounds("command-center").unwrap();
                    assert!(home.right() <= px(width), "{what}");
                    workspace.read_with(&cx, |ws, cx| {
                        assert!(
                            !ws.sidebar_tabs(0, cx).iter().any(|tab| tab.shown),
                            "{what}"
                        );
                    });
                }
            }
        }
    }

    /// S1: the title bar's strip selects no tab while it shows.
    #[gpui::test]
    fn the_strip_selects_no_tab_at_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, _, cx| {
            ws.set_tab_layout(TabLayout::Horizontal, cx)
        });
        let selected = |cx: &mut VisualTestContext| {
            let tabs = nodes("tab", cx);
            let tabs = tabs.iter().filter(|node| node["aria"]["role"] == "Tab");
            let on = tabs.clone().filter(|tab| tab["aria"]["selected"] == true);
            (tabs.count(), on.count())
        };
        assert_eq!(selected(&mut cx), (2, 0));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        assert_eq!(selected(&mut cx), (2, 1));
    }

    /// S1, S8: what an agent draws in its pane is hidden with it, and comes
    /// back. The web pages, which are every tab's, stay.
    #[gpui::test]
    fn the_panes_web_views_hide_while_it_shows(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx);
            ws.open_web("about:blank#card".into(), None, true, window, cx);
        });
        let covered = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, cx| {
                let (_, panel) = ws.find_stage("1", cx).unwrap();
                panel.read(cx).surface().read(cx).is_covered()
            })
        };
        assert!(!covered(&mut cx));
        assert!(!workspace.read_with(&cx, |ws, _| ws.web_shown.is_empty()));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(!covered(&mut cx));
        assert!(cx.debug_bounds("browser-address").is_some());
        assert!(workspace.read_with(&cx, |ws, _| ws.web_shown.is_empty()));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        assert!(!covered(&mut cx));
        assert!(cx.debug_bounds("browser-address").is_some());
    }

    /// In a window with no room to dock it, the tool that floated over the
    /// panes doesn't cover the Command center; asked for there, it shows.
    #[gpui::test]
    fn a_floating_tool_hides_until_it_is_asked_for_again(cx: &mut TestAppContext) {
        let folder = crate::TestDir::new();
        let (workspace, mut cx, _) = restored(cx);
        cx.simulate_resize(size(px(720.), px(600.)));
        let root = folder.0.clone();
        act(&workspace, &mut cx, |ws, window, cx| {
            crate::features::files::init(cx);
            ws.sidebar =
                Some(cx.new(|cx| crate::features::files::FileTreeView::new(root, window, cx)));
            ws.activate(0, window, cx);
            ws.toggle_sidebar(window, cx);
        });
        let floats = |cx: &mut VisualTestContext| !nodes("close-responsive-tool", cx).is_empty();
        assert!(floats(&mut cx), "over the panes");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(!floats(&mut cx), "not over the Command center");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.request_sidebar(window, cx)
        });
        assert!(floats(&mut cx), "until it is asked for");
        assert!(at_home(&workspace, &mut cx));
    }

    /// L16: the devices panel that was open is hidden there, and what asks for
    /// it there (its button, `gentle-device open`) shows it there: no tab is
    /// opened and no agent starts.
    #[gpui::test]
    fn devices_asked_for_show_over_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        // Room to dock the panel.
        cx.simulate_resize(size(px(1800.), px(900.)));
        // Past the end of its slide, in or out, which runs in real time.
        let settle = |cx: &mut VisualTestContext| {
            std::thread::sleep(std::time::Duration::from_millis(350));
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            act(&workspace, cx, |_, _, _| ());
            cx.debug_bounds("command-center").unwrap().size.width
        };
        let alone = settle(&mut cx);
        act(&workspace, &mut cx, |ws, _, cx| ws.toggle_devices(cx));
        let beside = settle(&mut cx);
        assert!(beside < alone, "docked beside it");
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert_eq!(settle(&mut cx), alone, "hidden by coming back");
        // Hidden there, its button shows it; seen, it hides it.
        act(&workspace, &mut cx, |ws, _, cx| ws.toggle_devices(cx));
        assert_eq!(settle(&mut cx), beside);
        act(&workspace, &mut cx, |ws, _, cx| ws.toggle_devices(cx));
        assert_eq!(settle(&mut cx), alone);
        // What `gentle-device open` does with a device not listed yet.
        act(&workspace, &mut cx, |ws, _, cx| {
            ws.devices.update(cx, |panel, cx| panel.show(cx))
        });
        assert_eq!(settle(&mut cx), beside);
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
        assert!(workspace.read_with(&cx, |ws, _| ws.panes.is_empty()));
    }

    /// L16: the tool docked at the right hides there unless asked for there,
    /// and is back with the tab; what is saved doesn't change.
    #[gpui::test]
    fn the_docked_tool_hides_until_it_is_asked_for(cx: &mut TestAppContext) {
        use super::super::LayoutTool;
        let folder = crate::TestDir::new();
        let (workspace, mut cx, _) = restored(cx);
        cx.simulate_resize(size(px(1800.), px(900.)));
        let root = folder.0.clone();
        act(&workspace, &mut cx, |ws, window, cx| {
            crate::features::files::init(cx);
            ws.sidebar =
                Some(cx.new(|cx| crate::features::files::FileTreeView::new(root, window, cx)));
            ws.activate(0, window, cx);
            ws.toggle_sidebar(window, cx);
        });
        let docked = |cx: &mut VisualTestContext| cx.debug_bounds("files-sidebar-panel").is_some();
        let saved =
            |cx: &mut VisualTestContext| workspace.read_with(cx, |ws, cx| ws.snapshot(cx).sidebar);
        assert!(docked(&mut cx) && saved(&mut cx));
        let home = |cx: &mut VisualTestContext| {
            act(&workspace, cx, |ws, window, cx| {
                ws.show_command_center(window, cx)
            });
            assert!(!docked(cx), "not beside the Command center");
            assert!(saved(cx), "the preference stays");
        };
        type Ask = fn(&mut Workspace, &mut Window, &mut Context<Workspace>);
        let asks: [(&str, Ask); 4] = [
            ("⌘B", |ws, window, cx| ws.request_sidebar(window, cx)),
            ("its rail button", |ws, window, cx| {
                ws.select_right_tool(LayoutTool::Files, window, cx)
            }),
            ("Focus files", |ws, window, cx| {
                ws.reveal_right_tool(LayoutTool::Files, window, cx)
            }),
            ("the rail's toggle", |ws, window, cx| {
                ws.toggle_rail_panels(window, cx)
            }),
        ];
        for (what, ask) in asks {
            home(&mut cx);
            act(&workspace, &mut cx, ask);
            assert!(docked(&mut cx), "{what}");
            assert!(saved(&mut cx), "{what}");
            assert!(at_home(&workspace, &mut cx), "{what}");
        }
        home(&mut cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        assert!(docked(&mut cx), "back with the tab");
    }

    /// "New terminal" and "Terminal here" open what they say where they say,
    /// at the Command center and in an empty workspace.
    #[gpui::test]
    fn a_new_pane_with_no_pane_shown_is_what_was_asked_for(cx: &mut TestAppContext) {
        for empty in [false, true] {
            let there = std::env::temp_dir().join("there");
            for (what, kind, cwd) in [
                ("New terminal", PaneKind::Terminal, None),
                ("Terminal here", PaneKind::Terminal, Some(there)),
                ("New agent", PaneKind::Agent, None),
            ] {
                let (workspace, mut cx, _) = launched(cx);
                fake_terminals(&mut cx);
                let tabs = act(&workspace, &mut cx, |ws, window, cx| {
                    if empty {
                        ws.spaces[0].tabs.clear();
                        ws.switch_workspace(0, window, cx);
                    }
                    ws.spaces[0].tabs.len()
                });
                assert_eq!(at_home(&workspace, &mut cx), !empty);
                let target = cwd.clone();
                act(&workspace, &mut cx, |ws, window, cx| match (kind, target) {
                    (PaneKind::Terminal, Some(cwd)) => {
                        ws.on_open_terminal_at(&OpenTerminalAt { cwd }, window, cx)
                    }
                    (PaneKind::Terminal, None) => {
                        ws.on_new_terminal_pane(&NewTerminalPane, window, cx)
                    }
                    _ => ws.on_new_agent_pane(&NewAgentPane, window, cx),
                });
                assert!(!at_home(&workspace, &mut cx));
                workspace.read_with(&cx, |ws, _| {
                    assert_eq!(ws.spaces[0].tabs.len(), tabs + 1, "{what}");
                    let pane = &ws.panes[&ws.focused_pane().unwrap()];
                    assert_eq!(pane.item.kind, kind, "{what}, empty {empty}");
                    assert_eq!(pane.cwd, cwd.unwrap_or_else(|| ws.root()), "{what}");
                });
            }
        }
    }

    /// The Sessions screen opened at the Command center: a conversation a tab
    /// has shows that tab, built or not and however its file is spelled; one
    /// no tab has, and a new session, open a tab.
    #[gpui::test]
    fn sessions_opens_from_the_command_center(cx: &mut TestAppContext) {
        if isolated(
            "features::workspace::command_center::tests::sessions_opens_from_the_command_center",
        ) {
            return;
        }
        let dir = crate::TestDir::new();
        let [held, free] = ["held", "free"].map(|name| {
            let file = dir.0.join(format!("{name}.jsonl"));
            std::fs::write(&file, "").unwrap();
            file
        });
        std::fs::create_dir(dir.0.join("sub")).unwrap();
        let respelled = dir.0.join("sub").join("..").join("held.jsonl");
        for (what, chosen, built, tabs, shown) in [
            ("saved", Some(&held), false, 2, Some(11)),
            ("saved, respelled", Some(&respelled), false, 2, Some(11)),
            ("built", Some(&held), true, 2, Some(11)),
            ("in no tab", Some(&free), false, 3, None),
            ("a new one", None, false, 3, None),
        ] {
            let (workspace, mut cx, _) = restored(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                change_saved(ws, 11, |pane| pane.session = Some(held.clone()));
                if built {
                    ws.activate(0, window, cx);
                }
                ws.show_command_center(window, cx);
                ws.open_sessions(window, cx);
            });
            act(&workspace, &mut cx, |ws, _, cx| {
                let Some((Overlay::Sessions(view), _)) = &ws.overlay else {
                    panic!("{what}: no Sessions screen");
                };
                view.update(cx, |_, cx| {
                    cx.emit(match chosen {
                        Some(path) => SessionsEvent::Open {
                            path: path.clone(),
                            cwd: std::env::temp_dir(),
                        },
                        None => SessionsEvent::NewSession,
                    })
                });
            });
            assert!(!at_home(&workspace, &mut cx), "{what}");
            workspace.read_with(&cx, |ws, _| {
                assert!(ws.overlay.is_none(), "{what}");
                assert_eq!(ws.spaces[0].tabs.len(), tabs, "{what}");
                let tab = ws.tab().unwrap();
                assert!(tab.is_built(), "{what}");
                assert!(shown.is_none_or(|shown| tab.id == shown), "{what}");
            });
        }
    }

    /// The conversation chosen in Sessions goes where it was chosen: the
    /// agent in front then, or a new tab when there was none, whatever the
    /// user shows while the files are compared.
    #[gpui::test]
    fn a_chosen_conversation_opens_where_it_was_chosen(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let file = dir.0.join("free.jsonl");
        std::fs::write(&file, "").unwrap();
        for (at_home, tabs) in [(false, 2), (true, 3)] {
            let (workspace, mut cx, _) = restored(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.activate(0, window, cx);
                if at_home {
                    ws.show_command_center(window, cx);
                }
            });
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.open_conversation(file.clone(), std::env::temp_dir(), window, cx);
                if at_home {
                    ws.activate(0, window, cx);
                } else {
                    ws.show_command_center(window, cx);
                }
            });
            let open = workspace.read_with(&cx, |ws, _| ws.spaces[0].tabs.len());
            assert_eq!(open, tabs, "chosen at the Command center: {at_home}");
        }
    }

    /// A conversation picked from its file never takes the place of another:
    /// it opens in a new tab, and the open ones stay with theirs. A blank tab
    /// takes it, also while its agent is still starting.
    #[gpui::test]
    fn a_conversation_opens_in_place_only_of_a_blank_tab(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let [open, picked] = ["open", "picked"].map(|name| {
            let file = dir.0.join(format!("{name}.jsonl"));
            std::fs::write(&file, "").unwrap();
            file
        });
        for blank in [false, true] {
            let (workspace, mut cx, _) = restored(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                change_saved(ws, 11, |pane| pane.session = Some(open.clone()));
                ws.go_to_tab(if blank { 12 } else { 11 }, window, cx);
                ws.open_conversation(picked.clone(), std::env::temp_dir(), window, cx);
            });
            workspace.read_with(&cx, |ws, cx| {
                let tabs: Vec<_> = ws.spaces[0].tabs.iter().map(|tab| tab.id).collect();
                assert_eq!(tabs[..2], [11, 12], "blank: {blank}");
                assert_eq!(tabs.len(), if blank { 2 } else { 3 }, "blank: {blank}");
                let shown = if blank { 12 } else { tabs[2] };
                assert_eq!(ws.tab().unwrap().id, shown, "blank: {blank}");
                let front = ws.active_session().unwrap();
                assert_eq!(front.read(cx).session_file().as_ref(), Some(&picked));
                let mut files = ws.open_conversations(cx).into_iter().map(|tab| tab.file);
                assert!(files.any(|file| file == open), "blank: {blank}");
            });
        }
    }

    /// One that a tab of another workspace has shows there: the tabs of the
    /// workspace it was picked in are out of sight, not closed.
    #[gpui::test]
    fn a_conversation_open_in_another_workspace_closes_no_tab_here(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let held = dir.0.join("held.jsonl");
        std::fs::write(&held, "").unwrap();
        let (workspace, mut cx, _) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            change_saved(ws, 21, |pane| pane.session = Some(held.clone()));
            ws.go_to_tab(11, window, cx);
            ws.open_conversation(held.clone(), std::env::temp_dir(), window, cx);
        });
        workspace.read_with(&cx, |ws, _| {
            assert_eq!((ws.current, ws.tab().unwrap().id), (1, 21));
            let tabs: Vec<_> = ws.spaces[0].tabs.iter().map(|tab| tab.id).collect();
            assert_eq!(tabs, [11, 12]);
        });
    }

    /// The files the shown agent tabs 11 and 12, and six more, all have: one
    /// conversation open in eight tabs.
    fn one_conversation_in_every_tab(
        file: &std::path::Path,
        cx: &mut TestAppContext,
    ) -> (Entity<Workspace>, VisualTestContext) {
        let (workspace, mut cx, _) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.spaces[0].tabs.extend((30..36).map(saved_agent));
            for tab in [11, 12].into_iter().chain(30..36) {
                change_saved(ws, tab, |pane| pane.session = Some(file.to_owned()));
                ws.go_to_tab(tab, window, cx);
            }
        });
        (workspace, cx)
    }

    /// Two tabs on one conversation: the one in front shows it, else the
    /// first of the tabs, whichever way it is opened.
    #[gpui::test]
    fn a_conversation_in_several_tabs_opens_the_one_in_front(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let file = dir.0.join("held.jsonl");
        std::fs::write(&file, "").unwrap();
        std::fs::create_dir(dir.0.join("sub")).unwrap();
        let respelled = dir.0.join("sub").join("..").join("held.jsonl");
        for chosen in [&file, &respelled] {
            let (workspace, mut cx) = one_conversation_in_every_tab(&file, cx);
            for (front, shown) in [(Some(33), 33), (Some(12), 12), (None, 11)] {
                act(&workspace, &mut cx, |ws, window, cx| {
                    match front {
                        Some(tab) => ws.go_to_tab(tab, window, cx),
                        None => ws.show_command_center(window, cx),
                    }
                    ws.open_conversation(chosen.clone(), std::env::temp_dir(), window, cx);
                });
                let tab = workspace.read_with(&cx, |ws, _| ws.tab().unwrap().id);
                assert_eq!(tab, shown, "{chosen:?} from {front:?}");
            }
        }
    }

    /// Also when the tab in front spells the file its own way, and another
    /// one the way it was chosen.
    #[gpui::test]
    fn the_one_in_front_opens_however_it_spells_the_file(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let file = dir.0.join("held.jsonl");
        std::fs::write(&file, "").unwrap();
        std::fs::create_dir(dir.0.join("sub")).unwrap();
        let respelled = dir.0.join("sub").join("..").join("held.jsonl");
        let (workspace, mut cx, _) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            change_saved(ws, 11, |pane| pane.session = Some(file.clone()));
            change_saved(ws, 12, |pane| pane.session = Some(respelled.clone()));
            ws.go_to_tab(12, window, cx);
            ws.open_conversation(file.clone(), std::env::temp_dir(), window, cx);
        });
        workspace.read_with(&cx, |ws, _| assert_eq!(ws.tab().unwrap().id, 12));
    }

    /// A conversation a tab has under the very path chosen shows at once: no
    /// file is compared for it.
    #[gpui::test]
    fn a_conversation_with_the_same_path_opens_at_once(cx: &mut TestAppContext) {
        let dir = crate::TestDir::new();
        let file = dir.0.join("held.jsonl");
        std::fs::write(&file, "").unwrap();
        let (workspace, mut cx, _) = launched(cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                change_saved(ws, 11, |pane| pane.session = Some(file.clone()));
                ws.open_conversation(file.clone(), std::env::temp_dir(), window, cx);
                assert_eq!(ws.tab().map(|tab| tab.id), Some(11));
            })
        });
    }

    /// Text for a composer with no agent to take it changes nothing.
    #[gpui::test]
    fn text_no_agent_takes_leaves_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.spaces[0].tabs.clear();
            assert!(!ws.insert_into_composer("hi", window, cx));
        });
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
    }

    /// Naming the tab behind it, from its menu, gives the keyboard back to
    /// the Command center, not to the hidden pane.
    #[gpui::test]
    fn naming_the_tab_behind_it_keeps_the_keyboard_there(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx);
            ws.show_command_center(window, cx);
        });
        for commit in [true, false] {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.start_tab_rename(0, window, cx);
                assert!(!keyboard_there(ws, window, cx));
            });
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.finish_tab_rename(commit, window, cx);
                assert!(keyboard_there(ws, window, cx));
            });
        }
    }

    /// L16, S8: `gentle-browser pick` waits for a click on a page, so it shows
    /// it, beside the Command center. Reading the pages doesn't.
    #[gpui::test]
    fn a_page_to_pick_on_is_seen(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_web("about:blank#pick".into(), None, false, window, cx)
        });
        let mut ask = |op: serde_json::Value| {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.browser_request(op, std::sync::mpsc::channel().0, window, cx)
            });
            assert!(at_home(&workspace, &mut cx));
            cx.debug_bounds("browser-address").is_some()
        };
        assert!(!ask(serde_json::json!({"op": "tabs"})));
        assert!(ask(serde_json::json!({"op": "pick", "tab": "1"})));
        assert!(workspace.read_with(&cx, |ws, cx| {
            let (_, panel) = ws.find_stage("1", cx).unwrap();
            !panel.read(cx).surface().read(cx).is_covered()
        }));
    }

    /// One selection: a machine chosen there is it, until the entry is
    /// clicked, and no workspace is.
    #[gpui::test]
    fn one_thing_is_selected_at_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, _, cx| {
            ws.set_sidebar_compact(true, cx)
        });
        let workspaces = |cx: &mut VisualTestContext| {
            let tiles = nodes("compact-workspace", cx);
            let on = |tile: &&serde_json::Value| tile["aria"]["toggled"] == "True";
            tiles.iter().filter(on).count()
        };
        assert_eq!((entry(&mut cx).1, workspaces(&mut cx)), (true, 0));
        act(&workspace, &mut cx, |ws, window, cx| {
            let machine = PaletteAction::SelectMachine("SHA256:box".into());
            ws.run_palette_action(machine, window, cx)
        });
        assert_eq!((entry(&mut cx).1, workspaces(&mut cx)), (false, 0));
        assert!(at_home(&workspace, &mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        assert!(entry(&mut cx).1);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        assert_eq!((entry(&mut cx).1, workspaces(&mut cx)), (false, 1));
    }

    /// Closing the shown workspace with its last tab shows another one, and
    /// the question says which; at the Command center nothing else shows.
    #[gpui::test]
    fn the_last_tabs_question_says_what_happens(cx: &mut TestAppContext) {
        for home in [false, true] {
            let (workspace, mut cx, _) = launched(cx);
            act(&workspace, &mut cx, |ws, window, cx| {
                cx.set_global(Choice(LastTabClose::Ask));
                ws.spaces[0].tabs.truncate(1);
                if !home {
                    ws.activate(0, window, cx);
                }
                ws.close_tab_by_id(11, window, cx);
            });
            let said = heard(&mut cx);
            assert!(said.contains("That was its last tab."), "{said}");
            assert_eq!(said.contains("Closing it shows"), !home, "{said}");
        }
    }

    /// S1: setting up what is missing comes before it.
    #[gpui::test]
    fn onboarding_shows_over_the_command_center(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_onboarding(None, window, cx);
            assert!(matches!(ws.overlay, Some((Overlay::Onboarding(_), _))));
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.close_overlay(window, cx)
        });
        assert!(at_home(&workspace, &mut cx), "it was behind");
        assert_eq!(started.get(), 0);
    }

    /// S1: its command in the palette, and its action, go back to it.
    #[gpui::test]
    fn the_command_and_the_action_go_back_to_it(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.run_palette_action(PaletteAction::CommandCenter, window, cx)
        });
        assert!(at_home(&workspace, &mut cx));
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        cx.dispatch_action(super::super::ShowCommandCenter);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(at_home(&workspace, &mut cx));
        // The window's shortcuts still answer there.
        cx.dispatch_action(NextWorkspace);
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        assert!(!at_home(&workspace, &mut cx));
    }
}
