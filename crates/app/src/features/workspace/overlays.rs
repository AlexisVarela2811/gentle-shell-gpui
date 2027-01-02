//! Screens drawn over the workspace: palette, settings, providers, sessions,
//! usage, memory, profiles, onboarding; and the surge. Floating web and
//! device cards live in `stages.rs`.

use pi_rpc::desktop_rpc::SessionsScope;

use super::*;
use crate::shared::language;

/// The machine session `at` runs on, unless it is this computer, by whichever
/// of its addresses: a tab can follow one of its own server's too.
fn another_machine<'a>(at: &'a crate::features::remote::SessionRef, cx: &App) -> Option<&'a str> {
    let machine = at.machine.as_str();
    let mut machines = crate::features::remote::get(cx)
        .into_iter()
        .flat_map(|remote| remote.machines());
    let here = machine == gentle_core::remote_machines::THIS_MACHINE
        || machines.any(|m| m.saved.fingerprint == machine && m.is_this_computer());
    (!here).then_some(machine)
}

/// The keymap pop-up: a new one replaces the previous one.
struct KeymapToast;

impl Workspace {
    // ── Screens ─────────────────────────────────────────────────────────────

    /// Show `overlay` and take the keyboard from the pane beneath it, so Esc
    /// (and typing) reach the screen and the workspace's CloseOverlay, never
    /// an agent's Abort or a terminal. `close_overlay` gives it back.
    pub(super) fn show_overlay(
        &mut self,
        overlay: Overlay,
        subscription: Subscription,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recheck_welcome(cx);
        self.no_folder_chosen(cx);
        match &overlay {
            // Their query took the keyboard as they were built.
            Overlay::Palette(_) | Overlay::Explorer(_) => {}
            // Its search did too, when the window is wide enough to draw it.
            Overlay::Settings(view) if view.read(cx).search_focus(cx).is_focused(window) => {}
            Overlay::Review(view) => view.focus_handle(cx).focus(window, cx),
            Overlay::Profiles(view) => view.read(cx).focus_handle().focus(window, cx),
            Overlay::Welcome(view) => view.read(cx).focus_handle().clone().focus(window, cx),
            // No focusable root of their own: the workspace's, which the
            // root tracks while an overlay is shown.
            _ => self.focus.focus(window, cx),
        }
        self.overlay = Some((overlay, subscription));
        cx.notify();
    }

