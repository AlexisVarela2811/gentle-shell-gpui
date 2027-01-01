//! Execute typed CLI commands on the live GPUI workspace.

use gentle_core::workspace_commands::{self as protocol, Command, Output, Reply, WorkspaceInfo};
use pi_rpc::workspace_ipc::{Create, CreateOutcome, Rename, RenameOutcome, SelectedWorkspace};

use super::*;

impl Workspace {
    pub(crate) fn guarded_workspace_create(
        &mut self,
        request: Create,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> CreateOutcome {
        use CreateOutcome::{Conflict, Invalid, Selected, Unavailable};

        let (name, root, existing) = match request {
            Create::Named { name } => {
                if !protocol::valid_name(&name) {
                    return Invalid;
                }
                if self.workspace_name_taken(&name, None) {
                    return Conflict;
                }
                let Some(root) = self.host_workspace_cwd(window, cx) else {
                    return Conflict;
                };
                let Ok(root) = command_root(root) else {
                    return Conflict;
                };
                (Some(name), root, None)
            }
            Create::Folder { root } => {
                let Ok(root) = command_root(root.into()) else {
                    return Invalid;
                };
                let existing = workspaces::find_root(self.spaces.iter().map(|s| &s.root), &root);
                (None, root, existing)
            }
        };
        // A normal switch commits an inline rename. Don't fold that separate
        // edit into this operation or let it change the name being returned.
        if self.workspace_rename.is_some() {
            return Conflict;
        }
        let Some(root_text) = existing
            .map_or(root.as_path(), |index| self.spaces[index].root.as_path())
            .to_str()
            .map(str::to_owned)
        else {
            return Conflict;
        };
        if !crate::shared::data_dir::app().is_some_and(|dir| dir.is_dir()) {
            return Unavailable;
        }
        let index = existing.unwrap_or_else(|| self.push_space(name, root));
        if self
            .save_workspace_selection(index, existing.is_none(), window, cx)
            .is_err()
        {
            return Unavailable;
        }
        Selected(SelectedWorkspace {
            name: self.spaces[index].name.clone(),
            root: root_text,
        })
    }

    fn host_workspace_cwd(&self, window: &Window, cx: &App) -> Option<PathBuf> {
        if self.floating_terminal_visible()
            && let Some(float) = &self.floating_terminal
            && float.view.focus_handle(cx).is_focused(window)
        {
            let terminal = float.view.read(cx);
            if !terminal.is_host_pty() {
                return None;
            }
            if let Some(cwd) = terminal.shell_cwd() {
                return Some(cwd);
            }
            // With no floating-shell cwd, the palette uses the pane beneath
            // it (or the workspace root when there is no pane).
        }
        let Some(pane) = self.focused_pane().and_then(|id| self.panes.get(&id)) else {
            return self.space().map(|space| space.root.clone());
        };
        if pane
            .session
            .as_ref()
            .is_some_and(|view| view.read(cx).is_remote())
            || pane.machine_folder(cx).is_some()
        {
            return None;
        }
        if pane.item.kind == PaneKind::Terminal && !pane.terminal_view()?.read(cx).is_host_pty() {
            return None;
        }
        // Only a verified host terminal may use the palette's launch-folder
        // fallback when it has no cached cwd. The caller checks the directory.
        Some(self.pane_cwd(pane, cx))
    }

    pub(crate) fn guarded_workspace_rename(
        &mut self,
        request: Rename,
        cx: &mut Context<Self>,
    ) -> RenameOutcome {
        use RenameOutcome::{Conflict, Invalid, Renamed, Unavailable};

        if request.name.is_empty()
            || request.root.is_empty()
            || !protocol::valid_name(&request.new_name)
        {
            return Invalid;
        }
        // The guard is an exact match on the live space, not a filesystem lookup
        // or the CLI's intentionally case-insensitive name lookup.
        let root = std::ffi::OsStr::new(&request.root);
        let mut matches = self
            .spaces
            .iter()
            .enumerate()
            .filter(|(_, space)| space.name == request.name && space.root.as_os_str() == root);
        let Some((index, _)) = matches.next() else {
            return Conflict;
        };
        if matches.next().is_some() || self.workspace_name_taken(&request.new_name, Some(index)) {
            return Conflict;
        }
        let previous = self
            .replace_workspace_name(index, &request.new_name)
            .unwrap();
        // Acknowledge only after the normal atomic save. Do not enqueue a
        // deferred save for this operation; restore the live name on failure.
        if workspaces::save(&self.snapshot(cx)).is_err() {
            self.spaces[index].name = previous;
            return Unavailable;
        }
        cx.notify();
        Renamed
    }

    pub(crate) fn workspace_command(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Reply {
        let covers = matches!(command, Command::OpenTab { .. }) && !self.stays_home(&command);
        if covers && self.floating_terminal_visible() {
            // Uncover the destination before it takes focus. Keep the entire
            // float until the save succeeds so an error can return to it.
            let float = self.floating_terminal.take().unwrap();
            let reply = self.apply_workspace_command(command, window, cx);
            if reply.is_err() {
                float.view.focus_handle(cx).focus(window, cx);
            }
            self.floating_terminal = Some(float);
            if reply.is_ok() {
                self.dismiss_floating_terminal(cx);
            }
            return reply;
        }
        self.apply_workspace_command(command, window, cx)
    }

    /// Whether `command` leaves the Command center on screen: an agent opens
    /// a session, which shows there.
    fn stays_home(&self, command: &Command) -> bool {
        let session = matches!(
            command,
            Command::OpenTab {
                kind: protocol::TabKind::Agent,
                by_agent: true,
                ..
            }
        );
        session && self.home.is_some()
    }

    fn apply_workspace_command(
        &mut self,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Reply {
        let stays = self.stays_home(&command);
        let message = match command {
            Command::OpenTab { root, .. } if stays => {
                let space = self.workspace_at(command_root(root)?, cx);
                self.open_session_behind(space, None, window, cx);
                format!("Opened tab in '{}'", self.spaces[space].name)
            }
            Command::OpenTab { kind, root, .. } => {
                let root = command_root(root)?;
                if self.overlay.is_some() {
                    self.on_close_overlay(&CloseOverlay, window, cx);
                    if self.overlay.is_some() {
                        return Err(
                            "Setup is busy; wait for it to finish before opening a tab.".into()
                        );
                    }
                }
                let kind = match kind {
                    protocol::TabKind::Terminal => PaneKind::Terminal,
                    protocol::TabKind::Agent => PaneKind::Agent,
                };
                let pane = self
                    .new_pane(kind, root.clone(), None, None, window, cx)
                    .ok_or("Could not open the requested pane.")?;
                self.show_folder(root, window, cx);
                self.push_pane_tab(pane, window, cx);
                window.activate_window();
                cx.activate(true);
                format!("Opened tab in '{}'", self.spaces[self.current].name)
            }
            Command::Create { name, root } => {
                self.check_workspace_name(&name, None)?;
                let root = command_root(root)?;
                self.create_workspace(Some(name.clone()), root, window, cx);
                window.activate_window();
                format!("Created workspace '{name}'")
            }
            Command::Switch { name } => {
                let index = self.workspace_index(&name)?;
                self.switch_workspace(index, window, cx);
                window.activate_window();
                format!("Switched to workspace '{}'", self.spaces[index].name)
            }
            Command::Rename { name, new_name } => {
                let index = self.workspace_index(&name)?;
                self.check_workspace_name(&new_name, Some(index))?;
                self.rename_workspace(index, new_name.clone(), cx);
                format!("Renamed workspace '{name}' to '{new_name}'")
            }
            Command::SetRoot { name, root } => {
                let index = self.workspace_index(&name)?;
                let root = command_root(root)?;
                if index == self.current {
                    self.set_root(root.clone(), cx);
                } else {
                    self.spaces[index].root = root.clone();
                    self.schedule_save(cx);
                    cx.notify();
                }
                format!("Workspace '{name}' root: {}", root.display())
            }
            Command::Remove { name, force } => {
                if !force {
                    return Err(
                        "Removal closes tabs and stops agents; use --force to confirm".into(),
                    );
                }
                if self.spaces.len() < 2 {
                    return Err("Cannot remove the last workspace".into());
                }
                let index = self.workspace_index(&name)?;
                self.delete_workspace(index, window, cx);
                format!("Removed workspace '{name}' (files and conversations kept)")
            }
            Command::List => return protocol::select(self.workspace_infos(), false),
            Command::Current => return protocol::select(self.workspace_infos(), true),
        };
        // Acknowledge only after the mutation and its snapshot have been saved.
        // The existing debounce may save the same (or newer) state later.
        self.persist_snapshot(cx)
            .map_err(|error| format!("Change applied in Desktop, but saving failed: {error}"))?;
        Ok(Output::Message(message))
    }

    fn workspace_infos(&self) -> Vec<WorkspaceInfo> {
        self.spaces
            .iter()
            .enumerate()
            .map(|(index, space)| WorkspaceInfo {
                name: space.name.clone(),
                root: space.root.clone(),
                active: self.current == index,
                tabs: space.tabs.len(),
            })
            .collect()
    }

    fn workspace_index(&self, name: &str) -> Result<usize, String> {
        self.spaces
            .iter()
            .position(|space| space.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("Workspace '{name}' not found"))
    }

    fn check_workspace_name(&self, name: &str, except: Option<usize>) -> Result<(), String> {
        if !protocol::valid_name(name) {
            return Err(
                "Workspace name must be non-empty, trimmed and contain no control characters"
                    .into(),
            );
        }
        if self.workspace_name_taken(name, except) {
            return Err(format!("Workspace '{name}' already exists"));
        }
        Ok(())
    }

    fn workspace_name_taken(&self, name: &str, except: Option<usize>) -> bool {
        self.spaces
            .iter()
            .enumerate()
            .any(|(index, space)| Some(index) != except && space.name.eq_ignore_ascii_case(name))
    }
}

fn command_root(root: PathBuf) -> Result<PathBuf, String> {
    if !root.is_absolute() || !root.is_dir() {
        return Err(format!(
            "Not an existing absolute directory: {}",
            root.display()
        ));
    }
    dunce::canonicalize(&root).map_err(|error| format!("Cannot open {}: {error}", root.display()))
}

#[cfg(test)]
mod tests {
    use super::{
        Category, Command, Create, CreateOutcome, Output, Overlay, PaneKind, PaneTree, Rename,
        RenameOutcome, SessionView, Space, Workspace, protocol, workspaces,
    };
    use crate::features::workspace::menu::WorkspaceMenuSource;
    use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
    use pi_rpc::workspace_ipc::SelectedWorkspace;
    use std::path::Path;

    fn named(name: &str) -> Create {
        Create::Named { name: name.into() }
    }

    fn folder(root: &Path) -> Create {
        Create::Folder {
            root: root.to_str().unwrap().into(),
        }
    }

    fn selected(name: &str, root: &Path) -> CreateOutcome {
        CreateOutcome::Selected(SelectedWorkspace {
            name: name.into(),
            root: root.to_str().unwrap().into(),
        })
    }

    #[gpui::test]
    fn guarded_workspace_create_selects_native_names_and_roots_without_starting_tabs(
        cx: &mut TestAppContext,
    ) {
        if super::super::view::tests::isolated(
            "features::workspace::commands::tests::guarded_workspace_create_selects_native_names_and_roots_without_starting_tabs",
        ) {
            return;
        }
        let root = dunce::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let focused = root.join("focused");
        let saved_root = root.join("existing");
        let new_root = root.join("alias");
        for folder in [&focused, &saved_root, &new_root] {
            std::fs::create_dir(folder).unwrap();
        }
        let stored = saved_root.join("..").join("existing");
        let mut active = super::super::tab_panel::tests::space_with("Main", &[1]);
        active.root = root.clone();
        let mut first = super::super::tab_panel::tests::space_with("Alias", &[2]);
        first.root = stored.clone();
        let spaces = vec![
            active,
            first,
            Space::new("Second".into(), saved_root.clone()),
        ];
        super::super::tab_panel::tests::with_workspace(cx, spaces, 0, move |ws, window, cx| {
            let pane = ws.new_agent_pane(focused.clone(), None, None, false, window, cx);
            ws.spaces[0].tabs[0]
                .state
                .set_built(PaneTree::Leaf(pane), pane);
            let before = ws.workspace_command(Command::List, window, cx).unwrap();
            let file = crate::shared::data_dir::app()
                .unwrap()
                .join("workspaces.json");
            workspaces::save(&ws.snapshot(cx)).unwrap();
            let saved = std::fs::read(&file).unwrap();
            let missing = root.join("missing");
            let not_directory = root.join("file");
            std::fs::write(&not_directory, "not a directory").unwrap();
            for (request, outcome) in [
                (named("mAIN"), CreateOutcome::Conflict),
                (named(""), CreateOutcome::Invalid),
                (named(" bad "), CreateOutcome::Invalid),
                (named("bad\nname"), CreateOutcome::Invalid),
                (folder(Path::new("relative")), CreateOutcome::Invalid),
                (folder(&missing), CreateOutcome::Invalid),
                (folder(&not_directory), CreateOutcome::Invalid),
            ] {
                assert_eq!(ws.guarded_workspace_create(request, window, cx), outcome);
                assert_eq!(
                    ws.workspace_command(Command::List, window, cx).unwrap(),
                    before
                );
                assert_eq!(std::fs::read(&file).unwrap(), saved);
                assert!(!missing.exists());
            }

            for (request, name, path, count, tabs) in [
                (named("Typed"), "Typed", &focused, 4, 0),
                (named("Fallback"), "Fallback", &focused, 5, 0),
                (folder(&saved_root), "Alias", &stored, 5, 1),
                (folder(&new_root), "alias 2", &new_root, 6, 0),
            ] {
                assert_eq!(
                    ws.guarded_workspace_create(request, window, cx),
                    selected(name, path)
                );
                let Output::Workspaces(list) =
                    ws.workspace_command(Command::List, window, cx).unwrap()
                else {
                    panic!("expected workspace list");
                };
                assert_eq!(list.len(), count);
                let live = list.iter().find(|info| info.active).unwrap();
                assert_eq!(
                    (live.name.as_str(), &live.root, live.tabs),
                    (name, path, tabs)
                );
                let state = workspaces::load();
                let disk = &state.workspaces[state.current];
                assert_eq!(
                    (disk.name.as_str(), &disk.root, disk.tabs.len()),
                    (name, path, tabs)
                );
                assert_eq!(
                    state.recent_folders.first(),
                    Some(&workspaces::root_key(path.clone()))
                );
                assert_eq!(
                    ws.panes.len(),
                    1,
                    "selection must not build or start saved tabs"
                );
            }
        });
    }

    #[gpui::test]
    fn guarded_workspace_create_refuses_remote_focus_and_rolls_back_when_saving_fails(
        cx: &mut TestAppContext,
    ) {
        if super::super::view::tests::isolated(
            "features::workspace::commands::tests::guarded_workspace_create_refuses_remote_focus_and_rolls_back_when_saving_fails",
        ) {
            return;
        }
        let root = dunce::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let other = root.join("other");
        std::fs::create_dir(&other).unwrap();
        let mut active = super::super::tab_panel::tests::space_with("Current", &[1]);
        active.root = root.clone();
        let spaces = vec![active, Space::new("Other".into(), other.clone())];
        super::super::tab_panel::tests::with_workspace(cx, spaces, 0, move |ws, window, cx| {
            let session = cx.new(|cx| {
                SessionView::new_remote(
                    root.clone(),
                    crate::features::remote::SessionRef {
                        machine: "removed-machine".into(),
                        machine_name: "Other machine".into(),
                        session: "test".into(),
                        title: "Remote".into(),
                    },
                    window,
                    cx,
                )
            });
            let pane = ws.agent_pane(session, root.clone(), None, window, cx);
            ws.spaces[0].tabs[0]
                .state
                .set_built(PaneTree::Leaf(pane), pane);
            let file = crate::shared::data_dir::app()
                .unwrap()
                .join("workspaces.json");
            let before = ws.snapshot(cx);
            workspaces::save(&before).unwrap();
            let saved = std::fs::read(&file).unwrap();
            let list = ws.workspace_command(Command::List, window, cx).unwrap();
            assert_eq!(
                ws.guarded_workspace_create(named("Must not fall back"), window, cx),
                CreateOutcome::Conflict
            );
            assert_eq!(ws.snapshot(cx), before);
            assert_eq!(std::fs::read(&file).unwrap(), saved);

            // A pending native save must not resurrect either rejected mutation.
            ws.schedule_save(cx);
            let obstruction = file.with_extension("json.tmp");
            std::fs::create_dir(&obstruction).unwrap();
            let fresh = root.join("fresh");
            std::fs::create_dir(&fresh).unwrap();
            for request in [folder(&other), folder(&fresh)] {
                assert_eq!(
                    ws.guarded_workspace_create(request, window, cx),
                    CreateOutcome::Unavailable
                );
                assert_eq!(
                    ws.workspace_command(Command::List, window, cx).unwrap(),
                    list
                );
                assert_eq!(ws.snapshot(cx), before);
                assert_eq!(std::fs::read(&file).unwrap(), saved);
                assert!(ws.save_task.is_some());
            }
            std::fs::rename(obstruction, root.join("blocked-save")).unwrap();
            ws.save_now(cx);
            assert_eq!(std::fs::read(&file).unwrap(), saved);
            assert_eq!(
                ws.guarded_workspace_create(folder(&other), window, cx),
                selected("Other", &other)
            );
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn guarded_workspace_create_falls_back_only_for_a_known_host_terminal(cx: &mut TestAppContext) {
        use crate::features::{backend, terminal::TerminalView};
        use gentle_core::backend::Backend;
        use gpui_kit::Focusable as _;

        if super::super::view::tests::isolated(
            "features::workspace::commands::tests::guarded_workspace_create_falls_back_only_for_a_known_host_terminal",
        ) {
            return;
        }
        cx.executor().allow_parking();
        let root = dunce::canonicalize(std::env::current_dir().unwrap()).unwrap();
        let launch = root.join("terminal-folder");
        let other = root.join("other-space");
        let home = root.join("HOME");
        for folder in [&launch, &other, &home] {
            std::fs::create_dir(folder).unwrap();
        }
        let mut active = super::super::tab_panel::tests::space_with("Current", &[1]);
        active.root = root.clone();
        let spaces = vec![active, Space::new("Other".into(), other.clone())];
        super::super::tab_panel::tests::with_workspace(cx, spaces, 0, move |ws, window, cx| {
            let pane = ws
                .new_factory_pane(PaneKind::Terminal, launch.clone(), window, cx)
                .unwrap();
            ws.spaces[0].tabs[0]
                .state
                .set_built(PaneTree::Leaf(pane), pane);
            let file = crate::shared::data_dir::app()
                .unwrap()
                .join("workspaces.json");
            workspaces::save(&ws.snapshot(cx)).unwrap();
            let rejected = |ws: &mut super::Workspace,
                            window: &mut super::Window,
                            cx: &mut super::Context<super::Workspace>| {
                let saved = std::fs::read(&file).unwrap();
                let listed = ws.workspace_command(Command::List, window, cx).unwrap();
                assert_eq!(
                    ws.guarded_workspace_create(named("Rejected"), window, cx),
                    CreateOutcome::Conflict
                );
                assert_eq!(
                    ws.workspace_command(Command::List, window, cx).unwrap(),
                    listed
                );
                assert_eq!(std::fs::read(&file).unwrap(), saved);
            };
            let unknown = ws.panes[&pane].item.view.clone();

            // A local stand-in process for the command backend. Reset the
            // settings before the request: a live pane keeps its launch origin.
            backend::save(&Backend::Command {
                prefix: vec!["/bin/sh".into(), "-c".into(), "exit 0".into()],
            })
            .unwrap();
            let vm = cx.new(|cx| TerminalView::new(launch.clone(), window, cx));
            backend::save(&Backend::Local).unwrap();
            assert!(vm.read(cx).has_pty());
            assert_eq!(vm.read(cx).shell_cwd(), None);
            ws.panes.get_mut(&pane).unwrap().item.view = vm.into();
            rejected(ws, window, cx);

            let host = cx.new(|cx| TerminalView::new(launch.clone(), window, cx));
            assert!(host.read(cx).has_pty());
            assert_eq!(host.read(cx).shell_cwd(), None);
            ws.panes.get_mut(&pane).unwrap().item.view = host.into();
            let moved = root.join("moved");
            std::fs::rename(&launch, &moved).unwrap();
            rejected(ws, window, cx);
            assert!(!launch.exists());
            std::fs::rename(&moved, &launch).unwrap();
            assert_eq!(ws.active_cwd(cx), launch);
            assert_eq!(
                ws.guarded_workspace_create(named("Host panel"), window, cx),
                selected("Host panel", &launch)
            );
            assert_eq!(workspaces::load().workspaces[2].root, launch);

            // The float was opened over the previous workspace and carries
            // that launch folder; native creation looks beneath it instead.
            let toggle = super::ToggleFloatingTerminal;
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            let float = ws.floating_terminal.as_ref().unwrap().view.clone();
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            ws.switch_workspace(1, window, cx);
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            assert_eq!(float, ws.floating_terminal.as_ref().unwrap().view);
            assert!(float.focus_handle(cx).is_focused(window));
            assert!(float.read(cx).has_pty());
            assert_eq!(float.read(cx).shell_cwd(), None);
            assert_eq!(ws.active_cwd(cx), other);
            assert_eq!(
                ws.guarded_workspace_create(named("Host float"), window, cx),
                selected("Host float", &other)
            );
            let stored = workspaces::load();
            assert_eq!(stored.current, 3);
            assert_eq!(stored.workspaces[stored.current].root, other);

            // The inert fixture is a terminal pane but has no TerminalView.
            ws.panes.get_mut(&pane).unwrap().item.view = unknown;
            ws.switch_workspace(0, window, cx);
            rejected(ws, window, cx);
        });
    }

    #[gpui::test]
    fn guarded_workspace_rename_checks_live_state_and_persists_only_the_name(
        cx: &mut TestAppContext,
    ) {
        if super::super::view::tests::isolated(
            "features::workspace::commands::tests::guarded_workspace_rename_checks_live_state_and_persists_only_the_name",
        ) {
            return;
        }
        let root = std::env::current_dir().unwrap().join("no-such-project");
        let other = root.with_file_name("other-project");
        let mut target = super::super::tab_panel::tests::space_with("Before", &[4]);
        target.root = root.clone();
        let spaces = vec![
            Space::new("Taken".into(), other.clone()),
            target,
            Space::new("Ambiguous".into(), other.clone()),
            Space::new("Ambiguous".into(), other.clone()),
        ];
        super::super::tab_panel::tests::with_workspace(cx, spaces, 0, move |ws, window, cx| {
            let request = |name: &str, root: &std::path::Path, new_name: &str| Rename {
                name: name.into(),
                root: root.to_str().unwrap().into(),
                new_name: new_name.into(),
            };
            workspaces::save(&ws.snapshot(cx)).unwrap();
            let file = crate::shared::data_dir::app()
                .unwrap()
                .join("workspaces.json");
            let before = std::fs::read_to_string(&file).unwrap();
            let listed = ws.workspace_command(Command::List, window, cx).unwrap();
            for (input, outcome) in [
                (request("Before", &root, " bad "), RenameOutcome::Invalid),
                (request("Before", &root, ""), RenameOutcome::Invalid),
                (
                    request("Before", &root, "bad\nname"),
                    RenameOutcome::Invalid,
                ),
                (request("Before", &root, "TAKEN"), RenameOutcome::Conflict),
                (request("before", &root, "After"), RenameOutcome::Conflict),
                (request("Before", &other, "After"), RenameOutcome::Conflict),
                (
                    request("Before", &root.join("."), "After"),
                    RenameOutcome::Conflict,
                ),
                (
                    request("Ambiguous", &other, "After"),
                    RenameOutcome::Conflict,
                ),
            ] {
                assert_eq!(ws.guarded_workspace_rename(input, cx), outcome);
                assert_eq!(
                    ws.workspace_command(Command::List, window, cx).unwrap(),
                    listed
                );
                assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
            }

            assert!(!root.exists());
            assert_eq!(
                ws.guarded_workspace_rename(request("Before", &root, "After"), cx),
                RenameOutcome::Renamed
            );
            assert!(!root.exists());
            let mut expected: serde_json::Value = serde_json::from_str(&before).unwrap();
            expected["workspaces"][1]["name"] = "After".into();
            let saved = std::fs::read_to_string(&file).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
                expected
            );
            let Output::Workspaces(mut expected_list) = listed else {
                panic!("expected workspace list")
            };
            expected_list[1].name = "After".into();
            assert_eq!(
                ws.workspace_command(Command::List, window, cx),
                Ok(Output::Workspaces(expected_list))
            );
            assert_eq!(
                ws.guarded_workspace_rename(request("Before", &root, "Other"), cx),
                RenameOutcome::Conflict
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

            // The CLI still rejects existing names case-insensitively on create.
            assert_eq!(
                ws.workspace_command(
                    Command::Create {
                        name: "TAKEN".into(),
                        root: root.clone(),
                    },
                    window,
                    cx,
                ),
                Err("Workspace 'TAKEN' already exists".into())
            );
            assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);

            // The CLI still accepts case-insensitive current names and returns its usual message.
            assert_eq!(
                ws.workspace_command(
                    Command::Rename {
                        name: "after".into(),
                        new_name: "CLI name".into(),
                    },
                    window,
                    cx,
                ),
                Ok(Output::Message(
                    "Renamed workspace 'after' to 'CLI name'".into()
                ))
            );
            expected["workspaces"][1]["name"] = "CLI name".into();
            let saved = std::fs::read_to_string(&file).unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&saved).unwrap(),
                expected
            );
        });
    }

    #[gpui::test]
    fn guarded_workspace_rename_leaves_the_original_name_if_saving_fails(cx: &mut TestAppContext) {
        if super::super::view::tests::isolated(
            "features::workspace::commands::tests::guarded_workspace_rename_leaves_the_original_name_if_saving_fails",
        ) {
            return;
        }
        let root = std::env::current_dir().unwrap();
        let spaces = vec![Space::new("Before".into(), root.clone())];
        super::super::tab_panel::tests::with_workspace(cx, spaces, 0, move |ws, window, cx| {
            workspaces::save(&ws.snapshot(cx)).unwrap();
            let file = crate::shared::data_dir::app()
                .unwrap()
                .join("workspaces.json");
            let before = std::fs::read_to_string(&file).unwrap();
            let listed = ws.workspace_command(Command::List, window, cx).unwrap();
            let blocked = file.with_extension("json.tmp");
            std::fs::create_dir(&blocked).unwrap();
            assert_eq!(
                ws.guarded_workspace_rename(
                    Rename {
                        name: "Before".into(),
                        root: root.to_str().unwrap().into(),
                        new_name: "After".into(),
                    },
                    cx,
                ),
                RenameOutcome::Unavailable
            );
            assert!(blocked.is_dir());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
            assert_eq!(
                ws.workspace_command(Command::List, window, cx).unwrap(),
                listed
            );
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn floating_terminal_gsd_hands_focus_to_the_new_tab(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;
        if super::super::view::tests::isolated_with_shell(
            "features::workspace::commands::tests::floating_terminal_gsd_hands_focus_to_the_new_tab",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        super::super::tab_panel::tests::with_workspace(cx, vec![], 0, |ws, window, cx| {
            let toggle = super::ToggleFloatingTerminal;
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            let shell = ws.floating_terminal.as_ref().unwrap().view.clone();
            assert!(shell.read(cx).has_pty());
            let request = |root| Command::OpenTab {
                kind: protocol::TabKind::Terminal,
                root,
                by_agent: false,
            };
            let root = std::env::current_dir().unwrap();
            let missing = root.join("missing");
            assert_eq!(
                ws.workspace_command(request(missing.clone()), window, cx)
                    .unwrap_err(),
                format!("Not an existing absolute directory: {}", missing.display())
            );
            assert!(ws.floating_terminal_visible() && shell.focus_handle(cx).is_focused(window));
            assert!(ws.spaces.is_empty());

            ws.workspace_command(request(root.clone()), window, cx)
                .unwrap();
            assert!(!ws.floating_terminal_visible(), "new tab is covered");
            assert!(
                ws.panes[&ws.focused_pane().unwrap()]
                    .item
                    .focus
                    .is_focused(window)
            );
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            assert_eq!(ws.floating_terminal.as_ref().unwrap().view, shell);
            assert!(shell.read(cx).has_pty() && shell.focus_handle(cx).is_focused(window));

            // The tab can open but its snapshot can still fail to save.
            std::fs::create_dir(
                crate::shared::data_dir::app()
                    .unwrap()
                    .join("workspaces.json.tmp"),
            )
            .unwrap();
            assert!(
                ws.workspace_command(request(root), window, cx)
                    .unwrap_err()
                    .starts_with("Change applied in Desktop, but saving failed:")
            );
            assert!(ws.floating_terminal_visible() && shell.focus_handle(cx).is_focused(window));
        });
    }

    /// `gsd` with no tab to open shows the folder's workspace behind the
    /// floating terminal it was typed in, which keeps the keyboard.
    #[cfg(unix)]
    #[gpui::test]
    fn gsd_folder_leaves_the_floating_terminal_its_keyboard(cx: &mut TestAppContext) {
        use gpui_kit::Focusable as _;
        if super::super::view::tests::isolated_with_shell(
            "features::workspace::commands::tests::gsd_folder_leaves_the_floating_terminal_its_keyboard",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        super::super::tab_panel::tests::with_workspace(cx, vec![], 0, |ws, window, cx| {
            let toggle = super::ToggleFloatingTerminal;
            let root = std::env::current_dir().unwrap().canonicalize().unwrap();
            let gsd = |folder: std::path::PathBuf| crate::platform::instance::OpenRequest {
                folder: Some(folder),
                ..Default::default()
            };
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            let shell = ws.floating_terminal.as_ref().unwrap().view.clone();
            assert!(shell.focus_handle(cx).is_focused(window));

            // A folder with no workspace yet, then one that has it.
            for folder in [root.join("src"), root.clone(), root.join("src")] {
                ws.open_request(gsd(folder.clone()), window, cx);
                assert_eq!(ws.root(), folder);
                assert!(ws.floating_terminal_visible());
                assert!(shell.focus_handle(cx).is_focused(window), "{folder:?}");
            }

            // Hidden, it takes nothing: the workspace gets the keyboard.
            ws.on_toggle_floating_terminal(&toggle, window, cx);
            ws.open_request(gsd(root), window, cx);
            assert!(!ws.floating_terminal_visible());
            assert!(!shell.focus_handle(cx).is_focused(window));
        });
    }

    #[gpui::test]
    fn gsd_opens_one_tab_in_the_requested_workspace(cx: &mut TestAppContext) {
        if super::super::view::tests::isolated_with_shell(
            "features::workspace::commands::tests::gsd_opens_one_tab_in_the_requested_workspace",
            false,
        ) {
            return;
        }
        super::super::tab_panel::tests::with_workspace(cx, vec![], 0, |ws, window, cx| {
            cx.set_global(crate::features::session::InertTestBackend(
                Default::default(),
            ));
            ws.show_launch(None, None, window, cx);
            // Canonical like `gsd` sends it (Windows: long name, not RUNNER~1).
            let root = dunce::canonicalize(std::env::current_dir().unwrap()).unwrap();
            let other = root.join("other");
            std::fs::create_dir(&other).unwrap();
            for (folder, kind, expected, workspaces, tabs) in [
                (&root, protocol::TabKind::Terminal, PaneKind::Terminal, 1, 1),
                (&other, protocol::TabKind::Agent, PaneKind::Agent, 2, 1),
                (&root, protocol::TabKind::Agent, PaneKind::Agent, 2, 2),
                (
                    &other,
                    protocol::TabKind::Terminal,
                    PaneKind::Terminal,
                    2,
                    2,
                ),
            ] {
                ws.workspace_command(
                    Command::OpenTab {
                        root: folder.clone(),
                        kind,
                        by_agent: false,
                    },
                    window,
                    cx,
                )
                .unwrap();
                let Output::Workspaces(infos) =
                    ws.workspace_command(Command::List, window, cx).unwrap()
                else {
                    panic!("expected workspace list")
                };
                assert_eq!(infos.len(), workspaces);
                let current = infos.iter().find(|info| info.active).unwrap();
                assert_eq!((&current.root, current.tabs), (folder, tabs));
                assert_eq!(ws.panes[&ws.focused_pane().unwrap()].item.kind, expected);
                assert_eq!(&ws.active_cwd(cx), folder);
                assert!(ws.overlay.is_none());
            }
        });
    }

    /// The switcher's rows of B and C, and their pencils.
    const B: (&str, &str) = ("palette-row-1", "palette-rename-1");
    const C: (&str, &str) = ("palette-row-2", "palette-rename-2");

    /// Workspaces A (shown), B, C and D with the switcher open and the rename
    /// field of `row` in it. `behind` runs with the field open or, when
    /// `early`, before its pencil is clicked.
    fn switcher_renaming(
        cx: &mut TestAppContext,
        row: (&'static str, &'static str),
        early: bool,
        behind: Command,
    ) -> (Entity<Workspace>, VisualTestContext) {
        let spaces = ["A", "B", "C", "D"]
            .map(|name| Space::new(name.into(), std::env::temp_dir()))
            .into();
        let (ws, mut cx) = super::super::render::tests::drawn_workspaces(cx, spaces, 0, 1000., 1.);
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|window, cx| {
                let _ = window.draw(cx);
            });
        };
        cx.update(|window, cx| {
            window.activate_window();
            ws.update(cx, |ws, cx| {
                ws.open_palette(Category::Workspaces, window, cx)
            })
        });
        draw(&mut cx);
        let mut behind = Some(behind);
        let mut run = |cx: &mut VisualTestContext| {
            let command = behind.take().unwrap();
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| ws.workspace_command(command, window, cx))
            })
            .unwrap();
            draw(cx);
        };
        if early {
            run(&mut cx);
        }
        // The pencil shows while the pointer is over its row.
        let (row, pencil) = row;
        let at = cx.debug_bounds(row).expect("the row").center();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        draw(&mut cx);
        let pencil = cx.debug_bounds(pencil).expect("the row's pencil").center();
        cx.simulate_click(pencil, Modifiers::none());
        draw(&mut cx);
        assert!(
            cx.debug_bounds("palette-rename-enter").is_some(),
            "the field is open"
        );
        if !early {
            run(&mut cx);
        }
        (ws, cx)
    }

    /// The workspaces' names after typing `typed` in [`switcher_renaming`]'s
    /// field and Enter.
    fn names_after_switcher_rename(
        cx: &mut TestAppContext,
        row: (&'static str, &'static str),
        typed: &str,
        early: bool,
        behind: Command,
    ) -> Vec<String> {
        let (ws, mut cx) = switcher_renaming(cx, row, early, behind);
        if !typed.is_empty() {
            cx.simulate_input(typed);
        }
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        ws.read_with(&cx, |ws, _| {
            ws.spaces.iter().map(|space| space.name.clone()).collect()
        })
    }

    fn remove(name: &str) -> Command {
        Command::Remove {
            name: name.into(),
            force: true,
        }
    }

    /// Issue #1235: `gsd workspace remove` behind the open switcher shifts
    /// the workspaces after it; a rename there still names the row's own.
    #[gpui::test]
    fn a_switcher_rename_names_its_own_workspace_after_a_removal(cx: &mut TestAppContext) {
        for early in [false, true] {
            assert_eq!(
                names_after_switcher_rename(cx, C, "New", early, remove("B")),
                ["A", "New", "D"],
                "removed before the pencil: {early}"
            );
        }
    }

    /// Issue #1235: a rename of a workspace that is gone names no other.
    #[gpui::test]
    fn a_switcher_rename_of_a_removed_workspace_names_no_other(cx: &mut TestAppContext) {
        for early in [false, true] {
            assert_eq!(
                names_after_switcher_rename(cx, B, "New", early, remove("B")),
                ["A", "C", "D"],
                "removed before the pencil: {early}"
            );
        }
    }

    /// Issue #1235: Enter in a field nobody typed in keeps the name
    /// `gsd workspace rename` gave the workspace meanwhile.
    #[gpui::test]
    fn an_untouched_switcher_rename_keeps_an_outside_name(cx: &mut TestAppContext) {
        for early in [false, true] {
            let rename = Command::Rename {
                name: "C".into(),
                new_name: "Outside".into(),
            };
            assert_eq!(
                names_after_switcher_rename(cx, C, "", early, rename),
                ["A", "B", "Outside", "D"],
                "renamed before the pencil: {early}"
            );
        }
    }

    /// Issue #1235: however the switcher's field closes without a rename, the
    /// switcher lists the name given outside meanwhile, and saves nothing.
    #[gpui::test]
    fn a_switcher_rename_that_changes_nothing_lists_the_outside_name(cx: &mut TestAppContext) {
        for close in ["enter", "escape", "another category"] {
            let rename = Command::Rename {
                name: "C".into(),
                new_name: "Outside".into(),
            };
            let (ws, mut cx) = switcher_renaming(cx, C, false, rename);
            let switcher = ws.update(&mut cx, |ws, _| {
                // The rename outside scheduled its own save.
                ws.save_task = None;
                let Some((Overlay::Palette(view), _)) = &ws.overlay else {
                    panic!("the switcher is open");
                };
                view.clone()
            });
            if close == "another category" {
                switcher.update_in(&mut cx, |view, window, cx| {
                    view.set_category(Category::Workspaces, window, cx)
                });
            } else {
                cx.simulate_keystrokes(close);
            }
            cx.run_until_parked();
            assert_eq!(
                switcher.read_with(&cx, |view, _| view.listed_workspaces()),
                ["A", "B", "Outside", "D"],
                "closed by {close}"
            );
            ws.read_with(&cx, |ws, _| {
                assert!(ws.overlay.is_some(), "{close} closed the switcher");
                assert!(ws.save_task.is_none(), "{close} saved");
            });
        }
    }

    /// Issue #1235: the sidebar's field, left as it opened, keeps the name
    /// `gsd workspace rename` gave meanwhile; one typed in still renames.
    #[gpui::test]
    fn an_untouched_sidebar_rename_keeps_an_outside_name(cx: &mut TestAppContext) {
        let spaces = ["A", "B"]
            .map(|name| Space::new(name.into(), std::env::temp_dir()))
            .into();
        super::super::tab_panel::tests::with_workspace(cx, spaces, 0, |ws, window, cx| {
            for (typed, name, kept) in [(None, "B", "Outside"), (Some("Typed"), "Outside", "Typed")]
            {
                ws.start_workspace_rename(1, WorkspaceMenuSource::SidebarRow, window, cx);
                let command = Command::Rename {
                    name: name.into(),
                    new_name: format!("Outside{}", if typed.is_some() { " 2" } else { "" }),
                };
                ws.workspace_command(command, window, cx).unwrap();
                if let Some(typed) = typed {
                    let input = ws.workspace_rename.as_ref().unwrap().input.clone();
                    input.update(cx, |input, cx| input.set_value(typed, window, cx));
                }
                ws.finish_workspace_rename(true, window, cx);
                assert_eq!(ws.spaces[1].name, kept);
            }
        });
    }
}