    /// Open the switcher on `category`; the same shortcut again closes it, the
    /// other one changes category.
    pub(super) fn open_palette(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((Overlay::Palette(view), _)) = &self.overlay {
            if view.read(cx).category() == category {
                self.close_overlay(window, cx);
            } else {
                view.update(cx, |view, cx| view.set_category(category, window, cx));
            }
            return;
        }
        // Before the switcher takes the keyboard from the card.
        let browser_card = self.focused_card(window, cx);
        self.start_active_session(window, cx);
        let commands = self
            .active_session()
            .map(|t| t.read(cx).commands())
            .unwrap_or_default();
        let workspaces = self.workspace_rows(cx);
        let input = PaletteInput {
            tabs: self.palette_tabs(cx),
            commands,
            workspaces,
            recent: self.recent_folders_without_workspace(cx),
            root: self.root(),
            category,
            tab_layout: self.tab_layout,
            browser_card,
        };
        let view = cx.new(|cx| PaletteView::new(input, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &PaletteEvent, window, cx| match event {
                PaletteEvent::Close => this.close_overlay(window, cx),
                PaletteEvent::RenameClosed => {
                    let rows = this.workspace_rows(cx);
                    view.update(cx, |view, cx| view.set_workspaces(rows, window, cx));
                }
                PaletteEvent::Run(PaletteAction::RenameWorkspace { id, name }) => {
                    // Renaming happens in place; the switcher stays open, and
                    // lists the new name on `RenameClosed`.
                    this.rename_workspace_by_id(*id, name.clone(), cx);
                }
                PaletteEvent::Run(PaletteAction::ForgetFolder(folder)) => {
                    // Removed in place too; the switcher stays open.
                    this.forget_folder(folder, cx);
                }
                PaletteEvent::Run(action) => {
                    let picks = this.takes_pick(cx);
                    this.close_overlay(window, cx);
                    if !(picks && this.pick(action, window, cx)) {
                        this.run_palette_action(action.clone(), window, cx);
                    }
                }
            },
        );
        self.show_overlay(Overlay::Palette(view), subscription, window, cx);
    }

    /// Every workspace as the switcher lists it, in the order the sidebar
    /// draws them, with what its agents do.
    pub(super) fn workspace_rows(&self, cx: &App) -> Vec<WorkspaceRow> {
        self.workspace_sidebar_order()
            .into_iter()
            .map(|index| (index, &self.spaces[index]))
            .map(|(index, space)| WorkspaceRow {
                id: space.id,
                index,
                name: space.name.clone(),
                tabs: space.tabs.len(),
                current: index == self.current,
                activity: self.space_activity(space, cx),
            })
            .collect()
    }

    /// Bring every pane's "finished" mark up to date, and what an open
    /// switcher counts with them.
    pub(super) fn sync_marks(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for pane in self.panes.values_mut() {
            changed |= pane.sync_mark(cx);
        }
        if !changed {
            return;
        }
        if let Some((Overlay::Palette(view), _)) = &self.overlay {
            let rows = self.workspace_rows(cx);
            view.update(cx, |view, cx| view.set_activity(rows, cx));
        }
        cx.notify();
    }

    /// Lists keymap file problems (one line each) among the notifications and
    /// shows them in a pop-up.
    pub fn report_keymap(
        &mut self,
        messages: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.keymap_notice(
            gentle_core::transcript::NoticeLevel::Warning,
            messages,
            window,
            cx,
        );
    }

    /// Keymap messages go to the notification center and, all together, to
    /// one pop-up that replaces the previous one. Problems stay until closed
    /// so they aren't missed; a plain "reloaded" hides by itself.
    fn keymap_notice(
        &mut self,
        level: gentle_core::transcript::NoticeLevel,
        messages: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gentle_core::transcript::NoticeLevel;
        if messages.is_empty() {
            return;
        }
        self.notices.update(cx, |store, cx| {
            for message in messages {
                store.push(
                    level,
                    message.clone(),
                    language::text(cx, "workspace.keymap.title").into(),
                    None,
                    std::time::Instant::now(),
                );
            }
            cx.notify();
        });
        let text = messages.join("\n");
        let note = match level {
            NoticeLevel::Info => Notification::success(text),
            NoticeLevel::Warning => Notification::warning(text).autohide(false),
            NoticeLevel::Error => Notification::error(text).autohide(false),
        };
        window.push_notification(
            note.title(language::text(cx, "workspace.keymap.title"))
                .id::<KeymapToast>(),
            cx,
        );
        cx.notify();
    }

    /// Say in the bell, once the first agents had time to start, when agents
    /// run an older Gentle Shell than the terminal's: nothing else would.
    pub(super) fn warn_older_shell(cx: &mut Context<Self>) {
        use gentle_core::backend::Backend;
        if cfg!(test) || crate::features::backend::saved() != Backend::Local {
            return;
        }
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(std::time::Duration::from_secs(15)).await;
            let behind = executor
                .spawn(async {
                    let installs = pi_rpc::shell_choice::Installs::here()?;
                    Some((installs.behind()?, installs.forced))
                })
                .await;
            let Some((versions, forced)) = behind else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.notice_older_shell(&versions, forced, cx)
            });
        })
        .detach();
    }

    pub(super) fn notice_older_shell(
        &mut self,
        versions: &(String, String),
        forced: bool,
        cx: &mut Context<Self>,
    ) {
        let message = crate::features::settings::shell_install::behind_text(versions, forced, cx);
        self.notices.update(cx, |store, cx| {
            store.push(
                gentle_core::transcript::NoticeLevel::Warning,
                message,
                "Gentle Shell".into(),
                None,
                std::time::Instant::now(),
            );
            cx.notify();
        });
        cx.notify();
    }

    /// "Open keymap file": creates it from the template when missing (never
    /// overwrites), then opens it in the file viewer.
    fn open_keymap_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gentle_core::transcript::NoticeLevel;
        let leader = crate::shared::keymap::load().leader;
        match crate::shared::keymap::ensure(|| crate::app::keymap_template(&leader, cx)) {
            Ok(path) => {
                if matches!(&self.overlay, Some((Overlay::Settings(_), _))) {
                    self.close_overlay(window, cx);
                }
                self.open_file(path, window, cx);
            }
            Err(e) => self.keymap_notice(NoticeLevel::Error, &[e], window, cx),
        }
    }

    /// "Reload keymap": rebinds every shortcut from the file without a restart.
    fn reload_keymap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gentle_core::transcript::NoticeLevel;
        let messages = crate::app::bind_keys(cx);
        if messages.is_empty() {
            self.keymap_notice(
                NoticeLevel::Info,
                &[language::text(cx, "workspace.keymap.reloaded")],
                window,
                cx,
            );
        } else {
            self.keymap_notice(NoticeLevel::Warning, &messages, window, cx);
        }
    }

    pub(super) fn run_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A palette Tower belongs to the focused pane, not a fallback agent.
        if matches!(action, PaletteAction::Screen(Screen::Tower)) {
            self.open_tower(window, cx);
            return;
        }
        let needs_agent = matches!(
            action,
            PaletteAction::Agents | PaletteAction::Command(_) | PaletteAction::Screen(_)
        );
        if needs_agent {
            self.ensure_agent_built(window, cx);
        }
        let tab = self.active_session();
        match action {
            PaletteAction::Providers => self.open_providers(window, cx),
            PaletteAction::Sessions => self.open_sessions(window, cx),
            PaletteAction::Profiles => self.open_profiles(window, cx),
            PaletteAction::Usage => self.open_usage(window, cx),
            PaletteAction::Memory => self.open_memory(None, Default::default(), window, cx),
            PaletteAction::Docs => self.open_docs(window, cx),
            PaletteAction::History => {
                let cwd = self.active_cwd(cx);
                self.open_history(cwd, window, cx)
            }
            PaletteAction::Devices => self.devices.update(cx, |panel, cx| panel.show(cx)),
            PaletteAction::Settings => self.open_settings(window, cx),
            PaletteAction::AddMachine => self.open_remote_access(window, cx),
            PaletteAction::OpenKeymap => self.open_keymap_file(window, cx),
            PaletteAction::ReloadKeymap => self.reload_keymap(window, cx),
            PaletteAction::Setup => self.open_onboarding(None, window, cx),
            PaletteAction::Welcome => self.open_welcome(None, window, cx),
            PaletteAction::InstallGsd => {
                self.run_install(crate::platform::gsd::install, window, cx)
            }
            #[cfg(target_os = "linux")]
            PaletteAction::DesktopEntry { install } => self.run_desktop_entry(install, window, cx),
            PaletteAction::OpenExplorer => self.open_explorer(window, cx),
            PaletteAction::NewTab => self.on_new_tab(&NewTab, window, cx),
            PaletteAction::NewTerminalTab => self.on_new_terminal_tab(&NewTerminalTab, window, cx),
            PaletteAction::NewCanvasTab => self.on_new_canvas_tab(&NewCanvasTab, window, cx),
            PaletteAction::TilePane => self.tile(None, window, cx),
            PaletteAction::SplitRight => self.split(SplitAxis::Horizontal, None, false, window, cx),
            PaletteAction::SplitDown => self.split(SplitAxis::Vertical, None, false, window, cx),
            PaletteAction::SplitLeft => self.on_split_left(&SplitLeft, window, cx),
            PaletteAction::SplitUp => self.on_split_up(&SplitUp, window, cx),
            PaletteAction::FocusPaneLeft => self.on_focus_pane_left(&FocusPaneLeft, window, cx),
            PaletteAction::FocusPaneRight => self.on_focus_pane_right(&FocusPaneRight, window, cx),
            PaletteAction::FocusPaneUp => self.on_focus_pane_up(&FocusPaneUp, window, cx),
            PaletteAction::FocusPaneDown => self.on_focus_pane_down(&FocusPaneDown, window, cx),
            PaletteAction::ResizePaneLeft => self.on_resize_pane_left(&ResizePaneLeft, window, cx),
            PaletteAction::ResizePaneRight => {
                self.on_resize_pane_right(&ResizePaneRight, window, cx)
            }
            PaletteAction::ResizePaneUp => self.on_resize_pane_up(&ResizePaneUp, window, cx),
            PaletteAction::ResizePaneDown => self.on_resize_pane_down(&ResizePaneDown, window, cx),
            PaletteAction::TogglePaneMode => self.on_toggle_pane_mode(&TogglePaneMode, window, cx),
            PaletteAction::NewAgentPane => self.split_with_kind(PaneKind::Agent, window, cx),
            PaletteAction::NewTerminalPane => self.split_with_kind(PaneKind::Terminal, window, cx),
            PaletteAction::MoveToNewTab => {
                if let Some(pane) = self.focused_pane() {
                    self.move_pane_to_new_tab(pane, None, window, cx)
                }
            }
            PaletteAction::UnsplitTab => self.unsplit_tab(window, cx),
            PaletteAction::ClosePane => self.on_close_pane(&ClosePane, window, cx),
            PaletteAction::ReopenClosed => self.reopen_closed(window, cx),
            PaletteAction::ContinueLastSession => self.continue_last_session(window, cx),
            PaletteAction::ToggleSidebar => self.request_sidebar(window, cx),
            PaletteAction::BrowseTabs => self.on_browse_tabs(&BrowseTabs, window, cx),
            PaletteAction::CommandCenter => self.show_command_center(window, cx),
            PaletteAction::ToggleCompactSidebar => self.toggle_sidebar_compact(cx),
            PaletteAction::ToggleTabsSidebar => self.toggle_tabs_sidebar(window, cx),
            PaletteAction::OpenFiles => self.select_right_tool(LayoutTool::Files, window, cx),
            PaletteAction::OpenGit => self.select_right_tool(LayoutTool::Git, window, cx),
            PaletteAction::SetLayoutPreset(preset) => {
                let mut profiles = self.presentation_snapshot(cx);
                profiles.active = preset;
                self.apply_presentation(profiles, window, cx);
            }
            PaletteAction::FocusComposer => self.on_focus_composer(&FocusComposer, window, cx),
            PaletteAction::FocusFiles => self.on_focus_files(&FocusFiles, window, cx),
            PaletteAction::FocusChanges => self.on_focus_changes(&FocusChanges, window, cx),
            PaletteAction::NextTab => self.on_next_tab(&NextTab, window, cx),
            PaletteAction::PrevTab => self.on_prev_tab(&PrevTab, window, cx),
            PaletteAction::NextWorkspace => self.step_workspace(true, window, cx),
            PaletteAction::PrevWorkspace => self.step_workspace(false, window, cx),
            PaletteAction::NextAgent => self.step_agent(true, window, cx),
            PaletteAction::PrevAgent => self.step_agent(false, window, cx),
            PaletteAction::FocusNextPane => self.on_focus_next_pane(&FocusNextPane, window, cx),
            PaletteAction::FocusPrevPane => self.on_focus_prev_pane(&FocusPrevPane, window, cx),
            PaletteAction::ActivateTab(n) => {
                let index = if n == 9 {
                    self.space().map_or(0, |s| s.tabs.len()).saturating_sub(1)
                } else {
                    n.saturating_sub(1)
                };
                self.activate(index, window, cx);
            }
            PaletteAction::SetTabLayout(layout) => self.set_tab_layout(layout, cx),
            PaletteAction::Agents => {
                if let Some(session) = tab {
                    // Agents is presented by the workspace for its owning
                    // session. Reveal that pane first: active_session can
                    // fall back to an agent in another tab.
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                    }
                    session.update(cx, |s, cx| {
                        s.ensure_started(window, cx);
                        s.open_agents_panel(AgentsTab::Agents, cx);
                    });
                    cx.notify();
                } else {
                    window.push_notification(
                        Notification::info(language::text(
                            cx,
                            "workspace.overlay.need_agent_tab_agents",
                        )),
                        cx,
                    );
                }
            }
            PaletteAction::Command(name) => {
                if let Some(tab) = tab {
                    tab.update(cx, |s, cx| s.run_prompt(format!("/{name}"), cx));
                }
            }
            PaletteAction::Screen(screen) => self.open_screen(screen, tab, window, cx),
            PaletteAction::GoToTab(id) => self.go_to_tab(id, window, cx),
            PaletteAction::SwitchWorkspace(index) => self.switch_workspace(index, window, cx),
            PaletteAction::RenameWorkspace { id, name } => {
                self.rename_workspace_by_id(id, name, cx)
            }
            PaletteAction::DeleteWorkspace(index) => {
                self.confirm_delete_workspace(index, window, cx)
            }
            PaletteAction::CreateWorkspace { name } => {
                let root = self.active_cwd(cx);
                self.create_workspace(Some(name), root, window, cx);
            }
            PaletteAction::OpenFolder(folder) => self.show_folder(folder, window, cx),
            PaletteAction::ForgetFolder(folder) => self.forget_folder(&folder, cx),
            PaletteAction::SelectMachine(fingerprint) => self.select_machine(fingerprint, cx),
            PaletteAction::OpenRemoteSession(at) => {
                self.on_open_remote_session(&crate::features::remote::OpenSession(at), window, cx)
            }
            PaletteAction::NewRemoteSession(fingerprint) => {
                self.open_remote_explorer(fingerprint, None, window, cx)
            }
            PaletteAction::OpenFile(path) => self.open_file(path, window, cx),
            PaletteAction::SwitchBranch(branch) => self.confirm_switch_branch(branch, window, cx),
            PaletteAction::OpenWorktree(folder) => self.open_agent_tab(folder, window, cx),
            PaletteAction::BrowserCard { stage, command } => {
                self.run_card_command(stage, command, window, cx)
            }
        }
    }

    /// The folder explorer (⌘O / Ctrl+O), from the focused pane's folder; on
    /// the machine selected in the sidebar's Machines instead, when it is
    /// another than the one the focused pane works on; on that machine,
    /// for its tab, when the focused pane works on another machine
    /// ([`Self::browse_focused_machine`]).
    pub(super) fn open_explorer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((Overlay::Explorer(_), _)) = &self.overlay {
            self.close_overlay(window, cx);
            return;
        }
        let focused = self.focused_machine(cx);
        if let Some(fingerprint) = self
            .selected_machine
            .clone()
            .filter(|selected| focused.as_ref() != Some(selected))
        {
            if crate::features::remote::get(cx).is_some_and(|state| {
                state
                    .machines()
                    .iter()
                    .any(|m| m.saved.fingerprint == fingerprint)
            }) {
                self.open_remote_explorer(fingerprint, None, window, cx);
                return;
            }
            // Removed since: back to this computer.
            self.selected_machine = None;
        }
        if let Some(fingerprint) = focused {
            self.browse_focused_machine(fingerprint, window, cx);
            return;
        }
        let dir = self.active_cwd(cx);
        let recent = self.recent_folders(cx);
        let backend = crate::features::backend::saved();
        let view = cx.new(|cx| ExplorerView::new(dir, recent, backend, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ExplorerEvent, window, cx| {
                if this.takes_pick(cx) {
                    this.close_overlay(window, cx);
                    this.pick_in_explorer(event, window, cx);
                    return;
                }
                // The Command center's message that waited for this folder.
                let message = match event {
                    ExplorerEvent::OpenAgent(_) | ExplorerEvent::OpenTerminal(_) => {
                        this.message_for_the_folder(cx)
                    }
                    _ => None,
                };
                let choose_model =
                    matches!(event, ExplorerEvent::OpenAgent(_)) && this.takes_model_choice(cx);
                this.close_overlay(window, cx);
                match event {
                    ExplorerEvent::OpenAgent(folder) => {
                        this.show_folder(folder.clone(), window, cx);
                        if choose_model {
                            this.choose_model_in_new(window, cx);
                            return;
                        }
                        if let Some(message) = message {
                            this.show_command_center(window, cx);
                            this.start_with(&message, this.current, window, cx);
                            return;
                        }
                        // "Open Gentle Shell in this folder": a workspace that
                        // has no agent yet gets one; one that has is shown.
                        if !this.agent_tabs().contains(&true) {
                            this.open_tab(PaneKind::Agent, folder.clone(), None, None, window, cx);
                        }
                    }
                    ExplorerEvent::OpenTerminal(folder) => {
                        this.show_folder(folder.clone(), window, cx);
                        if let Some(message) = message {
                            this.start_with(&message, this.current, window, cx);
                        }
                        this.open_tab(PaneKind::Terminal, folder.clone(), None, None, window, cx);
                    }
                    ExplorerEvent::OpenFile(path) => this.open_file(path.clone(), window, cx),
                    // Only another machine's explorer offers it; only a
                    // picking one picks.
                    ExplorerEvent::ShowInTab(_) | ExplorerEvent::Pick(_) | ExplorerEvent::Close => {
                    }
                }
            },
        );
        self.show_overlay(Overlay::Explorer(view), subscription, window, cx);
    }

    /// The folder explorer on the machine whose key is `fingerprint`, which
    /// the focused pane works on (⌘O, the Files header): from the folder its
    /// tab's Files (else Git) show there, and a folder picked in it shows in
    /// them instead, for that tab, until it closes or another is picked;
    /// when neither reads that machine, the explorer only opens sessions.
    pub(super) fn browse_focused_machine(
        &mut self,
        fingerprint: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self
            .focused_remote_files(cx)
            .or_else(|| self.focused_remote_git(cx)?.ok())
            .filter(|folder| {
                folder
                    .machine()
                    .is_some_and(|machine| machine.fingerprint() == fingerprint)
            });
        let tab = self.tab().map(|tab| tab.id);
        self.open_remote_explorer(fingerprint, tab.zip(shown), window, cx);
    }

    /// The folder explorer on the machine whose key is `fingerprint`: its
    /// folders, read through its connection; opening one starts a session
    /// there, which opens as a tab once it has started. With `for_tab`, a tab's id and the folder there it
    /// shows: from that folder, and the folder picked to show in the tab is
    /// shown there instead. Why not, when the machine can't.
    pub(super) fn open_remote_explorer(
        &mut self,
        fingerprint: String,
        for_tab: Option<(usize, crate::features::git::Folder)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let machine = crate::features::remote::get(cx).and_then(|state| {
            let machine = state
                .machines()
                .iter()
                .find(|m| m.saved.fingerprint == fingerprint)?;
            Some((
                machine.saved.name.clone(),
                machine.state == crate::features::remote::MachineState::Connected,
            ))
        });
        let why = match machine {
            None => return,
            Some((name, false)) => {
                Some(language::text(cx, "workspace.machines.not_connected").replace("{}", &name))
            }
            Some((name, true)) => {
                let start = for_tab
                    .as_ref()
                    .map(|(_, folder)| crate::features::explorer::remote_path(folder));
                let view =
                    cx.new(|cx| ExplorerView::remote(fingerprint.clone(), name, start, window, cx));
                let subscription = cx.subscribe_in(
                    &view,
                    window,
                    move |this, _, event: &ExplorerEvent, window, cx| {
                        let picks = this.takes_pick(cx);
                        // The Command center's message that waited for this folder.
                        let message = match event {
                            ExplorerEvent::OpenAgent(_) => this.message_for_the_folder(cx),
                            _ => None,
                        };
                        this.close_overlay(window, cx);
                        match event {
                            ExplorerEvent::OpenAgent(folder) => {
                                let folder = crate::features::explorer::remote_path(folder);
                                if picks {
                                    this.pick_folder_there(&fingerprint, &folder, window, cx);
                                } else if let Some(message) = message {
                                    this.start_there(&fingerprint, &folder, message, window, cx);
                                } else if let Err(why) =
                                    crate::features::remote::open_session(&fingerprint, &folder, cx)
                                {
                                    window.push_notification(Notification::warning(why), cx);
                                }
                            }
                            ExplorerEvent::ShowInTab(picked) => {
                                if let Some((tab, shown)) = &for_tab {
                                    let picked = crate::features::explorer::remote_path(picked);
                                    this.tab_remote_roots.insert(*tab, shown.at(picked));
                                    cx.notify();
                                }
                            }
                            _ => {}
                        }
                    },
                );
                self.show_overlay(Overlay::Explorer(view), subscription, window, cx);
                None
            }
        };
        if let Some(why) = why {
            window.push_notification(Notification::warning(why), cx);
        }
    }

    /// Open or attach a terminal of the machine whose key is `fingerprint`:
    /// a tab of its own, or `beside` that pane (as a new pane tiles) when it
    /// is still in the shown tab once the machine answers.
    pub(super) fn open_relay_terminal(
        &mut self,
        fingerprint: &str,
        start: crate::features::remote::StartTerminal,
        beside: Option<PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_relay_terminal(fingerprint, start, beside, true, window, cx);
    }

    /// [`Self::open_relay_terminal`]; one attached again to the pane that
    /// has it shows that pane only with `reveal`.
    pub(super) fn start_relay_terminal(
        &mut self,
        fingerprint: &str,
        start: crate::features::remote::StartTerminal,
        beside: Option<PaneId>,
        reveal: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::remote::{self, StartTerminal};
        let existing = match &start {
            StartTerminal::Attach(id) => self.relay_terminal_pane(fingerprint, id, cx),
            StartTerminal::Open { .. } => None,
        };
        if let Some((pane, terminal)) = existing
            && !terminal.can_reattach()
        {
            self.reveal_pane(pane, window, cx);
            return;
        }
        let reconnecting = existing.map(|(pane, _)| pane);
        let unavailable = language::text(cx, "workspace.machines.terminal_unavailable");
        let Some(target) = remote::terminal_target(fingerprint, cx) else {
            window.push_notification(Notification::warning(unavailable), cx);
            return;
        };
        let opened_in = match &start {
            StartTerminal::Open { cwd, .. } => Some(cwd.clone()),
            StartTerminal::Attach(_) => None,
        };
        let machine = target.0.fingerprint.clone();
        let title: SharedString = format!(
            "{} · {}",
            target.0.name,
            language::text(cx, "workspace.pane_kind.terminal")
        )
        .into();
        cx.spawn_in(window, async move |this, cx| {
            let result = remote::start_terminal(target, start, unavailable, cx).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(connection) => {
                    if reconnecting.is_some_and(|pane| {
                        this.relay_terminal_pane(&machine, connection.id(), cx)
                            .is_none_or(|(current, terminal)| {
                                current != pane || !terminal.can_reattach()
                            })
                    }) {
                        // Don't bring back a pane that was closed while attaching.
                        return;
                    }
                    if let Some(cwd) = opened_in {
                        // Where it lists (under a machine workspace holding
                        // it) until its machine lists it.
                        let alive: Vec<(String, String)> = this
                            .panes
                            .values()
                            .filter_map(|entry| {
                                let view = entry.terminal_view()?.read(cx);
                                let (machine, id) = view.relay_terminal()?;
                                Some((machine.to_owned(), id.to_owned()))
                            })
                            .collect();
                        this.machine_spaces.opened(
                            &machine,
                            connection.id(),
                            &cwd,
                            |machine, id| alive.iter().any(|(m, i)| m == machine && i == id),
                        );
                        remote::refresh_terminals(&machine, cx);
                    }
                    this.show_relay_terminal(machine, title, connection, beside, window, cx);
                    match reconnecting {
                        Some(pane) if reveal => this.reveal_pane(pane, window, cx),
                        // The keyboard was in what it replaced.
                        Some(pane) if this.home.is_none() && this.focused_pane() == Some(pane) => {
                            this.focus_active(window, cx)
                        }
                        _ => {}
                    }
                }
                Err(why) => window.push_notification(Notification::warning(format!("{why:#}")), cx),
            });
        })
        .detach();
    }

    pub(super) fn on_browse_machine(
        &mut self,
        action: &crate::features::remote::BrowseMachine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_remote_explorer(action.0.clone(), None, window, cx);
    }

    /// Show the workspace rooted at `folder`, creating it empty when there's
    /// none: the caller opens the tab it wants. `gsd <folder>` and the
    /// explorer both land here.
    pub(super) fn show_folder(
        &mut self,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = workspaces::root_key(folder);
        match workspaces::find_root(self.spaces.iter().map(|s| &s.root), &folder) {
            Some(index) => self.switch_workspace(index, window, cx),
            None => self.create_workspace(None, folder, window, cx),
        }
    }

    /// Run a user-requested installation off the UI thread and report its result.
    fn run_install(
        &mut self,
        action: impl FnOnce() -> Result<String, String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { action() })
                .await;
            let _ = cx.update(|window, cx| {
                let note = match result {
                    Ok(message) => Notification::success(message),
                    Err(message) => Notification::error(message),
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    /// Install or remove the launcher entry. A failed launcher-cache refresh
    /// leaves the change in place, so it is a warning that stays on screen.
    #[cfg(target_os = "linux")]
    fn run_desktop_entry(&mut self, install: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { crate::platform::desktop_entry::run(install) })
                .await;
            let _ = cx.update(|window, cx| {
                let note = match result {
                    Ok(outcome) => {
                        let text = crate::shared::language::text(cx, outcome.key);
                        match outcome.refresh_error {
                            None => Notification::success(text),
                            Some(error) => Notification::warning(
                                crate::shared::language::text(
                                    cx,
                                    "palette.desktop_entry.refresh_failed",
                                )
                                .replacen("{}", &text, 1)
                                .replacen("{}", &error, 1),
                            )
                            .autohide(false),
                        }
                    }
                    Err(message) => Notification::error(message),
                };
                window.push_notification(note, cx);
            });
        })
        .detach();
    }

    /// Play an effort level's surge over the window; another change
    /// restarts it at the new level.
    pub(super) fn play_surge(
        &mut self,
        level: crate::shared::surge::Level,
        cx: &mut Context<Self>,
    ) {
        self.surge_runs += 1;
        let run = self.surge_runs;
        self.surge = Some((run, std::time::Instant::now(), level));
        self._surge_end = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(level.duration()).await;
            let _ = this.update(cx, |this, cx| {
                if this.surge.is_some_and(|(playing, _, _)| playing == run) {
                    this.surge = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// The Agents window of `session` (else the active one), on `tab`.
    fn open_agents_window(
        &mut self,
        tab: AgentsTab,
        session: Option<Entity<SessionView>>,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = session.or_else(|| self.active_session()) {
            session.update(cx, |s, cx| s.open_agents_panel(tab, cx));
        }
    }

    /// The native screen of a terminal-only Gentle Shell command; `session`
    /// is the agent it concerns (the one that ran it, else the active one).
    pub(super) fn open_screen(
        &mut self,
        screen: Screen,
        session: Option<Entity<SessionView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(screen, Screen::Changes | Screen::Tower)
            && self.refuse_for_remote(session.as_ref(), window, cx)
        {
            return;
        }
        match screen {
            Screen::Model
            | Screen::Thinking
            | Screen::SessionInfo
            | Screen::PromptHistory
            | Screen::Permission
            | Screen::ReviewMode => {
                if let Some(session) = session.or_else(|| self.active_session()) {
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                    }
                    session.update(cx, |s, cx| match screen {
                        Screen::Model => s.set_model_picker(true, window, cx),
                        Screen::Thinking => s.open_effort_picker(window, cx),
                        Screen::PromptHistory => s.open_history_picker(window, cx),
                        Screen::Permission => s.open_permission_picker(window, cx),
                        Screen::ReviewMode => s.open_review_picker(window, cx),
                        _ => s.open_session_info(window, cx),
                    });
                }
            }
            Screen::Settings
            | Screen::Resume
            | Screen::Login
            | Screen::Logout
            | Screen::Persona
            | Screen::Status => {
                if let Some(session) = session {
                    // These screens concern the active agent. Reveal the
                    // originating pane before opening one.
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                    }
                    if self.active_session().as_ref() != Some(&session) {
                        session.update(cx, |s, cx| {
                            s.note(language::text(cx, "workspace.overlay.need_agent_pane"), cx);
                        });
                        return;
                    }
                }
                match screen {
                    Screen::Settings => self.open_settings(window, cx),
                    Screen::Status => {
                        if let Some(session) = self.active_session()
                            && session
                                .read(cx)
                                .read_support(pi_rpc::desktop_rpc::DesktopMethod::GetStatus)
                                == crate::features::session::ReadSupport::Legacy
                        {
                            self.close_overlay(window, cx);
                            session.update(cx, |session, cx| {
                                session.run_registered_extension("gentle:status", cx)
                            });
                        } else {
                            self.open_settings(window, cx);
                        }
                    }
                    Screen::Persona => {
                        self.open_settings(window, cx);
                        if let Some((Overlay::Settings(view), _)) = &self.overlay {
                            view.update(cx, |view, cx| view.show_persona(cx));
                        }
                    }
                    Screen::Resume => self.open_sessions(window, cx),
                    Screen::Login | Screen::Logout => {
                        // A tab following another machine's session signs
                        // in there, on that machine's credentials.
                        if let Some(machine) = self.active_machine(cx) {
                            let logout = Some(screen == Screen::Logout);
                            let view = cx.new(|cx| {
                                ProvidersView::for_machine(machine, logout, None, window, cx)
                            });
                            self.attach_providers(view, window, cx);
                        } else if let Some(session) = self.active_session() {
                            let agent = session.read(cx);
                            let cwd = agent.cwd().clone();
                            let backend = agent.credential_backend();
                            let view = cx.new(|cx| {
                                ProvidersView::for_command(
                                    cwd,
                                    backend,
                                    screen == Screen::Logout,
                                    window,
                                    cx,
                                )
                            });
                            self.attach_providers(view, window, cx);
                        }
                    }
                    _ => unreachable!(),
                }
            }
            Screen::Fork => {
                if let Some(session) = session.or_else(|| self.active_session()) {
                    let pane = self
                        .panes
                        .iter()
                        .find(|(_, pane)| pane.session.as_ref() == Some(&session))
                        .map(|(id, _)| *id);
                    if let Some(pane) = pane {
                        self.reveal_pane(pane, window, cx);
                        self.open_fork(session, window, cx);
                    } else {
                        // Fork completion needs a workspace pane to restore the original session.
                        session.update(cx, |s, cx| {
                            s.note(language::text(cx, "workspace.overlay.need_agent_pane"), cx);
                        });
                    }
                }
            }
            Screen::Hotkeys => {
                self.open_settings(window, cx);
                if let Some((Overlay::Settings(view), _)) = &self.overlay {
                    view.update(cx, |view, cx| view.show_hotkeys(cx));
                }
            }
            Screen::Changelog => {
                self.open_settings(window, cx);
                if let Some((Overlay::Settings(view), _)) = &self.overlay {
                    view.update(cx, |view, cx| view.show_changelog(cx));
                }
            }
            Screen::Bug => self.open_bug_report("", window, cx),
            Screen::Music => self.open_music("", window, cx),
            Screen::Usage => self.open_usage(window, cx),
            Screen::Stats => {
                self.open_usage(window, cx);
                if let Some((Overlay::Usage(view), _)) = &self.overlay {
                    view.update(cx, |view, cx| view.show_stats(cx));
                }
            }
            Screen::Agents => self.open_agents_window(AgentsTab::Agents, session, cx),
            // Background jobs are the Jobs tab of the Agents window.
            Screen::Jobs => self.open_agents_window(AgentsTab::Jobs, session, cx),
            Screen::Profiles => self.open_profiles(window, cx),
            Screen::Palette => {
                self.close_overlay(window, cx);
                self.open_palette(Category::Commands, window, cx);
            }
            Screen::Changes => {
                let cwd = match &session {
                    Some(session) => session.read(cx).cwd().clone(),
                    None => self.active_cwd(cx),
                };
                if !self.focus_open_review(&cwd, window, cx) {
                    self.close_overlay(window, cx);
                    self.open_review(cwd, window, cx);
                }
            }
            Screen::Tower => {
                self.close_overlay(window, cx);
                let open = self
                    .panes
                    .iter()
                    .find(|(_, pane)| pane.item.kind == PaneKind::Tower)
                    .map(|(id, _)| *id);
                if let Some(id) = open {
                    self.reveal_pane(id, window, cx);
                } else {
                    let cwd =
                        session.map_or_else(|| self.active_cwd(cx), |s| s.read(cx).cwd().clone());
                    self.open_tab(PaneKind::Tower, cwd, None, None, window, cx);
                }
            }
        }
    }

    /// Reuse the title-bar player, or its existing installation settings.
    pub(super) fn open_music(&mut self, args: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.music.read(cx).available() {
            self.open_settings(window, cx);
            if let Some((Overlay::Settings(view), _)) = &self.overlay {
                view.update(cx, |view, cx| view.show_music(cx));
            }
            return;
        }
        self.close_overlay(window, cx);
        self.music.update(cx, |music, cx| {
            music.set_open(true, window, cx);
            music.run_command(args, cx);
        });
        cx.notify();
    }

    /// Gentle Tower in a tab of its own, so it spans the whole window: the
    /// one already open, wherever it is, else a new tab.
    pub(super) fn open_tower(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_screen(Screen::Tower, None, window, cx);
    }

    /// Whether `cwd`'s review is already the overlay (a repeated click, or
    /// clicks queued while it opened); if so it is focused and kept instead
    /// of being rebuilt with its git reads started again.
    fn focus_open_review(&self, cwd: &PathBuf, window: &mut Window, cx: &mut App) -> bool {
        let Some((Overlay::Review(view), _)) = &self.overlay else {
            return false;
        };
        if view.read(cx).opened() != cwd {
            return false;
        }
        view.focus_handle(cx).focus(window, cx);
        true
    }

    /// The review screen of the repository `cwd` is in, as a modal over the
    /// window (Esc closes it).
    pub(super) fn open_review(
        &mut self,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| ReviewView::new(cwd, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ReviewEvent, window, cx| match event {
                ReviewEvent::Close => this.close_overlay(window, cx),
                // Opened like the Files sidebar opens it, once the review
                // is out of the way.
                ReviewEvent::OpenFile(path) => {
                    this.close_overlay(window, cx);
                    this.open_file(path.clone(), window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Review(view), subscription, window, cx);
    }

    /// The window's active agent tab (`active_session`) is the one the
    /// sessions screen asks to list and switch, when its Gentle Shell offers
    /// it; its backend is started (probe included) first. The screen browses
    /// that agent's folder, else the workspace's root: not the focused
    /// pane's own folder (a file's, a terminal's), where no conversation of
    /// the project was recorded. A tab following another machine's session
    /// browses that session's folder there, as its machine listed it
    /// (nothing when it didn't), through its Shell only: no file of this
    /// computer is its conversation.
    pub(super) fn open_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_active_session(window, cx);
        let session = self.active_session();
        let remote = session
            .as_ref()
            .and_then(|t| t.read(cx).remote_session().cloned());
        let (cwd, current) = match (&session, &remote) {
            (Some(_), Some(at)) => (
                crate::features::remote::session_cwd(at, cx).unwrap_or_default(),
                None,
            ),
            (Some(t), None) => (t.read(cx).cwd().clone(), t.read(cx).session_file()),
            (None, _) => (self.root(), None),
        };
        let runs = session.as_ref().and_then(|tab| tab.read(cx).agent());
        let open_tabs = self.open_conversations(cx);
        let machine = remote.as_ref().and_then(|at| another_machine(at, cx));
        let shown = self.shown_on(machine, cx).into_iter();
        let shown = shown.map(|(id, _)| id).collect();
        let view = cx.new(|cx| {
            let mut view = SessionsView::new(cwd, current, session, open_tabs, window, cx);
            view.set_shown(shown);
            view
        });
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &SessionsEvent, window, cx| match event {
                SessionsEvent::Close => this.close_overlay(window, cx),
                // With no agent in front (the Command center) it is a new tab.
                SessionsEvent::NewSession => {
                    this.close_overlay(window, cx);
                    match this.active_session() {
                        Some(tab) => tab.update(cx, |s, cx| s.new_session(window, cx)),
                        None => this.on_new_tab(&NewTab, window, cx),
                    }
                }
                SessionsEvent::Open { path, cwd } => {
                    this.close_overlay(window, cx);
                    this.open_conversation(path.clone(), cwd.clone(), window, cx);
                }
                SessionsEvent::OpenById { id, scope, cwd } => {
                    this.close_overlay(window, cx);
                    let at = remote.clone().map(|at| (at, runs));
                    this.open_by_id(at, id.clone(), *scope, cwd.clone(), window, cx);
                }
                SessionsEvent::Renamed { files, name } => this.show_renamed(files, name, cx),
            },
        );
        self.show_overlay(Overlay::Sessions(view), subscription, window, cx);
    }

    /// Every conversation a tab of this window shows, in every workspace:
    /// built panes with their agent (a canvas keeps its floating agent's
    /// file), and the saved panes of tabs not built yet. Not those that follow
    /// another machine: their files are there, whatever has their path here.
    pub(super) fn open_conversations(&self, cx: &App) -> Vec<OpenTab> {
        let open = self.keyed_conversations(None, cx).into_iter();
        open.map(|(_, tab)| tab).collect()
    }

    /// Open the conversation saved in `path`, worked on in `cwd`. The tab
    /// that has it shows, also when it spells the file differently. Else the
    /// agent in that folder goes to it while it is blank; it never leaves a
    /// conversation for another, so otherwise, or with no agent there (another
    /// project's, or the only one was closed), it opens in a new agent tab.
    /// Of several tabs that have it, the one in front shows, else the first.
    pub(super) fn open_conversation(
        &mut self,
        path: PathBuf,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let front = self.focused_pane();
        let open = self.keyed_conversations(front, cx);
        // The one in front may have it under another folder's path: only then
        // are the files compared, for each one's name is its own.
        let leads = front.map(SessionKey::Pane);
        let other = open.first().is_some_and(|(key, tab)| {
            Some(key) == leads.as_ref()
                && tab.file != path
                && tab.file.file_name() == path.file_name()
        });
        if let Some((key, _)) = open.iter().find(|(_, tab)| tab.file == path)
            && !other
        {
            self.open_by_key(key, window, cx);
            return;
        }
        let mut files: Vec<PathBuf> = open.into_iter().map(|(_, tab)| tab.file).collect();
        files.push(path.clone());
        let folder = cwd.clone();
        // Chosen now: the user may show another tab meanwhile.
        let agent = self
            .active_session()
            .filter(|tab| *tab.read(cx).cwd() == cwd);
        cx.spawn_in(window, async move |this, cx| {
            let file = path.clone();
            let (resolved, runs) = cx
                .background_executor()
                .spawn(async move {
                    let backend = crate::features::backend::for_tab(&folder);
                    let resolved = resolved_open_paths(&files, &backend);
                    (resolved, crate::features::sessions::file_agent(&file))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                // The tabs as they are now: one opened meanwhile compares by
                // the path it gives.
                let file = |file: &PathBuf| resolved.get(file).unwrap_or(file).clone();
                let wanted = file(&path);
                let mut open = this.keyed_conversations(front, cx).into_iter();
                if let Some((key, _)) = open.find(|(_, tab)| file(&tab.file) == wanted) {
                    this.open_by_key(&key, window, cx);
                    return;
                }
                // Closed meanwhile, it has no tab to show it in.
                let mut panes = this.panes.values();
                // Only the agent that had a conversation goes on with it.
                let agent = agent.filter(|agent| {
                    panes.any(|pane| pane.session.as_ref() == Some(agent))
                        && agent.read(cx).agent() == runs
                        && agent.read(cx).is_blank()
                });
                match agent {
                    Some(tab) => tab.update(cx, |s, cx| s.resume_when_ready(path, cx)),
                    None => this.open_conversation_tab(runs, cwd, path, window, cx),
                }
            });
        })
        .detach();
    }

    /// Open the conversation `id` that the Shell of an agent tab listed for
    /// its folder `cwd` and finds in `scope`: the tab that shows it, else a
    /// new one on the same machine (`at`: the session that tab follows on
    /// another one, and what runs it), whose agent goes to it by its id.
    fn open_by_id(
        &mut self,
        at: Option<(crate::features::remote::SessionRef, Option<Agent>)>,
        id: String,
        scope: Option<SessionsScope>,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::features::remote;
        let runs = at.as_ref().and_then(|(_, runs)| *runs);
        let machine = at.as_ref().and_then(|(at, _)| another_machine(at, cx));
        let mut shown = self.shown_on(machine, cx).into_iter();
        if let Some((_, key)) = shown.find(|(shown, _)| *shown == id) {
            // With no tab yet, the one on its way will show it.
            if let Some(key) = key {
                self.open_by_key(&key, window, cx);
            }
            return;
        }
        let Some(machine) = machine else {
            let pane = self.new_agent_pane(cwd, None, None, true, window, cx);
            self.push_pane_tab(pane, window, cx);
            self.resume_in(pane, id, scope, cx);
            return;
        };
        let answer = match remote::start_there(machine, &cwd.to_string_lossy(), runs, cx) {
            Ok(answer) => answer,
            Err(why) => {
                window.push_notification(Notification::warning(why), cx);
                return;
            }
        };
        let machine = machine.to_owned();
        self.resuming_there.push((machine.clone(), id.clone()));
        cx.spawn_in(window, async move |this, cx| {
            let started = answer.recv().await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.resuming_there
                    .retain(|(on, coming)| *on != machine || *coming != id);
                let started = match started {
                    Ok(Ok(session)) => all_sessions::session_ref(&machine, &session, cx)
                        .ok_or_else(|| language::text(cx, "command_center.closed")),
                    Ok(Err(why)) => Err(why),
                    // The connection ended first.
                    Err(_) => Err(command_center::not_connected(&machine, cx)
                        .unwrap_or_else(|| language::text(cx, "command_center.closed"))),
                };
                let at = match started {
                    Ok(at) => at,
                    Err(why) => {
                        window.push_notification(Notification::warning(why), cx);
                        return;
                    }
                };
                this.open_relay_session(at.clone(), false, window, cx);
                if let Some(pane) = this.remote_session_pane(&at.machine, &at.session, cx) {
                    this.resume_in(pane, id, scope, cx);
                }
            });
        })
        .detach();
    }

    /// The agent of `pane` goes to the conversation `id` once it can.
    fn resume_in(
        &mut self,
        pane: PaneId,
        id: String,
        scope: Option<SessionsScope>,
        cx: &mut Context<Self>,
    ) {
        if let Some(agent) = self.panes.get(&pane).and_then(|pane| pane.session.clone()) {
            agent.update(cx, |agent, cx| agent.resume_by_id(id, scope, cx));
        }
    }

    /// The conversations of `machine` (this computer with none) the window
    /// has open, by id, each with its tab: the ones its agents show or are
    /// about to, those of the tabs not built yet, and, with no tab so far,
    /// the ones a session is being started for on that machine. Not those of
    /// a stopped tab whose session closed there: it can't go on with them.
    fn shown_on(&self, machine: Option<&str>, cx: &App) -> Vec<(String, Option<SessionKey>)> {
        let mut agents: Vec<_> = self
            .panes
            .iter()
            .filter_map(|(pane, it)| Some((*pane, it.session.as_ref()?.read(cx))))
            .filter(|(_, agent)| {
                agent
                    .remote_session()
                    .and_then(|at| another_machine(at, cx))
                    == machine
            })
            .filter(|(_, agent)| {
                let dead = |at| agent.stopped() && all_sessions::closed_there(at, cx);
                !(machine.is_some() && agent.remote_session().is_some_and(dead))
            })
            .filter_map(|(pane, agent)| Some((pane, agent.conversation_id()?.to_string())))
            .collect();
        agents.sort_unstable();
        let mut shown: Vec<_> = agents
            .into_iter()
            .map(|(pane, id)| (id, Some(SessionKey::Pane(pane))))
            .collect();
        match machine {
            None => {
                let open = self.keyed_conversations(None, cx).into_iter();
                let unbuilt = open.filter(|(_, tab)| tab.session.is_none());
                shown.extend(unbuilt.filter_map(|(key, tab)| {
                    let id = gentle_core::sessions::file_session_id(&tab.file)?;
                    Some((id.to_string(), Some(key)))
                }));
            }
            Some(machine) => {
                let coming = self.resuming_there.iter();
                let coming = coming.filter(|(on, _)| on == machine);
                shown.extend(coming.map(|(_, id)| (id.clone(), None)));
            }
        }
        shown
    }

    /// [`Self::open_conversations`], each with how its tab opens: pane
    /// `front`'s first, then in the order of the tabs.
    fn keyed_conversations(&self, front: Option<PaneId>, cx: &App) -> Vec<(SessionKey, OpenTab)> {
        let mut open: Vec<(SessionKey, OpenTab)> = self
            .panes
            .iter()
            .filter_map(|(id, pane)| match &pane.session {
                Some(session) => {
                    let agent = session.read(cx);
                    if agent
                        .remote_session()
                        .and_then(|at| another_machine(at, cx))
                        .is_some()
                    {
                        return None;
                    }
                    let file = agent.session_file();
                    let file = file.or_else(|| agent.launching_session().cloned());
                    file.map(|file| {
                        let session = Some(session.downgrade());
                        (SessionKey::Pane(*id), OpenTab { file, session })
                    })
                }
                None => pane.session_file.clone().map(|file| {
                    let session = None;
                    (SessionKey::Pane(*id), OpenTab { file, session })
                }),
            })
            .collect();
        // Where each one's tab is, the ones in none last.
        let mut place = HashMap::new();
        let tabs = self.spaces.iter().flat_map(|space| &space.tabs);
        for (ix, tab) in tabs.enumerate() {
            for (leaf, id) in tab.leaves().into_iter().enumerate() {
                place.insert(SessionKey::Pane(id), (ix, leaf));
            }
            if let Some(saved) = tab.state.unbuilt() {
                for (leaf, pane) in saved.layout.leaves().into_iter().enumerate() {
                    let Some(file) = pane.session else {
                        continue;
                    };
                    let key = SessionKey::Saved { tab: tab.id, leaf };
                    place.insert(key.clone(), (ix, leaf));
                    let session = None;
                    open.push((key, OpenTab { file, session }));
                }
            }
        }
        let front = front.map(SessionKey::Pane);
        open.sort_by_key(|(key, _)| {
            let place = place.get(key);
            (Some(key) != front.as_ref(), place.is_none(), place.copied())
        });
        open
    }

    /// The Sessions screen named a conversation in its file: the tabs that
    /// show it without running it take that name (built ones at once, saved
    /// ones on their tab until built).
    fn show_renamed(&mut self, files: &[PathBuf], name: &str, cx: &mut Context<Self>) {
        for session in self.sessions() {
            let shown = session
                .read(cx)
                .session_file()
                .is_some_and(|file| files.contains(&file));
            if shown {
                session.update(cx, |s, cx| s.renamed_on_disk(name.to_string(), cx));
            }
        }
        for tab in self.spaces.iter_mut().flat_map(|space| &mut space.tabs) {
            if let TabState::Unbuilt(saved) = &mut tab.state
                && let Some(layout) = saved.layout.filter_map(&mut |pane| {
                    let mut pane = pane.clone();
                    if pane
                        .session
                        .as_ref()
                        .is_some_and(|file| files.contains(file))
                    {
                        pane.title = Some(name.to_string());
                    }
                    Some(pane)
                })
            {
                saved.layout = layout;
            }
        }
        self.schedule_save(cx);
        cx.notify();
    }

    fn open_fork(
        &mut self,
        session: Entity<SessionView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| ForkView::new(session, window, cx));
        let subscription = cx.subscribe_in(&view, window, |this, _, _: &ForkEvent, window, cx| {
            this.close_overlay(window, cx)
        });
        self.overlay = Some((Overlay::Fork(view.clone()), subscription));
        view.update(cx, |view, cx| view.load(cx));
        cx.notify();
    }

    pub(super) fn open_profiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_profile(None, window, cx);
    }

    /// The profiles library for where the Command center's new session goes.
    pub(super) fn open_profiles_of_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = self.new_session_cwd(cx);
        self.open_profile_in(cwd, None, window, cx);
    }

    /// Open the profiles library, on `profile` when one is given.
    pub(super) fn open_profile(
        &mut self,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_active_session(window, cx);
        let cwd = self.active_cwd(cx);
        self.open_profile_in(cwd, profile, window, cx);
    }

    fn open_profile_in(
        &mut self,
        cwd: PathBuf,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = self.active_session();
        let models = self.profile_models(session.as_ref(), cx);
        // Its list comes while the screen is open.
        if session.is_none() && models.is_empty() {
            self.follow_one_here(window, cx);
        }
        let view = cx.new(|cx| ProfilesView::new(cwd, models, session, window, cx));
        if let Some(profile) = profile {
            view.update(cx, |view, cx| view.show_profile(profile, cx));
        }
        self.show_profiles(view, window, cx);
    }

    /// The models Profiles lists on `session`: its agent's. On none, those an
    /// agent of this computer offers, where its profiles are: any has them all.
    fn profile_models(&self, session: Option<&Entity<SessionView>>, cx: &App) -> Vec<ModelChoice> {
        if let Some(session) = session {
            return session_models(session.read(cx));
        }
        let agents = self.panes.keys().filter_map(|id| {
            let agent = self.pane_agent(*id, cx)?;
            let agent = agent.read(cx);
            let models = session_models(agent);
            (!models.is_empty() && agent.runs_here()).then_some((id, models))
        });
        // The same one each time, so that their order stays.
        let first = agents.min_by_key(|(id, _)| **id);
        first.map(|(_, models)| models).unwrap_or_default()
    }

    /// Give the open Profiles the models there are now.
    pub(super) fn sync_profile_models(&self, cx: &mut Context<Self>) {
        let Some((Overlay::Profiles(view), _)) = &self.overlay else {
            return;
        };
        let models = self.profile_models(view.read(cx).session(), cx);
        view.update(cx, |view, cx| view.set_models(models, cx));
    }

    /// Show the profiles library `view`, which reads and edits the active
    /// agent's.
    pub(super) fn show_profiles(
        &mut self,
        view: Entity<ProfilesView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        view.update(cx, |view, cx| view.keep_keyboard(window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &ProfilesEvent, window, cx| {
                let tab = this.active_session();
                match event {
                    ProfilesEvent::Close => this.close_overlay(window, cx),
                    ProfilesEvent::Changed => {}
                    // The tab's machine's Sign in, or this computer's.
                    ProfilesEvent::SignIn => this.open_providers(window, cx),
                    ProfilesEvent::RunCommand(text) => {
                        if let Some(tab) = tab {
                            let text = text.clone();
                            tab.update(cx, |s, cx| s.run_prompt(text, cx));
                        }
                    }
                    // Read from this computer's files by Make default: never for
                    // another machine's session.
                    ProfilesEvent::SwitchOrchestrator { model, thinking } => {
                        if let Some(tab) = tab.filter(|tab| !tab.read(cx).is_remote()) {
                            let (model, thinking) = (model.clone(), thinking.clone());
                            tab.update(cx, |s, cx| s.go_on_with(model, thinking, cx));
                        }
                    }
                    ProfilesEvent::UseInSession {
                        profile,
                        model,
                        thinking,
                    } => {
                        if let Some(tab) = tab {
                            let (profile, model, thinking) =
                                (profile.clone(), model.clone(), thinking.clone());
                            tab.update(cx, |s, cx| s.use_profile(profile, model, thinking, cx));
                        }
                    }
                }
            },
        );
        self.show_overlay(Overlay::Profiles(view), subscription, window, cx);
        // The composer's switch read them before.
        self.sync_profile_models(cx);
    }

    /// Configuration on its Updates page, for the title-bar update pill.
    pub(super) fn open_app_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_updates(cx));
        }
    }

    /// Configuration's update status is asked of the window's active agent
    /// tab when its Gentle Shell reports it.
    pub(super) fn open_bug_report(
        &mut self,
        hint: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_bug_report(hint, window, cx));
        }
    }

    /// Configuration on Where agents run.
    pub(super) fn open_runs_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_runs_on(cx));
        }
    }

    /// Configuration on Remote access.
    pub(super) fn open_remote_access(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((Overlay::Settings(view), _)) = &self.overlay {
            view.update(cx, |view, cx| view.show_remote_access(cx));
        }
    }

    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_active_session(window, cx);
        let cwd = self.active_cwd(cx);
        let session = self.active_session();
        let workspace = cx.entity();
        let view = cx.new(|cx| SettingsView::new(cwd, workspace, self, session, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &SettingsEvent, window, cx| match event {
                SettingsEvent::Close => this.close_overlay(window, cx),
                SettingsEvent::PresentationChanged(profiles) => {
                    this.apply_presentation(profiles.clone(), window, cx)
                }
                SettingsEvent::OpenProfiles => this.open_profiles(window, cx),
                SettingsEvent::OpenPersonaPicker => {
                    this.close_overlay(window, cx);
                    if let Some(session) = this.active_session() {
                        session.update(cx, |session, cx| {
                            session.run_registered_extension("gentle:persona", cx)
                        });
                    }
                }
                SettingsEvent::OpenKeymap => this.open_keymap_file(window, cx),
                SettingsEvent::ReloadKeymap => this.reload_keymap(window, cx),
                SettingsEvent::Changed => {
                    for tab in this.sessions() {
                        tab.update(cx, |session, cx| session.reload_models(window, cx));
                    }
                }
                SettingsEvent::DevicesChanged(prefs) => {
                    let prefs = *prefs;
                    crate::features::devices::hub(cx)
                        .update(cx, |hub, cx| hub.set_prefs(prefs, cx));
                    pi_rpc::set_system_prompt(crate::features::devices::agent_instructions(prefs));
                    if !prefs.enabled {
                        this.devices.update(cx, |panel, cx| panel.hide(cx));
                    }
                    cx.notify();
                }
                SettingsEvent::MusicChanged => {
                    this.music.update(cx, |music, cx| music.refresh(cx));
                }
                SettingsEvent::BackendUpdated => {
                    for tab in this.sessions() {
                        tab.update(cx, |session, cx| session.restart_for_update(window, cx));
                    }
                }
                SettingsEvent::Setup(event) => {
                    let usable = view.read(cx).setup_usable(cx);
                    this.on_setup_event(event, usable, window, cx);
                }
                SettingsEvent::ShellCommand(text) => {
                    let view = view.downgrade();
                    match this.active_session() {
                        Some(session) => session.update(cx, |session, cx| {
                            let view = view.clone();
                            session.run_extension_command(text.clone(), cx, move |result, _, cx| {
                                let _ = view.update(cx, |view, cx| view.shell_done(result, cx));
                            })
                        }),
                        None => {
                            let result = Err(language::text(
                                cx,
                                "workspace.overlay.need_agent_tab_setting",
                            ));
                            let _ = view.update(cx, |view, cx| view.shell_done(result, cx));
                        }
                    }
                }
            },
        );
        self.show_overlay(Overlay::Settings(view), subscription, window, cx);
    }

    /// Where an open agent tab found the docs skill, if any did.
    pub(super) fn docs_skill_dir(&self, cx: &App) -> Option<PathBuf> {
        self.active_session()
            .into_iter()
            .chain(self.sessions())
            .find_map(|s| s.read(cx).skill_dir(crate::features::docs::SKILL))
    }

    pub(super) fn open_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It reads this computer's `docs/`: for a tab following another
        // machine's session, this workspace's docs are another project's.
        // A tab attached to an assignment on this computer is this
        // computer's, though it follows a session reference too.
        let elsewhere = self
            .remote_at(None, cx)
            .is_some_and(|at| at.machine != gentle_core::remote_machines::THIS_MACHINE);
        if elsewhere && self.refuse_for_remote(None, window, cx) {
            return;
        }
        let root = self.root();
        let skill = self.docs_skill_dir(cx);
        let view = cx.new(|cx| DocsView::new(root.clone(), skill, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &DocsEvent, window, cx| match event {
                DocsEvent::Close => this.close_overlay(window, cx),
                DocsEvent::Run(prompt) => {
                    this.close_overlay(window, cx);
                    this.open_tab(
                        PaneKind::Agent,
                        root.clone(),
                        Some(prompt.clone()),
                        None,
                        window,
                        cx,
                    );
                }
                DocsEvent::Open(path) => {
                    this.close_overlay(window, cx);
                    this.open_file(path.clone(), window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Docs(view), subscription, window, cx);
    }

    /// The Memory screen for the agent's project, or on `target`'s project and
    /// memory (a session's Engram status). For an agent following another
    /// machine's session, or with a diff or file of another machine focused,
    /// that machine's Engram, when its server reads it; otherwise it says
    /// why not.
    pub(super) fn open_memory(
        &mut self,
        source: Option<&Entity<SessionView>>,
        target: gentle_core::engram::MemoryTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = source.is_none().then(|| self.focused_remote_memory(cx));
        let folder = match (focused.flatten(), self.remote_at(source, cx)) {
            (Some(folder), _) => folder,
            (None, Some(at)) => match crate::features::remote::engram_folder(&at, cx) {
                Some(folder) => folder,
                None => {
                    self.refuse_for_remote(source, window, cx);
                    return;
                }
            },
            (None, None) => match source.is_none().then(|| self.focused_remote_git(cx)) {
                // A diff or file of a machine whose server doesn't read its
                // Engram: this computer's isn't that machine's.
                Some(Some(Ok(folder))) => {
                    let machine = folder.machine().map_or("", |machine| machine.name());
                    let reason = crate::features::remote::here_only(machine, cx);
                    window.push_notification(Notification::info(reason), cx);
                    return;
                }
                _ => crate::features::git::Folder::here(
                    source.map_or_else(|| self.active_cwd(cx), |s| s.read(cx).cwd().clone()),
                ),
            },
        };
        let view = cx.new(|cx| MemoryView::new(folder, target, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &MemoryEvent, window, cx| match event {
                MemoryEvent::Close => this.close_overlay(window, cx),
            },
        );
        self.show_overlay(Overlay::Memory(view), subscription, window, cx);
    }

    pub(super) fn open_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The Subscription tab reads through the active agent's RPC slice, so
        // its backend must be started (probe included) before it is opened.
        self.start_active_session(window, cx);
        let session = self.active_session();
        let view = cx.new(|cx| UsageView::new(window, cx, session));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &UsageEvent, window, cx| match event {
                UsageEvent::Close => this.close_overlay(window, cx),
            },
        );
        self.show_overlay(Overlay::Usage(view), subscription, window, cx);
    }

    /// The Sign in screen for the active agent, else this computer's.
    pub(super) fn open_providers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_session() {
            Some(session) => self.open_providers_for(&session, None, window, cx),
            None => self.open_providers_here(window, cx),
        }
    }

    /// The Sign in screen where `session`'s agent runs: another machine,
    /// when it follows one of its sessions, else its own backend. With
    /// `start`, it goes straight to sign in to that agent, or to install it.
    pub(super) fn open_providers_for(
        &mut self,
        session: &Entity<SessionView>,
        start: Option<Agent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match Self::machine_of(session, cx) {
            Some(machine) => {
                cx.new(|cx| ProvidersView::for_machine(machine, None, start, window, cx))
            }
            None => {
                let agent = session.read(cx);
                let (cwd, backend) = (agent.cwd().clone(), agent.credential_backend());
                cx.new(|cx| ProvidersView::for_agent(cwd, backend, window, cx).starting(start))
            }
        };
        self.attach_providers(view, window, cx);
    }

    /// This computer's Sign in screen.
    pub(super) fn open_providers_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cwd = if self.welcomed == super::welcomes::Welcomes::Yes {
            self.new_session_cwd(cx)
        } else {
            self.active_cwd(cx)
        };
        let view = cx.new(|cx| ProvidersView::new(cwd, window, cx));
        self.attach_providers(view, window, cx);
    }

    /// The other machine the active agent runs on ([`Self::machine_of`]).
    fn active_machine(&self, cx: &App) -> Option<crate::features::providers::OnMachine> {
        Self::machine_of(&self.active_session()?, cx)
    }

    /// The other machine `session`'s agent runs on, when it follows one of
    /// its sessions: its credentials are that machine's. This machine's own
    /// server's sessions use this computer's.
    fn machine_of(
        session: &Entity<SessionView>,
        cx: &App,
    ) -> Option<crate::features::providers::OnMachine> {
        let at = session.read(cx).remote_session()?;
        (at.machine != gentle_core::remote_machines::THIS_MACHINE).then(|| {
            crate::features::providers::OnMachine {
                fingerprint: at.machine.clone(),
                name: at.machine_name.clone(),
            }
        })
    }

    fn attach_providers(
        &mut self,
        view: Entity<ProvidersView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, providers, event: &ProvidersEvent, window, cx| match event {
                ProvidersEvent::Close => {
                    this.close_overlay(window, cx);
                    // Signed in from the welcome screen: back to its sequence.
                    if let Some(view) = this.resume_welcome.take() {
                        this.attach_welcome(view, window, cx);
                    }
                }
                // A change here reloads every tab, as before; one on
                // another machine only the tabs following its sessions,
                // which ask their agent there (`reload_credentials`).
                ProvidersEvent::Changed(machine) => {
                    if machine.is_none()
                        && let Some(view) = &this.resume_welcome
                    {
                        view.update(cx, |view, cx| view.check_again(cx));
                    }
                    // A canvas' floating agent signs in from its own buttons.
                    let agents: Vec<_> = this
                        .panes
                        .keys()
                        .filter_map(|id| this.pane_agent(*id, cx))
                        .collect();
                    for tab in agents {
                        let on = tab.read(cx).remote_session().map(|at| at.machine.clone());
                        if machine.is_none() || on == *machine {
                            tab.update(cx, |session, cx| session.reload_credentials(window, cx));
                        }
                    }
                }
                ProvidersEvent::AgentChanged(machine) => {
                    if machine.is_none()
                        && let Some(view) = &this.resume_welcome
                    {
                        let agy = pi_rpc::remote::relay::Agent::Antigravity;
                        let signed_in = providers.read(cx).signed_in_here(agy);
                        view.update(cx, |view, cx| {
                            if signed_in {
                                view.antigravity_signed_in(cx);
                            }
                            view.check_again(cx)
                        });
                    }
                    let here = gentle_core::remote_machines::THIS_MACHINE;
                    let changed = machine.as_deref().unwrap_or(here);
                    let agents: Vec<_> = this
                        .panes
                        .keys()
                        .filter_map(|id| this.pane_agent(*id, cx))
                        .collect();
                    for tab in agents {
                        let on = tab.read(cx).remote_session().map(|at| at.machine.clone());
                        if on.as_deref().unwrap_or(here) == changed {
                            tab.update(cx, |session, cx| session.agent_changed(window, cx));
                        }
                    }
                }
                ProvidersEvent::MachineTerminal(open) => {
                    this.close_overlay(window, cx);
                    this.on_open_machine_terminal(open, window, cx);
                }
                ProvidersEvent::Terminal(cwd, command) => {
                    this.close_overlay(window, cx);
                    this.open_setup_terminal(cwd.clone(), command.clone(), window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Providers(view), subscription, window, cx);
    }

    /// The onboarding screen; `probe` is a look at the machine already taken.
    pub(super) fn open_onboarding(
        &mut self,
        probe: Option<Probe>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| OnboardingView::new(probe, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &OnboardingEvent, window, cx| {
                let usable = view.read(cx).usable();
                this.on_setup_event(event, usable, window, cx);
            },
        );
        self.show_overlay(Overlay::Onboarding(view), subscription, window, cx);
    }

    /// The first-run welcome screen; `probe` is a look at the machine already
    /// taken. ⌘K → "Welcome screen" shows it again.
    pub(super) fn open_welcome(
        &mut self,
        probe: Option<Probe>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.resume_welcome = None;
        let view = cx.new(|cx| WelcomeView::new(probe, cx));
        self.attach_welcome(view, window, cx);
    }

    /// Show `view` (new, or back from Providers) and route its events.
    pub(super) fn attach_welcome(
        &mut self,
        view: Entity<WelcomeView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, view, event: &WelcomeEvent, window, cx| match event {
                WelcomeEvent::Close => this.close_overlay(window, cx),
                // Providers takes the window; closing it returns to the welcome.
                WelcomeEvent::Setup(OnboardingEvent::SignIn) => {
                    this.resume_welcome = Some(view.clone());
                    this.close_overlay(window, cx);
                    this.open_providers_here(window, cx);
                }
                WelcomeEvent::Setup(event) => {
                    let usable = view.read(cx).usable(cx);
                    this.on_setup_event(event, usable, window, cx);
                }
            },
        );
        self.show_overlay(Overlay::Welcome(view), subscription, window, cx);
    }

    /// An action from the setup checklist, on the onboarding screen or in
    /// Configuration (which is closed first, like the screen, when the action
    /// moves elsewhere). `usable`: gentle-shell can start as of its last look.
    pub(super) fn on_setup_event(
        &mut self,
        event: &OnboardingEvent,
        usable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            OnboardingEvent::Close => self.close_overlay(window, cx),
            OnboardingEvent::Installed => {
                if usable {
                    self.retry_failed_sessions(window, cx);
                }
            }
            // Setting up this computer: its own sign-ins, whatever tab is shown.
            OnboardingEvent::SignIn => {
                self.close_overlay(window, cx);
                self.open_providers_here(window, cx);
            }
            OnboardingEvent::Terminal(command) => {
                self.close_overlay(window, cx);
                let home = dirs::home_dir().unwrap_or_else(|| self.active_cwd(cx));
                self.open_setup_terminal(home, command.clone(), window, cx);
            }
        }
    }

    /// A terminal tab in `cwd` (where its agents run) with `command` typed at
    /// the prompt for the user to run (it may ask for a password); the
    /// clipboard holds it when the terminal can't take it.
    pub(super) fn open_setup_terminal(
        &mut self,
        cwd: PathBuf,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.new_pane(PaneKind::Terminal, cwd, None, None, window, cx) else {
            cx.write_to_clipboard(ClipboardItem::new_string(command));
            window.push_notification(
                Notification::info(language::text(cx, "workspace.setup.clipboard_run")),
                cx,
            );
            return;
        };
        self.push_pane_tab(pane, window, cx);
        let terminal = self.panes.get(&pane).and_then(|p| {
            p.item
                .view
                .clone()
                .downcast::<crate::features::terminal::TerminalView>()
                .ok()
        });
        let note = match terminal {
            Some(terminal) => {
                terminal.update(cx, |terminal, cx| terminal.type_when_ready(command, cx));
                language::text(cx, "workspace.setup.typed")
            }
            None => {
                cx.write_to_clipboard(ClipboardItem::new_string(command));
                language::text(cx, "workspace.setup.clipboard_paste")
            }
        };
        window.push_notification(Notification::info(note), cx);
    }

    /// Start again every agent tab whose backend could not start (onboarding
    /// just made gentle-shell available).
    pub(super) fn retry_failed_sessions(&self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in self.sessions() {
            tab.update(cx, |session, cx| session.retry_start(window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    use gpui_kit::{
        AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
        KeyBinding, ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext,
        Window, WindowOptions, div, px, size,
    };

    use gentle_core::commands::Screen;

    use super::super::tab_panel::tests::with_workspace;
    use super::{CloseOverlay, Overlay, PaletteAction, PaneKind, SavedPane, Space, Workspace};

    /// S24: `/resume` picked in the palette (or routed from an agent's
    /// composer, which emits the same screen) opens the Sessions screen over
    /// the workspace instead of reaching Pi. No agent tab, so no backend
    /// starts: the composer's side is `native_pi_screens_are_visible_and_open_from_the_slash_menu`.
    #[gpui::test]
    fn resume_opens_the_sessions_screen(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-resume-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            assert!(ws.overlay.is_none());
            ws.run_palette_action(PaletteAction::Screen(Screen::Resume), window, cx);
            assert!(matches!(ws.overlay, Some((Overlay::Sessions(_), _))));
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Issue #1393: Architecture Docs reads this computer's workspace, so a
    /// tab following another machine's session refuses it with the reason
    /// instead of showing this computer's docs as if they were its own.
    #[gpui::test]
    fn docs_refuses_a_remote_sessions_tab_instead_of_showing_this_computers(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::component::WindowExt as _;
        let root = std::env::temp_dir().join(format!("gs-docs-remote-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let at = crate::features::remote::SessionRef {
                machine: "far".into(),
                machine_name: "far".into(),
                session: "s".into(),
                title: "s".into(),
            };
            ws.open_relay_session(at, false, window, cx);
            let before = window.notifications(cx).len();
            ws.open_docs(window, cx);
            assert_eq!(window.notifications(cx).len(), before + 1);
            assert!(!matches!(ws.overlay, Some((Overlay::Docs(_), _))));
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A tab attached to an assignment on this computer is this computer's:
    /// its Docs open the workspace's docs instead of a refusal.
    #[gpui::test]
    fn docs_opens_for_an_assignments_tab_on_this_computer(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        let root = std::env::temp_dir().join(format!("gs-docs-assignment-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            let at = crate::features::remote::SessionRef {
                machine: gentle_core::remote_machines::THIS_MACHINE.into(),
                machine_name: "this computer".into(),
                session: "s".into(),
                title: "s".into(),
            };
            ws.open_relay_session(at, true, window, cx);
            let before = window.notifications(cx).len();
            ws.open_docs(window, cx);
            assert_eq!(window.notifications(cx).len(), before);
            assert!(matches!(ws.overlay, Some((Overlay::Docs(_), _))));
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A tab still launching a resume (its pending session already taken,
    /// its backend not up yet) counts its conversation as open, so Continue
    /// last session and the Sessions screen's guards skip it.
    #[gpui::test]
    fn a_tab_launching_a_resume_counts_its_conversation_as_open(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-launching-open-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        let folder = root.clone();
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            let conversation = folder.join("conversation.jsonl");
            let pane = ws.new_agent_pane(folder, None, None, false, window, cx);
            let session = ws.panes[&pane].session.clone().unwrap();
            let open = |ws: &Workspace, cx: &mut gpui_kit::Context<Workspace>| {
                ws.open_conversations(cx)
                    .into_iter()
                    .map(|tab| tab.file)
                    .collect::<Vec<_>>()
            };
            assert!(open(ws, cx).is_empty(), "a fresh tab shows no conversation");
            session.update(cx, |s, _| s.launching_for_test(conversation.clone()));
            assert_eq!(session.read(cx).session_file(), None);
            assert_eq!(open(ws, cx), [conversation]);
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A screen over the workspace takes the keyboard from the pane beneath
    /// it, so Esc reaches the workspace's CloseOverlay and never an agent's
    /// Abort (or a terminal); closing it gives the keyboard back to the pane.
    /// The explorer keeps its filter, which took the keyboard as it was built.
    #[gpui::test]
    fn an_overlay_takes_the_keyboard_from_the_pane(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-overlay-focus-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, |ws, window, cx| {
            ws.open_workspace_tab(0, PaneKind::Terminal, window, cx);
            let pane = ws.panes[&ws.focused_pane().unwrap()].item.focus.clone();
            assert!(pane.is_focused(window));

            ws.open_docs(window, cx);
            assert!(ws.focus.is_focused(window), "the overlay took the keyboard");

            ws.close_overlay(window, cx);
            assert!(pane.is_focused(window), "closing gave it back to the pane");

            ws.open_explorer(window, cx);
            assert!(!ws.focus.is_focused(window) && !pane.is_focused(window));
            ws.close_overlay(window, cx);

            ws.open_profiles(window, cx);
            let Some((Overlay::Profiles(profiles), _)) = &ws.overlay else {
                panic!("Profiles is open")
            };
            let profiles = profiles.read(cx).focus_handle();
            assert!(
                profiles.contains_focused(window, cx),
                "Profiles took the keyboard"
            );
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A screen over the workspace and a field that took the keyboard from it
    /// and that the next frame no longer renders, as Profiles' model search
    /// does when its picker closes (and its name field when it is saved): the
    /// node that held the keyboard is gone from the tree.
    struct FieldProbe {
        workspace: Entity<Workspace>,
        field: FocusHandle,
        shown: Rc<Cell<bool>>,
    }

    impl Render for FieldProbe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.workspace.clone())
                .children(self.shown.get().then(|| {
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w(px(8.))
                        .h(px(8.))
                        .track_focus(&self.field)
                }))
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
    }

    /// A screen's field that took the keyboard can close without rendering
    /// anything focusable in its place, and then nothing in the window has
    /// focus: the screen takes the keyboard back, so Esc still reaches
    /// CloseOverlay instead of doing nothing.
    #[gpui::test]
    fn a_screen_takes_the_keyboard_back_when_its_field_closes(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-overlay-field-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        let slot: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::default();
        let found = slot.clone();
        with_workspace(cx, vec![space], 0, move |_, _, cx| {
            *found.borrow_mut() = Some(cx.entity())
        });
        let workspace = slot.borrow_mut().take().unwrap();
        cx.update(|cx| {
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            cx.bind_keys([KeyBinding::new(
                "escape",
                CloseOverlay,
                Some("GentleWorkspace"),
            )]);
        });
        let shown = Rc::new(Cell::new(true));
        let opening = cx.update(|cx| {
            let workspace = workspace.clone();
            let shown = shown.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                cx.new(move |cx| FieldProbe {
                    workspace,
                    field: cx.focus_handle(),
                    shown,
                })
            })
        });
        let (window, screen) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        let field = cx.update(|_, cx| screen.read(cx).field.clone());
        // The workspace's own listener, as the app registers it in
        // `Workspace::new`.
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let watching = Workspace::watch_lost_focus(window, cx);
                ws._lifecycle.push(watching);
            })
        });
        draw(&mut cx);

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_profiles(window, cx)));
        draw(&mut cx);
        cx.update(|window, cx| {
            let ws = workspace.read(cx);
            assert!(ws.overlay.is_some(), "Profiles is open");
            let Some((Overlay::Profiles(profiles), _)) = &ws.overlay else {
                panic!("Profiles is open")
            };
            let profiles = profiles.read(cx).focus_handle();
            assert!(
                profiles.contains_focused(window, cx),
                "Profiles took the keyboard"
            );
        });

        // Its field takes the keyboard, then the field closes: nothing
        // focusable renders in its place.
        cx.update(|window, cx| field.focus(window, cx));
        draw(&mut cx);
        cx.update(|window, _| assert!(field.is_focused(window)));
        shown.set(false);
        // The frame that drops the field hands the keyboard back, and the one
        // after it draws the screen focused, so Esc has somewhere to go.
        draw(&mut cx);
        draw(&mut cx);
        cx.update(|window, cx| {
            let Some((Overlay::Profiles(profiles), _)) = &workspace.read(cx).overlay else {
                panic!("Profiles is still open")
            };
            let profiles = profiles.read(cx).focus_handle();
            assert!(
                profiles.contains_focused(window, cx),
                "the screen took the keyboard back"
            );
        });

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(
                workspace.read(cx).overlay.is_none(),
                "Esc closed the screen"
            );
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Configuration takes the keyboard as it opens: its search field holds
    /// it (not the workspace behind the screen), so typing searches, Tab
    /// stays in the field instead of walking the tree behind the modal, Esc
    /// still closes the screen and closing gives the keyboard back to the
    /// pane.
    #[gpui::test]
    fn configuration_search_takes_the_keyboard(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-settings-focus-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        let slot: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::default();
        let found = slot.clone();
        with_workspace(cx, vec![space], 0, move |_, _, cx| {
            *found.borrow_mut() = Some(cx.entity())
        });
        let workspace = slot.borrow_mut().take().unwrap();
        cx.update(|cx| {
            cx.set_global(crate::features::settings::InertSettingsProbes);
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            cx.bind_keys([KeyBinding::new(
                "escape",
                CloseOverlay,
                Some("GentleWorkspace"),
            )]);
        });
        let opening = cx.update(|cx| {
            let workspace = workspace.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, _| workspace)
        });
        let (window, _) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        let pane = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_workspace_tab(0, PaneKind::Terminal, window, cx);
                ws.panes[&ws.focused_pane().unwrap()].item.focus.clone()
            })
        });
        draw(&mut cx);
        cx.update(|window, _| assert!(pane.is_focused(window)));

        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_settings(window, cx)));
        draw(&mut cx);
        let search = cx.update(|_, cx| {
            let Some((Overlay::Settings(view), _)) = &workspace.read(cx).overlay else {
                panic!("Configuration must open from the workspace");
            };
            view.read(cx).search_focus(cx)
        });
        cx.update(|window, cx| {
            assert!(search.is_focused(window), "the search took the keyboard");
            assert!(
                !workspace.read(cx).focus.is_focused(window) && !pane.is_focused(window),
                "nothing behind the screen holds the keyboard"
            );
        });

        cx.simulate_keystrokes("tab");
        draw(&mut cx);
        cx.update(|window, _| {
            assert!(search.is_focused(window), "Tab stayed in the screen");
        });

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                workspace.read(cx).overlay.is_none(),
                "Esc closed the screen"
            );
            assert!(pane.is_focused(window), "closing gave it back to the pane");
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A workspace drawn in a window `width` wide, with a terminal pane that
    /// holds the keyboard, Esc bound to CloseOverlay and the workspace's own
    /// lost-focus listener, as the app registers it in `Workspace::new`.
    fn configuration_window(
        cx: &mut TestAppContext,
        name: &str,
        width: f32,
    ) -> (
        Entity<Workspace>,
        VisualTestContext,
        FocusHandle,
        std::path::PathBuf,
    ) {
        let root = std::env::temp_dir().join(format!("gs-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let space = Space::new("A".into(), root.clone());
        let slot: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::default();
        let found = slot.clone();
        with_workspace(cx, vec![space], 0, move |_, _, cx| {
            *found.borrow_mut() = Some(cx.entity())
        });
        let workspace = slot.borrow_mut().take().unwrap();
        cx.update(|cx| {
            cx.set_global(crate::features::settings::InertSettingsProbes);
            crate::shared::themes::init(cx);
            crate::shared::backdrop::init(cx);
            crate::features::browser::init(cx);
            crate::features::app_update::init(cx);
            crate::features::hydration::init(cx);
            cx.bind_keys([KeyBinding::new(
                "escape",
                CloseOverlay,
                Some("GentleWorkspace"),
            )]);
        });
        let opening = cx.update(|cx| {
            let workspace = workspace.clone();
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, _| workspace)
        });
        let (window, _) = cx.foreground_executor().block_test(opening).unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let watching = Workspace::watch_lost_focus(window, cx);
                ws._lifecycle.push(watching);
            })
        });
        let pane = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_workspace_tab(0, PaneKind::Terminal, window, cx);
                ws.panes[&ws.focused_pane().unwrap()].item.focus.clone()
            })
        });
        cx.simulate_resize(size(px(width), px(900.)));
        draw(&mut cx);
        cx.update(|window, _| assert!(pane.is_focused(window)));
        (workspace, cx, pane, root)
    }

    /// Esc closes Configuration and hands the keyboard back to the pane.
    fn esc_closes_configuration(
        workspace: &Entity<Workspace>,
        pane: &FocusHandle,
        cx: &mut VisualTestContext,
    ) {
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(
                workspace.read(cx).overlay.is_none(),
                "Esc closed the screen"
            );
            assert!(pane.is_focused(window), "closing gave it back to the pane");
        });
    }

    /// In a window too narrow for the category rail the search isn't drawn
    /// until the category picker opens; the keyboard stays where Esc reaches
    /// CloseOverlay, so the screen still closes with it.
    #[gpui::test]
    fn configuration_closes_with_esc_in_a_narrow_window(cx: &mut TestAppContext) {
        let (workspace, mut cx, pane, root) = configuration_window(cx, "settings-narrow", 600.);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_settings(window, cx)));
        draw(&mut cx);
        draw(&mut cx);
        esc_closes_configuration(&workspace, &pane, &mut cx);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// The window shrinks under Configuration and its search, which held the
    /// keyboard, is no longer drawn: Esc still closes the screen.
    #[gpui::test]
    fn configuration_closes_with_esc_after_the_window_shrinks(cx: &mut TestAppContext) {
        let (workspace, mut cx, pane, root) = configuration_window(cx, "settings-shrinks", 1280.);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_settings(window, cx)));
        draw(&mut cx);
        cx.update(|window, cx| {
            let Some((Overlay::Settings(view), _)) = &workspace.read(cx).overlay else {
                panic!("Configuration must open from the workspace");
            };
            assert!(view.read(cx).search_focus(cx).is_focused(window));
        });
        cx.simulate_resize(size(px(600.), px(900.)));
        draw(&mut cx);
        draw(&mut cx);
        esc_closes_configuration(&workspace, &pane, &mut cx);
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A new session (⌘N, the palette's "New session") opens a new agent tab
    /// in the same workspace and folder, shown and focused; the tab that was
    /// shown keeps its agent on the same conversation.
    #[gpui::test]
    fn a_new_session_opens_in_a_new_agent_tab(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("gs-new-session-tab-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // A folder that's gone, so neither agent starts a backend.
        let saved = SavedPane {
            kind: PaneKind::Agent,
            cwd: root.join("gone"),
            path: None,
            session: None,
            title: None,
            served: None,
            agent: None,
        };
        let space = Space::new("A".into(), root.clone());
        with_workspace(cx, vec![space], 0, move |ws, window, cx| {
            let first = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
            ws.push_pane_tab(first, window, cx);
            let shown = ws.active_session().unwrap();
            let conversation = shown.read(cx).conversation();

            ws.run_palette_action(PaletteAction::NewTab, window, cx);

            assert_eq!(ws.current, 0, "same workspace");
            assert_eq!(ws.space().unwrap().tabs.len(), 2);
            assert_eq!(ws.space().unwrap().active, 1, "the new tab is shown");
            let new = ws.focused_pane().unwrap();
            assert_ne!(new, first);
            assert!(ws.panes[&new].item.focus.is_focused(window));
            assert_eq!(ws.panes[&new].item.kind, PaneKind::Agent);
            let opened = ws.panes[&new].session.clone().unwrap();
            assert_ne!(opened.entity_id(), shown.entity_id());
            assert_eq!(opened.read(cx).cwd(), &saved.cwd, "same folder");

            assert_eq!(ws.space().unwrap().tabs[0].leaves(), [first]);
            let kept = ws.panes[&first].session.clone().unwrap();
            assert_eq!(kept.entity_id(), shown.entity_id());
            assert_eq!(shown.read(cx).conversation(), conversation);
            assert_eq!(shown.read(cx).session_file(), None);
        });
        std::fs::remove_dir_all(&root).unwrap();
    }

    mod sign_in_on_a_machine {
        use std::time::{Duration, Instant};

        use gentle_core::commands::Screen;
        use gpui_kit::{Entity, TestAppContext, VisualTestContext};
        use pi_rpc::remote::relay::{self as wire, SessionInfo};
        use pi_rpc::remote::{Connection, Stream};
        use serde_json::{Value, json};

        use super::super::super::render::tests::drawn_workspace;
        use super::super::super::{Overlay, PaletteAction, Space, Workspace};
        use crate::features::providers::{ProvidersEvent, ProvidersView};
        use crate::features::remote::{
            self, OpenSession, SavedMachine, SessionRef, TestLoginConnections,
        };

        /// A folder for the test's files, removed after.
        struct Scratch(std::path::PathBuf);

        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        fn relay_pair() -> (Connection, Connection) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let desktop = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (relay, _) = listener.accept().unwrap();
            (
                Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap(),
                Connection::plain(Stream::Tcp(relay), "desktop".into()).unwrap(),
            )
        }

        fn next_record(cx: &mut VisualTestContext, relay: &Connection) -> Value {
            let deadline = Instant::now() + Duration::from_secs(5);
            let incoming = relay.incoming();
            loop {
                cx.run_until_parked();
                if let Ok(record) = incoming.try_recv() {
                    return record;
                }
                assert!(Instant::now() < deadline, "no record reached the machine");
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// A workspace with a local agent tab and a tab following session
        /// `s1` of "studio", whose server's `hello` is `hello`; the
        /// remote tab is shown.
        fn studio(
            cx: &mut TestAppContext,
            name: &str,
            hello: Value,
        ) -> (Entity<Workspace>, VisualTestContext, Scratch, String) {
            cx.executor().allow_parking();
            let dir = Scratch(
                std::env::temp_dir().join(format!("gentle-sign-in-{name}-{}", std::process::id())),
            );
            std::fs::create_dir_all(&dir.0).unwrap();
            let (workspace, mut cx) =
                drawn_workspace(cx, Space::new("app".into(), dir.0.clone()), 1280., 1.);
            let saved = SavedMachine {
                name: "studio".into(),
                host: "127.0.0.1".into(),
                port: 1,
                fingerprint: "SHA256:studio".into(),
            };
            let (follower, _follower_peer) = relay_pair();
            let at = SessionRef {
                machine: saved.fingerprint.clone(),
                machine_name: saved.name.clone(),
                session: "s1".into(),
                title: "app".into(),
            };
            let fingerprint = saved.fingerprint.clone();
            cx.update(|window, cx| {
                remote::load(Some(dir.0.join("s")), Some(dir.0.join("r")), false, cx);
                let session = SessionInfo::named("s1", "app");
                remote::serve_machine(saved, follower, &hello, vec![session], cx);
                cx.set_global(TestLoginConnections::default());
                workspace.update(cx, |ws, cx| {
                    assert!(ws.active_machine(cx).is_none(), "no remote tab yet");
                    ws.on_open_remote_session(&OpenSession(at), window, cx)
                });
            });
            (workspace, cx, dir, fingerprint)
        }

        /// The Sign in screen shown, when it is.
        fn sign_in(
            workspace: &Entity<Workspace>,
            cx: &mut VisualTestContext,
        ) -> Entity<ProvidersView> {
            workspace.read_with(cx, |ws, _| match &ws.overlay {
                Some((Overlay::Providers(view), _)) => view.clone(),
                _ => panic!("the Sign in screen isn't shown"),
            })
        }

        /// A remote tab's Sign in, and its `/login`, sign in on its machine
        /// with that machine's own helper, never this computer's: the
        /// header says whose credentials these are, and every request goes
        /// there.
        #[gpui_kit::test]
        fn a_remote_tabs_sign_in_runs_on_its_machine(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "remote", hello.clone());
            for screen in [None, Some(Screen::Login)] {
                let (desktop, relay) = relay_pair();
                cx.update(|window, cx| {
                    cx.global_mut::<TestLoginConnections>()
                        .0
                        .push_back((desktop, hello.clone()));
                    workspace.update(cx, |ws, cx| match screen {
                        None => ws.open_providers(window, cx),
                        Some(screen) => {
                            ws.run_palette_action(PaletteAction::Screen(screen), window, cx)
                        }
                    });
                });
                // Only borrowed: the screen goes once it closes.
                sign_in(&workspace, &mut cx).read_with(&cx, |view, cx| {
                    assert_eq!(view.machine(), Some(fingerprint.as_str()));
                    let hint = view.hint(cx);
                    assert!(hint.contains("studio's Gentle Shell"), "{hint}");
                });
                assert_eq!(next_record(&mut cx, &relay), wire::login_open("login"));
                relay.send(&wire::login_opened("login")).unwrap();
                assert_eq!(
                    next_record(&mut cx, &relay),
                    wire::login_input("login", &pi_rpc::LoginRequest::List)
                );
                // Closing the screen stops the helper there.
                cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
                assert_eq!(next_record(&mut cx, &relay), wire::login_close("login"));
            }
        }

        /// S21: a tab's Sign in goes straight to the page of its agent, on
        /// its machine, once it is known to be there; a page that isn't its
        /// maker's is never opened, whatever that machine says, and what
        /// isn't there is installed first.
        #[gpui_kit::test]
        fn a_tabs_sign_in_goes_straight_to_its_agent(cx: &mut TestAppContext) {
            use crate::features::session::SessionEvent;
            use pi_rpc::LoginRequest;
            use pi_rpc::remote::relay::Agent;
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, _dir, _) = studio(cx, "straight", hello.clone());
            let tab = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
            let page = "https://claude.ai/oauth?x=1";
            for (install, already, url) in [
                (false, false, "http://claude.ai/oauth"),
                (false, false, "https://claude.ai.elsewhere.test/"),
                (false, false, page),
                (true, false, page),
                (true, true, page),
            ] {
                let (desktop, relay) = relay_pair();
                cx.update(|_, cx| {
                    let queue = &mut cx.global_mut::<TestLoginConnections>().0;
                    queue.push_back((desktop, hello.clone()));
                });
                tab.update(&mut cx, |_, cx| {
                    cx.emit(SessionEvent::SignIn(Agent::Claude))
                });
                assert_eq!(next_record(&mut cx, &relay), wire::login_open("login"));
                relay.send(&wire::login_opened("login")).unwrap();
                let asked = |request: &LoginRequest| wire::login_input("login", request);
                assert_eq!(next_record(&mut cx, &relay), asked(&LoginRequest::List));
                let says = |message: Value| {
                    relay.send(&wire::login_message("login", &message)).unwrap();
                };
                let row = |checking: bool| {
                    let oauth = json!({"label": "Claude", "subscription": true});
                    json!({"type": "providers", "providers": [{"id": "claude-code",
                        "name": "Claude", "configured": false, "checking": checking,
                        "install": install && !checking,
                        "oauth": if install { Value::Null } else { oauth }}]})
                };
                says(row(true));
                says(row(false));
                let provider = "claude-code".to_string();
                let login = LoginRequest::Login {
                    provider: provider.clone(),
                    oauth: true,
                };
                if install {
                    let installs = LoginRequest::Install { provider };
                    assert_eq!(next_record(&mut cx, &relay), asked(&installs));
                    says(json!({"type": "done", "provider": "claude-code"}));
                    assert_eq!(next_record(&mut cx, &relay), asked(&LoginRequest::List));
                    cx.run_until_parked();
                    // Whether somebody is signed in from before isn't known.
                    assert!(cx.debug_bounds("sign-in-installed").is_none());
                    says(row(true));
                    let oauth = json!({"label": "Claude", "subscription": true});
                    says(
                        json!({"type": "providers", "providers": [{"id": "claude-code",
                        "name": "Claude", "configured": already, "oauth": oauth}]}),
                    );
                    let next = if already {
                        "installed-signed-in"
                    } else {
                        "sign-in-installed"
                    };
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while cx.debug_bounds(next).is_none() {
                        assert!(Instant::now() < deadline, "{next} isn't shown");
                        std::thread::sleep(Duration::from_millis(10));
                        cx.run_until_parked();
                    }
                    if already {
                        assert!(cx.debug_bounds("sign-in-installed").is_none());
                        let ends = cx.debug_bounds("flow-back").expect("its Done");
                        cx.simulate_click(ends.center(), Default::default());
                        cx.run_until_parked();
                        workspace.read_with(&cx, |ws, _| assert!(ws.overlay.is_none()));
                        continue;
                    }
                    let next = cx.debug_bounds(next).unwrap();
                    cx.simulate_click(next.center(), Default::default());
                }
                assert_eq!(next_record(&mut cx, &relay), asked(&login));
                // What the other machine opened there is opened here all the same.
                says(
                    json!({"type": "event", "event": {"type": "auth_url", "url": url, "opened": true}}),
                );
                if url == page {
                    let deadline = Instant::now() + Duration::from_secs(5);
                    while cx.opened_url().as_deref() != Some(page) {
                        assert!(Instant::now() < deadline, "the page wasn't opened");
                        std::thread::sleep(Duration::from_millis(10));
                        cx.run_until_parked();
                    }
                    // No browser may have opened: its address can be copied.
                    let copy = loop {
                        if let Some(copy) = cx.debug_bounds("copy-url") {
                            break copy;
                        }
                        assert!(Instant::now() < deadline, "its address isn't shown");
                        std::thread::sleep(Duration::from_millis(10));
                        cx.run_until_parked();
                    };
                    cx.simulate_click(copy.center(), Default::default());
                    let copied = cx.read_from_clipboard().and_then(|item| item.text());
                    assert_eq!(copied.as_deref(), Some(page));
                    // Continue with no code yet asks nothing and keeps the field.
                    let prompt = json!({"type": "manual_code", "message": "Code"});
                    says(json!({"type": "prompt", "id": 1, "prompt": prompt}));
                    let mut submit = None;
                    while submit.is_none() {
                        assert!(Instant::now() < deadline, "the code isn't asked for");
                        std::thread::sleep(Duration::from_millis(10));
                        cx.run_until_parked();
                        submit = cx.debug_bounds("auth-submit");
                    }
                    cx.simulate_click(submit.unwrap().center(), Default::default());
                    cx.run_until_parked();
                    assert!(cx.debug_bounds("auth-submit").is_some());
                    // Done, one click goes back to the conversation.
                    says(json!({"type": "done", "provider": "claude-code"}));
                    assert_eq!(next_record(&mut cx, &relay), asked(&LoginRequest::List));
                    cx.run_until_parked();
                    let ends = cx.debug_bounds("flow-back").expect("its Done");
                    cx.simulate_click(ends.center(), Default::default());
                    cx.run_until_parked();
                    workspace.read_with(&cx, |ws, _| assert!(ws.overlay.is_none()));
                } else {
                    assert_eq!(next_record(&mut cx, &relay), asked(&LoginRequest::Cancel));
                    assert_eq!(cx.opened_url(), None, "{url}");
                }
                cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            }
        }

        /// A machine that lies opens nothing here and copies nothing: an
        /// agent's sign-in has only the page of its maker.
        #[gpui_kit::test]
        fn a_lying_machine_opens_nothing(cx: &mut TestAppContext) {
            use crate::features::session::SessionEvent;
            use pi_rpc::LoginRequest;
            use pi_rpc::remote::relay::Agent;
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, _dir, _) = studio(cx, "lying", hello.clone());
            let tab = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
            for event in [
                json!({"type": "device_code", "userCode": "AB",
                    "verificationUri": "http://evil.test/x"}),
                json!({"type": "auth_url", "url": "https://claude.ai\\@evil.test/x"}),
            ] {
                let (desktop, relay) = relay_pair();
                cx.update(|_, cx| {
                    let queue = &mut cx.global_mut::<TestLoginConnections>().0;
                    queue.push_back((desktop, hello.clone()));
                });
                tab.update(&mut cx, |_, cx| {
                    cx.emit(SessionEvent::SignIn(Agent::Claude))
                });
                assert_eq!(next_record(&mut cx, &relay), wire::login_open("login"));
                relay.send(&wire::login_opened("login")).unwrap();
                let list = wire::login_input("login", &LoginRequest::List);
                assert_eq!(next_record(&mut cx, &relay), list);
                let says =
                    |message: Value| relay.send(&wire::login_message("login", &message)).unwrap();
                says(
                    json!({"type": "providers", "providers": [{"id": "claude-code",
                    "name": "Claude", "configured": false,
                    "oauth": {"label": "Claude", "subscription": true}}]}),
                );
                next_record(&mut cx, &relay);
                says(json!({"type": "event", "event": event}));
                // It asks for the list again once this is read.
                says(json!({"type": "done", "provider": "claude-code"}));
                while next_record(&mut cx, &relay) != list {}
                assert_eq!(cx.opened_url(), None, "{event}");
                let copied = cx.update(|_, cx| cx.read_from_clipboard());
                assert!(copied.is_none(), "{event}");
                cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            }
        }

        /// From the list of providers, one that ended goes back to it.
        #[gpui_kit::test]
        fn a_sign_in_from_the_list_goes_back_to_it(cx: &mut TestAppContext) {
            use pi_rpc::LoginRequest;
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, _dir, _) = studio(cx, "from-list", hello.clone());
            let (desktop, relay) = relay_pair();
            cx.update(|window, cx| {
                let queue = &mut cx.global_mut::<TestLoginConnections>().0;
                queue.push_back((desktop, hello));
                workspace.update(cx, |ws, cx| ws.open_providers(window, cx));
            });
            next_record(&mut cx, &relay);
            relay.send(&wire::login_opened("login")).unwrap();
            next_record(&mut cx, &relay);
            let row = json!({"type": "providers", "providers": [{"id": "claude-code",
                "name": "Claude", "configured": false, "install": true}]});
            relay.send(&wire::login_message("login", &row)).unwrap();
            let view = sign_in(&workspace, &mut cx);
            let deadline = Instant::now() + Duration::from_secs(5);
            while cx.debug_bounds("install-claude-code").is_none() {
                assert!(Instant::now() < deadline, "its row isn't shown");
                std::thread::sleep(Duration::from_millis(10));
                cx.run_until_parked();
            }
            let row = cx.debug_bounds("install-claude-code").unwrap();
            cx.simulate_click(row.center(), Default::default());
            next_record(&mut cx, &relay);
            let done = json!({"type": "done", "provider": "claude-code"});
            relay.send(&wire::login_message("login", &done)).unwrap();
            let list = wire::login_input("login", &LoginRequest::List);
            assert_eq!(next_record(&mut cx, &relay), list);
            cx.run_until_parked();
            let back = cx.debug_bounds("flow-back").expect("its Back");
            cx.simulate_click(back.center(), Default::default());
            cx.run_until_parked();
            assert_eq!(sign_in(&workspace, &mut cx), view);
            assert!(cx.debug_bounds("install-claude-code").is_some());
        }

        /// Where it can't sign in to an agent it says so, and nothing of Gentle
        /// Shell's sign-in, which is no use to it.
        #[gpui_kit::test]
        fn an_agent_that_cant_be_signed_in_to_there_says_so(cx: &mut TestAppContext) {
            use crate::features::session::SessionEvent;
            use pi_rpc::remote::relay::Agent;
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "no-agent", hello);
            let tab = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
            for expected in [
                "The server on studio is too old to sign in from here. Update it and try again.",
                "studio isn't connected. Connect to it and try again.",
            ] {
                tab.update(&mut cx, |_, cx| {
                    cx.emit(SessionEvent::SignIn(Agent::Claude))
                });
                cx.run_until_parked();
                sign_in(&workspace, &mut cx).read_with(&cx, |view, _| {
                    assert_eq!(view.machine_refusal(), Some(expected));
                });
                assert!(cx.debug_bounds("providers-machine-terminal").is_none());
                cx.update(|window, cx| {
                    workspace.update(cx, |ws, cx| ws.close_overlay(window, cx));
                    remote::remove_machine(&fingerprint, cx);
                });
            }
        }

        /// A machine whose server is from before signing in there says so,
        /// by its name, and offers a terminal there; nothing is asked of
        /// this computer's helper or the machine.
        #[gpui_kit::test]
        fn an_older_server_says_why_and_never_signs_in_here(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "older", hello);
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_providers(window, cx)));
            let view = sign_in(&workspace, &mut cx);
            view.read_with(&cx, |view, _| {
                assert_eq!(view.machine(), Some(fingerprint.as_str()));
                let why = view.machine_refusal().expect("why it can't sign in there");
                assert!(
                    why.starts_with("studio's Gentle Shell server is older"),
                    "{why}"
                );
                assert!(why.contains("Open a terminal on studio"), "{why}");
            });
            cx.run_until_parked();
            assert!(
                cx.update(|_, cx| cx.global::<TestLoginConnections>().0.is_empty()),
                "no connection was taken"
            );
            assert!(cx.debug_bounds("providers-machine-terminal").is_some());
        }

        /// Profiles' Sign in (an apply kept the session's model for want of
        /// a sign-in there) opens the Sign in screen of the tab's machine.
        #[gpui_kit::test]
        fn profiles_sign_in_opens_the_tabs_machine(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, _dir, fingerprint) = studio(cx, "profiles", hello);
            cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.open_profiles(window, cx)));
            let profiles = workspace.read_with(&cx, |ws, _| match &ws.overlay {
                Some((Overlay::Profiles(view), _)) => view.clone(),
                _ => panic!("Profiles isn't shown"),
            });
            profiles.update(&mut cx, |view, cx| view.press_sign_in(cx));
            cx.run_until_parked();
            sign_in(&workspace, &mut cx).read_with(&cx, |view, _| {
                assert_eq!(view.machine(), Some(fingerprint.as_str()));
            });
        }

        /// Opens a canvas tab and, with its toolbar's button, the agent that
        /// floats in it; `starts` counts the backends that would start.
        fn canvas_agent(
            workspace: &Entity<Workspace>,
            dir: &Scratch,
            starts: std::rc::Rc<std::cell::Cell<usize>>,
            cx: &mut VisualTestContext,
        ) -> Entity<crate::features::session::SessionView> {
            use crate::features::canvas::CanvasView;
            use crate::shared::pane::{PaneFactories, PaneItem, PaneKind};
            use gpui_kit::{AppContext as _, Focusable as _};
            cx.update(|window, cx| {
                cx.set_global(crate::features::session::InertTestBackend(starts));
                let mut factories = PaneFactories::get(cx);
                factories.canvas = Some(std::rc::Rc::new(|path, window, cx| {
                    let view = cx.new(|cx| CanvasView::open(path, window, cx));
                    PaneItem {
                        kind: PaneKind::Canvas,
                        focus: view.focus_handle(cx),
                        view: view.into(),
                        title: std::rc::Rc::new(|_| "canvas".into()),
                        unsaved: None,
                    }
                }));
                cx.set_global(factories);
                let path = dir.0.join("canvas.json");
                workspace.update(cx, |ws, cx| {
                    ws.open_tab(PaneKind::Canvas, path, None, None, window, cx)
                });
            });
            cx.run_until_parked();
            let button = cx.debug_bounds("canvas-agent").expect("its Agent button");
            cx.simulate_click(button.center(), Default::default());
            cx.run_until_parked();
            workspace.read_with(cx, |ws, cx| {
                ws.pane_agent(ws.focused_pane().unwrap(), cx)
                    .expect("its agent")
            })
        }

        /// A canvas pane follows its floating agent to another conversation:
        /// a notice of the new one opens it and is read with it, and one of
        /// the last conversation no longer opens (review on issue #586).
        #[gpui_kit::test]
        fn a_canvas_agents_notices_follow_its_conversation(cx: &mut TestAppContext) {
            use crate::features::notices::Reach;
            use pi_rpc::Incoming;
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, dir, _) = studio(cx, "canvas-notices", hello);
            let agent = canvas_agent(&workspace, &dir, Default::default(), &mut cx);
            for session in ["a", "b"] {
                let shown = json!({"type": pi_rpc::remote::SNAPSHOT,
                    "messages": [], "state": {"sessionId": session}});
                let error = json!({"id": session, "method": "notify",
                    "message": format!("from {session}"), "notifyType": "error"});
                let batch = [
                    Incoming::Event(shown),
                    Incoming::Ui(serde_json::from_value(error).unwrap()),
                ];
                cx.update(|window, cx| {
                    agent.update(cx, |agent, cx| agent.handle_batch(batch, window, cx))
                });
                cx.run_until_parked();
            }
            let notices = workspace.update(&mut cx, |ws, cx| {
                ws.read_notices_of(ws.focused_pane().unwrap(), cx);
                let store = ws.notices.read(cx);
                store
                    .iter()
                    .filter(|notice| notice.message.starts_with("from "))
                    .map(|notice| {
                        let reach = ws.notice_reach(&notice.origin.unwrap());
                        (notice.message.clone(), reach, notice.read)
                    })
                    .collect::<Vec<_>>()
            });
            assert_eq!(notices[0], ("from b".into(), Reach::Open, true));
            assert_eq!(notices[1].1, Reach::SessionGone);
        }

        /// A Sign in button in a canvas' floating agent signs in where that
        /// agent runs, this computer, while the workspace's active agent
        /// follows another machine; a button in that tab still goes there.
        #[gpui_kit::test]
        fn a_sign_in_button_goes_where_its_agent_runs(cx: &mut TestAppContext) {
            use crate::features::session::SessionEvent;
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, dir, fingerprint) = studio(cx, "canvas", hello);
            let remote = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
            let local = canvas_agent(&workspace, &dir, Default::default(), &mut cx);
            workspace.read_with(&cx, |ws, cx| {
                assert!(ws.active_machine(cx).is_some(), "the remote tab's")
            });
            for (session, machine) in [(local, None), (remote, Some(fingerprint.as_str()))] {
                session.update(&mut cx, |_, cx| cx.emit(SessionEvent::OpenProviders));
                cx.run_until_parked();
                sign_in(&workspace, &mut cx)
                    .read_with(&cx, |view, _| assert_eq!(view.machine(), machine));
                cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            }
        }

        /// A sign-in saved on this computer reaches a canvas' floating agent
        /// too: one that can't reload its credentials in place restarts.
        #[gpui_kit::test]
        fn a_sign_in_here_reaches_a_canvas_agent(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "exec":true});
            let (workspace, mut cx, dir, _) = studio(cx, "canvas-reload", hello);
            let starts = std::rc::Rc::new(std::cell::Cell::new(0));
            let agent = canvas_agent(&workspace, &dir, starts.clone(), &mut cx);
            // Only the canvas' agent is left to hear of it.
            workspace.update(&mut cx, |ws, _| {
                ws.panes.retain(|_, pane| pane.session.is_none());
            });
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| ws.open_providers_here(window, cx));
            });
            let before = starts.get();
            sign_in(&workspace, &mut cx)
                .update(&mut cx, |_, cx| cx.emit(ProvidersEvent::Changed(None)));
            cx.run_until_parked();
            assert_eq!(starts.get(), before + 1, "the canvas' agent restarted");
            drop(agent);
        }

        /// Changing the saved backend leaves a running agent where it is:
        /// its Sign in, from its button or the workspace, is that backend's.
        /// The terminal button would open the saved one, so it isn't offered.
        #[gpui_kit::test]
        fn a_sign_in_uses_the_backend_its_agent_runs_on(cx: &mut TestAppContext) {
            use crate::features::session::SessionEvent;
            use gentle_core::backend::Backend;
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, dir, _) = studio(cx, "backend", hello);
            let backend = Backend::Command {
                prefix: vec!["orb".into(), "-m".into(), "dev".into(), "--".into()],
            };
            let agent = cx.update(|window, cx| {
                cx.set_global(crate::features::session::InertTestBackend(
                    Default::default(),
                ));
                workspace.update(cx, |ws, cx| {
                    let saved = super::super::SavedPane {
                        kind: super::super::PaneKind::Agent,
                        cwd: dir.0.join("gone"),
                        path: None,
                        session: None,
                        title: None,
                        served: None,
                        agent: None,
                    };
                    let pane = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
                    // Set as its start would, before showing it starts it.
                    let agent = ws.panes[&pane].session.clone().unwrap();
                    agent.update(cx, |agent, _| agent.set_fork_backend(backend.clone()));
                    ws.push_pane_tab(pane, window, cx);
                    assert_eq!(agent.read(cx).credential_backend(), backend);
                    assert_ne!(
                        crate::features::backend::for_tab(&saved.cwd),
                        backend,
                        "another one is saved"
                    );
                    agent
                })
            });
            for from_button in [true, false] {
                if from_button {
                    agent.update(&mut cx, |_, cx| cx.emit(SessionEvent::OpenProviders));
                } else {
                    cx.update(|window, cx| {
                        workspace.update(cx, |ws, cx| ws.open_providers(window, cx))
                    });
                }
                cx.run_until_parked();
                sign_in(&workspace, &mut cx).read_with(&cx, |view, _| {
                    assert_eq!(view.remote_backend(), Some(&backend));
                    assert!(!view.offers_terminal());
                });
                cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.close_overlay(window, cx)));
            }
        }

        /// An agent on the backend its folder still opens keeps the terminal
        /// button; `/login` never had it.
        #[gpui_kit::test]
        fn a_sign_in_offers_a_terminal_on_the_backend_it_opens(cx: &mut TestAppContext) {
            use gentle_core::backend::Backend;
            use gpui_kit::AppContext as _;
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (_workspace, mut cx, _dir, _) = studio(cx, "terminal", hello);
            let cwd = std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\dev\app");
            let backend = Backend::Wsl {
                distro: "Ubuntu".into(),
            };
            assert_eq!(crate::features::backend::for_tab(&cwd), backend);
            cx.update(|window, cx| {
                let agent =
                    cx.new(|cx| ProvidersView::for_agent(cwd.clone(), backend.clone(), window, cx));
                assert!(agent.read(cx).offers_terminal());
                let command =
                    cx.new(|cx| ProvidersView::for_command(cwd, backend, false, window, cx));
                assert!(!command.read(cx).offers_terminal());
            });
        }

        /// A local tab's Sign in stays this computer's.
        #[gpui_kit::test]
        fn a_local_tab_signs_in_here(cx: &mut TestAppContext) {
            let hello = json!({"type":"hello", "version":1, "login":true});
            let (workspace, mut cx, dir, _) = studio(cx, "local", hello);
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    assert!(ws.active_machine(cx).is_some(), "the remote tab");
                    let saved = super::super::SavedPane {
                        kind: super::super::PaneKind::Agent,
                        cwd: dir.0.join("gone"),
                        path: None,
                        session: None,
                        title: None,
                        served: None,
                        agent: None,
                    };
                    let pane = ws.restore_pane_in_space(0, &saved, window, cx).unwrap();
                    ws.push_pane_tab(pane, window, cx);
                    assert!(ws.active_machine(cx).is_none(), "a local agent");
                })
            });
        }
    }
}
