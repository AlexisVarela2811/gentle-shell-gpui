//! Workspaces on another machine, added by hand under its row in Machines:
//! a folder there, drawn like a local workspace (its badge, name and count),
//! whose `+` opens a local workspace's menu acting on that machine and
//! folder, and under which that machine's sessions and shells running
//! inside it list (the innermost one, when they nest). They stay while they hold no
//! session and while the machine is away; removing one only forgets it
//! here, as does removing its machine.
//! They reorder within their machine (Move up / Move down, or a drag).

use super::super::badge::{Mark, workspace_avatar};
use super::super::{AddMenu, AddMenuAction};
use super::parts::ROW;
use super::*;
use crate::features::explorer::{ExplorerEvent, ExplorerView};
use crate::features::remote::{
    self, MachineState, SavedMachine, SessionRef, StartTerminal, TerminalInfo,
};
use crate::features::terminal::INITIAL_GRID;
use crate::features::workspaces::{SavedMachineWorkspace, unique_name};
use gentle_core::paths;
use gentle_core::remote_machines::{self as machines, Placement, SessionStatus};
use gentle_core::workspaces::reorder_workspaces;

/// A machine's session as Machines lists it: its id, title and status.
pub(super) type Listed = (String, String, Option<SessionStatus>);

/// What Machines lists of a machine: its sessions, its shells open in a
/// pane (and their titles), and those open in none.
#[derive(Default)]
pub(super) struct MachineList {
    pub sessions: Vec<Listed>,
    pub open: Vec<(PaneId, SharedString)>,
    pub detached: Vec<TerminalInfo>,
}

impl MachineList {
    /// How many rows it lists.
    fn len(&self) -> usize {
        self.sessions.len() + self.open.len() + self.detached.len()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The workspaces on other machines, in their sidebar order, and the one
/// being renamed.
#[derive(Default)]
pub(in super::super) struct MachineSpaces {
    pub list: Vec<SavedMachineWorkspace>,
    rename: Option<Rename>,
    /// The folder each shell opened here started in, by its machine and
    /// id: where it lists until its machine lists it.
    opened_in: HashMap<(String, String), String>,
}

/// The inline name field of a machine workspace being renamed.
struct Rename {
    machine: String,
    root: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// What picking a folder as a machine workspace did.
#[derive(Debug, PartialEq, Eq)]
pub(in super::super) enum Added {
    /// A new workspace, last among its machine's.
    New,
    /// The folder already was one there: unfolded, so it shows.
    Existing,
    /// Not an absolute folder (a literal `~`, a relative path): nothing.
    Refused,
}

/// Folders on another machine compare with their case, whatever its system
/// (as its own list of sessions shows them).
const MACHINE_FOLDERS_IGNORE_CASE: bool = false;

/// Dragged by a machine workspace's row: dropped on another of the same
/// machine, it moves there.
#[derive(Clone)]
struct MachineSpaceDrag {
    machine: String,
    root: String,
    name: SharedString,
}

impl MachineSpaces {
    pub fn restored(list: Vec<SavedMachineWorkspace>) -> Self {
        Self {
            list,
            ..Self::default()
        }
    }

    /// Shell `id` of `machine` was opened in `cwd`; of the others, only
    /// those `alive` says still show are kept.
    pub fn opened(
        &mut self,
        machine: &str,
        id: &str,
        cwd: &str,
        alive: impl Fn(&str, &str) -> bool,
    ) {
        self.opened_in.retain(|(machine, id), _| alive(machine, id));
        self.opened_in
            .insert((machine.to_owned(), id.to_owned()), cwd.to_owned());
    }

    /// Add `root` on `machine`, spelled as [`paths::absolute_folder`] does,
    /// named after its last folder ([`paths::folder_name`]) and unique
    /// among that machine's workspaces.
    pub fn add(&mut self, machine: &str, root: &str) -> Added {
        let Some(root) = paths::absolute_folder(root) else {
            return Added::Refused;
        };
        if let Some(index) = self.position(machine, &root) {
            self.list[index].sidebar_expanded = true;
            return Added::Existing;
        }
        let name = unique_name(self.names(machine, None), paths::folder_name(&root));
        self.list.push(SavedMachineWorkspace {
            machine: machine.to_owned(),
            name,
            root,
            sidebar_expanded: true,
        });
        Added::New
    }

    /// Forget the workspaces of every machine `gone` says was forgotten.
    pub fn forget_machines(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        let before = self.list.len();
        self.list.retain(|space| !gone(&space.machine));
        self.list.len() != before
    }

    /// One of `machine`'s workspaces is named so that `found` matches it.
    pub fn named_on(&self, machine: &str, found: impl Fn(&str) -> bool) -> bool {
        self.list
            .iter()
            .any(|space| space.machine == machine && found(&space.name))
    }

    /// Where the workspace at `root` sits among `machine`'s, and how many
    /// that machine has.
    fn place(&self, machine: &str, root: &str) -> Option<(usize, usize)> {
        let roots: Vec<&str> = self
            .list
            .iter()
            .filter(|space| space.machine == machine)
            .map(|space| space.root.as_str())
            .collect();
        Some((roots.iter().position(|at| *at == root)?, roots.len()))
    }

    /// Move the workspace at `root` on `machine` one place up (or down,
    /// `down`) among that machine's; at either end, nothing.
    pub fn step(&mut self, machine: &str, root: &str, down: bool) -> bool {
        let Some((at, count)) = self.place(machine, root) else {
            return false;
        };
        match (down, at) {
            (false, 0) => false,
            (true, at) if at + 1 >= count => false,
            (false, at) => self.reorder(machine, at, at - 1),
            (true, at) => self.reorder(machine, at, at + 1),
        }
    }

    /// Move the workspace at `root` on `machine` to where `onto` (a row's
    /// machine and root) sits there; a row of another machine moves
    /// nothing, even one whose root this machine also has.
    pub fn move_onto(&mut self, machine: &str, root: &str, onto: (&str, &str)) -> bool {
        let (onto_machine, onto) = onto;
        if onto_machine != machine {
            return false;
        }
        match (self.place(machine, root), self.place(machine, onto)) {
            (Some((from, _)), Some((to, _))) => self.reorder(machine, from, to),
            _ => false,
        }
    }

    /// `machine`'s workspaces reordered, `from` to `to` among them
    /// ([`reorder_workspaces`]), in the places the list gives them: the
    /// other machines' stay where they are.
    fn reorder(&mut self, machine: &str, from: usize, to: usize) -> bool {
        if from == to {
            return false;
        }
        let slots: Vec<usize> = (0..self.list.len())
            .filter(|&index| self.list[index].machine == machine)
            .collect();
        let spaces: Vec<SavedMachineWorkspace> = slots
            .iter()
            .map(|&index| self.list[index].clone())
            .collect();
        for (slot, old) in slots.iter().zip(reorder_workspaces(slots.len(), from, to)) {
            self.list[*slot] = spaces[old].clone();
        }
        true
    }

    /// Forget the workspace at `root` on `machine`; its folder and
    /// sessions stay as they are.
    pub fn remove(&mut self, machine: &str, root: &str) -> bool {
        let before = self.list.len();
        self.list
            .retain(|space| !(space.machine == machine && space.root == root));
        self.list.len() != before
    }

    /// Call the workspace at `root` on `machine` `name`, kept unique among
    /// that machine's others. An empty name changes nothing.
    pub fn rename(&mut self, machine: &str, root: &str, name: &str) -> bool {
        let name = name.trim();
        let Some(index) = self.position(machine, root) else {
            return false;
        };
        if name.is_empty() || self.list[index].name == name {
            return false;
        }
        let name = unique_name(self.names(machine, Some(index)), name);
        self.list[index].name = name;
        true
    }

    fn position(&self, machine: &str, root: &str) -> Option<usize> {
        self.list
            .iter()
            .position(|space| space.machine == machine && space.root == root)
    }

    /// The names of `machine`'s workspaces but the one at `except`.
    fn names<'a>(
        &'a self,
        machine: &'a str,
        except: Option<usize>,
    ) -> impl Iterator<Item = &'a str> + Clone + 'a {
        self.list
            .iter()
            .enumerate()
            .filter(move |(index, space)| space.machine == machine && Some(*index) != except)
            .map(|(_, space)| space.name.as_str())
    }
}

impl Workspace {
    /// The "Add workspace…" item of a connected machine's `+` menu: pick a
    /// folder there.
    pub(super) fn add_machine_space_item(
        weak: WeakEntity<Self>,
        machine: String,
        name: String,
        cx: &App,
    ) -> PopupMenuItem {
        let label = language::text(cx, "workspace.machines.add_workspace");
        let detail =
            language::text(cx, "workspace.machines.add_workspace_detail").replace("{}", &name);
        PopupMenuItem::element(move |_, _| {
            super::super::view::menu_row(IconName::FolderPlus, label.clone(), detail.clone(), None)
        })
        .on_click(move |_, window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.pick_machine_space(machine.clone(), name.clone(), window, cx)
            });
        })
    }

    /// The explorer on `machine`, to pick a folder there as a workspace.
    fn pick_machine_space(
        &mut self,
        machine: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view =
            cx.new(|cx| ExplorerView::remote(machine.clone(), name, None, window, cx).picking());
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &ExplorerEvent, window, cx| match event {
                ExplorerEvent::Pick(picked) => {
                    this.close_overlay(window, cx);
                    let root = crate::features::explorer::remote_path(picked);
                    this.add_machine_space(&machine, &root, cx);
                }
                ExplorerEvent::Close => this.close_overlay(window, cx),
                _ => {}
            },
        );
        self.show_overlay(Overlay::Explorer(view), subscription, window, cx);
    }

    /// Add `root` on `machine` as a workspace, once: picked again, the one
    /// there unfolds.
    pub(super) fn add_machine_space(&mut self, machine: &str, root: &str, cx: &mut Context<Self>) {
        if self.machine_spaces.add(machine, root) != Added::Refused {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Follow Remote access for machines removed from the list, to forget
    /// their workspaces.
    pub(in super::super) fn follow_machine_removals(cx: &mut Context<Self>) -> Subscription {
        cx.observe_global::<remote::Remote>(|this, cx| this.forget_removed_machine_spaces(cx))
    }

    /// Forget the workspaces of the machines forgotten from the list; those
    /// of one merely disconnected, or not read yet, stay.
    fn forget_removed_machine_spaces(&mut self, cx: &mut Context<Self>) {
        let Some(state) = remote::get(cx) else {
            return;
        };
        if self
            .machine_spaces
            .forget_machines(|machine| state.forgot_machine(machine))
        {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Move the workspace at `root` on `machine` one place up or down.
    fn step_machine_space(
        &mut self,
        machine: &str,
        root: &str,
        down: bool,
        cx: &mut Context<Self>,
    ) {
        if self.machine_spaces.step(machine, root, down) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// A machine workspace dropped on another of the same machine's rows.
    fn drop_machine_space(
        &mut self,
        drag: &MachineSpaceDrag,
        onto: (&str, &str),
        cx: &mut Context<Self>,
    ) {
        if self
            .machine_spaces
            .move_onto(&drag.machine, &drag.root, onto)
        {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    fn remove_machine_space(&mut self, machine: &str, root: &str, cx: &mut Context<Self>) {
        if self.machine_spaces.remove(machine, root) {
            self.schedule_save(cx);
            cx.notify();
        }
    }

    fn toggle_machine_space(&mut self, machine: &str, root: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.machine_spaces.position(machine, root) {
            let space = &mut self.machine_spaces.list[index];
            space.sidebar_expanded = !space.sidebar_expanded;
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Under machine `saved` (row `ix`), its workspaces, each with what of
    /// `listing` (sessions and shells) runs inside its folder, and what
    /// none holds, for the machine's own list. While searching (`query`,
    /// and the machine's name doesn't match: `!machine_found`), a workspace
    /// shows when its name or one of its rows matches.
    pub(super) fn machine_space_rows(
        &self,
        ix: usize,
        saved: &SavedMachine,
        connection: &MachineState,
        listing: MachineList,
        (query, machine_found): (&str, bool),
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, MachineList) {
        let spaces: Vec<SavedMachineWorkspace> = self
            .machine_spaces
            .list
            .iter()
            .filter(|space| space.machine == saved.fingerprint)
            .cloned()
            .collect();
        if spaces.is_empty() {
            return (Vec::new(), listing);
        }
        let machine = saved.fingerprint.as_str();
        let placed = self.place_in_machine_spaces(machine, &spaces, &listing.sessions, cx);
        let (open_placed, detached_placed) =
            self.place_shells_in_machine_spaces(machine, &spaces, &listing, cx);
        let mut nested: Vec<MachineList> = std::iter::repeat_with(MachineList::default)
            .take(spaces.len())
            .collect();
        let mut flat = MachineList::default();
        for (session, placement) in listing.sessions.into_iter().zip(placed) {
            match placement {
                Placement::Workspace(index) => nested[index].sessions.push(session),
                _ => flat.sessions.push(session),
            }
        }
        for (shell, placement) in listing.open.into_iter().zip(open_placed) {
            match placement {
                Placement::Workspace(index) => nested[index].open.push(shell),
                _ => flat.open.push(shell),
            }
        }
        for (shell, placement) in listing.detached.into_iter().zip(detached_placed) {
            match placement {
                Placement::Workspace(index) => nested[index].detached.push(shell),
                _ => flat.detached.push(shell),
            }
        }
        let connected = *connection == MachineState::Connected;
        let rows = spaces
            .into_iter()
            .zip(nested)
            .enumerate()
            .filter(|(_, (space, inside))| {
                query.is_empty()
                    || machine_found
                    || !inside.is_empty()
                    || space.name.to_lowercase().contains(query)
            })
            .map(|(w, (space, inside))| {
                self.machine_space_row(ix, w, saved, space, inside, connected, cx)
            })
            .collect();
        (rows, flat)
    }

    /// Where each of `machine`'s `sessions` lists among its workspaces
    /// `spaces`: under the innermost one whose folder holds the session's.
    /// A remote machine's folders compare with their case.
    fn place_in_machine_spaces(
        &self,
        machine: &str,
        spaces: &[SavedMachineWorkspace],
        sessions: &[Listed],
        cx: &App,
    ) -> Vec<Placement> {
        let listed = remote::get(cx).and_then(|state| {
            state
                .machines()
                .iter()
                .find(|entry| entry.saved.fingerprint == machine)
        });
        let cwd = |id: &str| {
            listed?
                .sessions
                .iter()
                .find(|info| info.id == id)?
                .cwd
                .as_deref()
        };
        let sessions: Vec<(&str, Option<&str>)> = sessions
            .iter()
            .map(|(id, _, _)| (id.as_str(), cwd(id)))
            .collect();
        let roots: Vec<&str> = spaces.iter().map(|space| space.root.as_str()).collect();
        // None counts as held by a tab: another machine's sessions list
        // under it whether a tab shows them or not (their row says which).
        let held_by_tabs: &[&str] = &[];
        machines::place_sessions(&sessions, held_by_tabs, &roots, MACHINE_FOLDERS_IGNORE_CASE)
    }

    /// Where each of `machine`'s shells in `listing` lists among its
    /// workspaces `spaces`, as its sessions do: those open in a pane, then
    /// those open in none. A shell runs where its machine last listed it
    /// (after a `cd` too); one opened here and not listed yet, where it
    /// was opened.
    fn place_shells_in_machine_spaces(
        &self,
        machine: &str,
        spaces: &[SavedMachineWorkspace],
        listing: &MachineList,
        cx: &App,
    ) -> (Vec<Placement>, Vec<Placement>) {
        let listed = remote::get(cx).and_then(|state| {
            state
                .machines()
                .iter()
                .find(|entry| entry.saved.fingerprint == machine)
        });
        let listed_cwd = |id: &str| {
            listed?
                .terminals
                .as_ref()?
                .iter()
                .find(|info| info.terminal == id && !info.cwd.is_empty())
                .map(|info| info.cwd.as_str())
        };
        let open: Vec<(&str, Option<&str>)> = listing
            .open
            .iter()
            .map(|(pane, _)| {
                let id = self
                    .panes
                    .get(pane)
                    .and_then(|entry| entry.terminal_view())
                    .and_then(|view| Some(view.read(cx).relay_terminal()?.1));
                let cwd = id.and_then(|id| {
                    listed_cwd(id).or_else(|| {
                        let key = (machine.to_owned(), id.to_owned());
                        self.machine_spaces.opened_in.get(&key).map(String::as_str)
                    })
                });
                ("", cwd)
            })
            .collect();
        let detached: Vec<(&str, Option<&str>)> = listing
            .detached
            .iter()
            .map(|info| ("", Some(info.cwd.as_str()).filter(|cwd| !cwd.is_empty())))
            .collect();
        let roots: Vec<&str> = spaces.iter().map(|space| space.root.as_str()).collect();
        let place = |shells: &[(&str, Option<&str>)]| {
            machines::place_sessions(shells, &[], &roots, MACHINE_FOLDERS_IGNORE_CASE)
        };
        (place(&open), place(&detached))
    }

    /// A machine workspace as a 26 px row, like a local one's: chevron,
    /// badge, name and count (its sessions and shells, as a local one
    /// counts its agent and terminal tabs), and while its machine is
    /// connected a `+` that opens its menu
    /// ([`Self::open_machine_space_add_menu`]). A click folds it; a right
    /// click opens its menu (Rename, Remove). Its sessions, then its shells,
    /// follow, unless folded.
    #[allow(clippy::too_many_arguments)]
    fn machine_space_row(
        &self,
        ix: usize,
        w: usize,
        saved: &SavedMachine,
        space: SavedMachineWorkspace,
        inside: MachineList,
        connected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = space.sidebar_expanded;
        let renaming = self
            .machine_spaces
            .rename
            .as_ref()
            .is_some_and(|rename| rename.machine == space.machine && rename.root == space.root);
        let tip: SharedString = format!("{} · {}", space.name, space.root).into();
        let fold_label =
            language::text(cx, "workspace.machines.toggle_sessions").replace("{}", &space.name);
        let (machine, root) = (space.machine.clone(), space.root.clone());
        let row = h_flex()
            .id(SharedString::from(format!("machine-workspace-{ix}-{w}")))
            .role(Role::Button)
            .aria_label(fold_label)
            .aria_expanded(open)
            .debug_selector(move || format!("machine-workspace-{ix}-{w}"))
            .flex_none()
            .w_full()
            .h(rems(ROW / 16.))
            .pl(rems(4. / 16.))
            .pr_2()
            .gap_1p5()
            .rounded_md()
            .cursor_pointer()
            .hover(|d| d.bg(ui::surface_hover()))
            .when(!self.popups_open(), |d| {
                d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            })
            .when(!renaming, |d| {
                let (machine, root) = (machine.clone(), root.clone());
                d.on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.toggle_machine_space(&machine, &root, cx)
                    }),
                )
            })
            .on_mouse_down(MouseButton::Right, {
                let (machine, root) = (machine.clone(), root.clone());
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_machine_space_menu(&machine, &root, event.position, window, cx);
                })
            })
            .child(
                h_flex().flex_none().h(rems(ROW / 16.)).px_1().child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .xsmall()
                    .text_color(ui::faint()),
                ),
            )
            // A local workspace's badge: initials and a color from its name.
            .child(
                workspace_avatar(&Mark::group(&space.name, None))
                    .debug_selector(move || format!("machine-workspace-badge-{ix}-{w}")),
            )
            .map(|d| {
                if renaming {
                    d.child(self.machine_space_rename_input(cx))
                } else {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(ui::SIDEBAR_TEXT_SIZE / 16.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ui::muted())
                            .child(space.name.clone()),
                    )
                }
            })
            .child(
                div()
                    .flex_none()
                    .font_family(ui::mono())
                    .text_size(ui::code_rems(ui::SIDEBAR_METADATA_SIZE))
                    .text_color(ui::faint())
                    .child(inside.len().to_string()),
            )
            .when(connected, |d| {
                let new_label = language::text(cx, "workspace.sidebar.new_agent_or_terminal");
                let tip = new_label.clone();
                let (machine, root) = (machine.clone(), root.clone());
                d.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "machine-workspace-new-session-{ix}-{w}"
                        )))
                        .role(Role::Button)
                        .aria_label(new_label)
                        .debug_selector(move || format!("machine-workspace-new-session-{ix}-{w}"))
                        .flex_none()
                        .size(rems(22. / 16.))
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .hover(|d| d.bg(ui::surface_hover()))
                        .when(!self.popups_open(), |d| {
                            d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        })
                        // As a local workspace's +: the menu opens on the
                        // mouse down; a screen reader's click presses it.
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_machine_space_add_menu(
                                    &machine,
                                    &root,
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(Icon::new(IconName::Plus).xsmall().text_color(ui::muted()))
                        .test_support(),
                )
            })
            .on_drag(
                MachineSpaceDrag {
                    machine: machine.clone(),
                    root: root.clone(),
                    name: space.name.clone().into(),
                },
                |drag, _, _, cx| cx.new(|_| DragChip(drag.name.clone())),
            )
            .drag_over::<MachineSpaceDrag>({
                let machine = machine.clone();
                move |style, drag, _, _| {
                    if drag.machine == machine {
                        style.bg(ui::petal().opacity(0.18))
                    } else {
                        style
                    }
                }
            })
            .on_drop({
                let drop_machine = machine.clone();
                cx.listener(move |this, drag: &MachineSpaceDrag, _, cx| {
                    this.drop_machine_space(drag, (&drop_machine, &root), cx);
                })
            })
            .test_support();
        let mut guide = v_flex()
            .flex_none()
            .ml(rems(10. / 16.))
            .pl(rems(4. / 16.))
            .border_l_1()
            .border_color(ui::border().opacity(0.6))
            .gap_px();
        if open {
            let MachineList {
                sessions,
                open: open_shells,
                detached,
            } = inside;
            for (n, (id, title, status)) in sessions.into_iter().enumerate() {
                let at = SessionRef {
                    machine: saved.fingerprint.clone(),
                    machine_name: saved.name.clone(),
                    session: id,
                    title,
                };
                guide = guide.child(self.remote_session_row(
                    format!("{ix}-w{w}-{n}"),
                    at,
                    status,
                    None,
                    cx,
                ));
            }
            let mut shells: Vec<AnyElement> = Vec::new();
            for (pane, title) in open_shells {
                shells.push(self.open_terminal_row(pane, title, cx).into_any_element());
            }
            for info in detached {
                let row = self.detached_terminal_row(&saved.fingerprint, info, cx);
                shells.push(row.into_any_element());
            }
            for (n, shell) in shells.into_iter().enumerate() {
                guide = guide.child(
                    div()
                        .debug_selector(move || format!("machine-workspace-terminal-{ix}-{w}-{n}"))
                        .child(shell),
                );
            }
        }
        v_flex().gap_px().child(row).child(guide).into_any_element()
    }

    /// The `+` menu of the machine workspace at `root` on `machine`, a
    /// local workspace's: New agent starts a session in its folder there;
    /// New terminal, offered while the machine offers terminals, opens one
    /// there in that folder; Continue last session attaches to the latest
    /// session listed under it, and is greyed while none is.
    fn open_machine_space_add_menu(
        &mut self,
        machine: &str,
        root: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let can_terminal = remote::get(cx).is_some_and(|state| {
            state
                .machines()
                .iter()
                .any(|entry| entry.saved.fingerprint == machine && entry.supports_terminals())
        });
        let (agent_at, terminal_at) = (
            (machine.to_owned(), root.to_owned()),
            (machine.to_owned(), root.to_owned()),
        );
        let agent: AddMenuAction = Rc::new(move |_, window, cx| {
            if let Err(why) = remote::open_session(&agent_at.0, &agent_at.1, cx) {
                window.push_notification(Notification::warning(why), cx);
            }
        });
        let terminal = can_terminal.then(|| -> AddMenuAction {
            Rc::new(move |this, window, cx| {
                let (rows, cols) = INITIAL_GRID;
                let cwd = terminal_at.1.clone();
                let start = StartTerminal::Open { cwd, rows, cols };
                this.open_relay_terminal(&terminal_at.0, start, None, window, cx);
            })
        });
        let resume =
            self.last_machine_space_session(machine, root, cx)
                .map(|at| -> AddMenuAction {
                    let open = remote::OpenSession(at);
                    Rc::new(move |this, window, cx| this.on_open_remote_session(&open, window, cx))
                });
        let actions = AddMenu {
            agent,
            terminal,
            resume,
        };
        self.open_add_menu("machine-workspace-add-menu", position, actions, window, cx);
    }

    /// Of `machine`'s sessions listed under its workspace at `root`, the
    /// one whose activity began last; without times, the last listed.
    fn last_machine_space_session(
        &self,
        machine: &str,
        root: &str,
        cx: &App,
    ) -> Option<SessionRef> {
        let entry = remote::get(cx)?
            .machines()
            .iter()
            .find(|entry| entry.saved.fingerprint == machine)?;
        let spaces: Vec<SavedMachineWorkspace> = self
            .machine_spaces
            .list
            .iter()
            .filter(|space| space.machine == machine)
            .cloned()
            .collect();
        let here = Placement::Workspace(spaces.iter().position(|space| space.root == root)?);
        let sessions: Vec<Listed> = entry
            .sessions
            .iter()
            .map(|info| (info.id.clone(), info.title.clone(), None))
            .collect();
        let placed = self.place_in_machine_spaces(machine, &spaces, &sessions, cx);
        let (_, info) = entry
            .sessions
            .iter()
            .zip(placed)
            .filter(|(_, placement)| *placement == here)
            .map(|(info, _)| info)
            .enumerate()
            .max_by_key(|(n, info)| (info.since, *n))?;
        Some(SessionRef {
            machine: machine.to_owned(),
            machine_name: entry.saved.name.clone(),
            session: info.id.clone(),
            title: info.title.clone(),
        })
    }

    /// The menu of the machine workspace at `root` on `machine`.
    fn open_machine_space_menu(
        &mut self,
        machine: &str,
        root: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.entity().downgrade();
        let (can_up, can_down) = self
            .machine_spaces
            .place(machine, root)
            .map_or((false, false), |(at, count)| (at > 0, at + 1 < count));
        let (machine, root) = (machine.to_owned(), root.to_owned());
        self.open_owned_menu(
            "machine-workspace-menu",
            position,
            move |menu, window, cx| {
                let (rename, remove, up, down) = (weak.clone(), weak.clone(), weak.clone(), weak);
                let (rename_at, remove_at) = ((machine.clone(), root.clone()), (machine, root));
                let (up_at, down_at) = (rename_at.clone(), rename_at.clone());
                menu.min_w(rems(220. / 16.).to_pixels(window.rem_size()))
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.menu.rename"))
                            .icon(Icon::new(IconName::Pencil))
                            .on_click(move |_, window, cx| {
                                let _ = rename.update(cx, |this, cx| {
                                    this.start_machine_space_rename(
                                        &rename_at.0,
                                        &rename_at.1,
                                        window,
                                        cx,
                                    )
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.tabs.move_up"))
                            .icon(Icon::new(IconName::ArrowUp))
                            .disabled(!can_up)
                            .on_click(move |_, _, cx| {
                                let _ = up.update(cx, |this, cx| {
                                    this.step_machine_space(&up_at.0, &up_at.1, false, cx)
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(language::text(cx, "workspace.tabs.move_down"))
                            .icon(Icon::new(IconName::ArrowDown))
                            .disabled(!can_down)
                            .on_click(move |_, _, cx| {
                                let _ = down.update(cx, |this, cx| {
                                    this.step_machine_space(&down_at.0, &down_at.1, true, cx)
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(language::text(
                            cx,
                            "workspace.machines.workspace_remove",
                        ))
                        .icon(Icon::new(IconName::X))
                        .on_click(move |_, _, cx| {
                            let _ = remove.update(cx, |this, cx| {
                                this.remove_machine_space(&remove_at.0, &remove_at.1, cx)
                            });
                        }),
                    )
            },
            window,
            cx,
        );
    }

    fn start_machine_space_rename(
        &mut self,
        machine: &str,
        root: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.machine_spaces.position(machine, root) else {
            return;
        };
        self.finish_machine_space_rename(false, window, cx);
        let name = self.machine_spaces.list[index].name.clone();
        let len = name.len();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.finish_machine_space_rename(true, window, cx)
                }
                _ => {}
            },
        );
        input.update(cx, |state, cx| {
            state.focus(window, cx);
            state.set_selected_range(0..len, cx);
        });
        self.machine_spaces.rename = Some(Rename {
            machine: machine.to_owned(),
            root: root.to_owned(),
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn cancel_machine_space_rename(
        &mut self,
        _: &Escape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.finish_machine_space_rename(false, window, cx);
    }

    /// Close the name field; with `commit`, a non-empty name applies.
    fn finish_machine_space_rename(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rename) = self.machine_spaces.rename.take() else {
            return;
        };
        let focused = rename.input.focus_handle(cx).is_focused(window);
        let name = rename.input.read(cx).value().to_string();
        cx.notify();
        if focused {
            self.focus_active(window, cx);
        }
        if commit
            && self
                .machine_spaces
                .rename(&rename.machine, &rename.root, &name)
        {
            self.schedule_save(cx);
        }
    }

    fn machine_space_rename_input(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(rename) = self.machine_spaces.rename.as_ref() else {
            return div().into_any_element();
        };
        div()
            .flex_1()
            .min_w_0()
            .h(rems(20. / 16.))
            .px_1()
            .rounded_md()
            .bg(ui::well())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(Self::cancel_machine_space_rename))
            .child(Input::new(&rename.input).appearance(false).xsmall())
            .into_any_element()
    }
}

#[cfg(test)]
mod list_tests {
    use super::{Added, MachineSpaces};

    fn roots(spaces: &MachineSpaces) -> Vec<(&str, &str)> {
        spaces
            .list
            .iter()
            .map(|s| (s.machine.as_str(), s.root.as_str()))
            .collect()
    }

    /// A folder is named after its last folder, unique on its machine (not
    /// across machines); the same folder twice on one machine adds nothing.
    #[test]
    fn adding_names_after_the_folder_and_keeps_each_folder_once() {
        let mut spaces = MachineSpaces::default();
        assert_eq!(spaces.add("wsl", "/home/me/code/app"), Added::New);
        assert_eq!(spaces.add("wsl", "/srv/app/"), Added::New);
        assert_eq!(spaces.add("wsl", "/home/me/code/app/"), Added::Existing);
        assert_eq!(spaces.add("box", "/home/me/code/app"), Added::New);
        assert_eq!(spaces.add("box", "  "), Added::Refused);
        let listed: Vec<_> = spaces
            .list
            .iter()
            .map(|s| (s.machine.as_str(), s.name.as_str(), s.root.as_str()))
            .collect();
        assert_eq!(
            listed,
            [
                ("wsl", "app", "/home/me/code/app"),
                ("wsl", "app 2", "/srv/app"),
                ("box", "app", "/home/me/code/app"),
            ]
        );
        // The root folder itself keeps its slash.
        assert_eq!(spaces.add("wsl", "/"), Added::New);
        assert_eq!(spaces.list[3].root, "/");
        assert!(spaces.list.iter().all(|s| s.sidebar_expanded));
    }

    /// Renaming keeps names unique on the machine and ignores an empty
    /// name; removing forgets only that workspace.
    #[test]
    fn renaming_stays_unique_and_removing_forgets_only_that_one() {
        let mut spaces = MachineSpaces::default();
        spaces.add("wsl", "/a/app");
        spaces.add("wsl", "/a/site");
        spaces.add("box", "/a/web");
        assert!(spaces.rename("wsl", "/a/site", "web"));
        assert!(spaces.rename("wsl", "/a/app", "web"));
        assert!(!spaces.rename("wsl", "/a/app", "  "));
        assert!(!spaces.rename("wsl", "/a/missing", "x"));
        let names: Vec<_> = spaces.list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["web 2", "web", "web"]);
        assert!(spaces.remove("wsl", "/a/app"));
        assert!(!spaces.remove("wsl", "/a/app"));
        let left: Vec<_> = spaces.list.iter().map(|s| s.root.as_str()).collect();
        assert_eq!(left, ["/a/site", "/a/web"]);
    }

    /// The same folder on two machines is two workspaces: removing one
    /// leaves the other.
    #[test]
    fn removing_one_machine_leaves_the_same_folder_on_another() {
        let mut spaces = MachineSpaces::default();
        spaces.add("wsl", "/srv/app");
        spaces.add("box", "/srv/app");
        assert!(spaces.remove("wsl", "/srv/app"));
        let left: Vec<_> = spaces
            .list
            .iter()
            .map(|s| (s.machine.as_str(), s.root.as_str()))
            .collect();
        assert_eq!(left, [("box", "/srv/app")]);
    }

    /// The root folder is named after itself, not left nameless.
    #[test]
    fn the_root_folder_is_named_after_itself() {
        let mut spaces = MachineSpaces::default();
        spaces.add("wsl", "/");
        spaces.add("win", r"C:\");
        let named: Vec<_> = spaces
            .list
            .iter()
            .map(|s| (s.name.as_str(), s.root.as_str()))
            .collect();
        assert_eq!(named, [("/", "/"), ("C:", "C:/")]);
    }

    /// A Windows server's folder is kept with forward slashes and named
    /// after its last folder; spelled with either slash it is one folder.
    #[test]
    fn a_windows_folder_is_kept_with_forward_slashes() {
        let mut spaces = MachineSpaces::default();
        spaces.add("win", r"C:\work\app");
        spaces.add("win", "C:/work/app/");
        spaces.add("win", r"C:\work\app\");
        let named: Vec<_> = spaces
            .list
            .iter()
            .map(|s| (s.name.as_str(), s.root.as_str()))
            .collect();
        assert_eq!(named, [("app", "C:/work/app")]);
    }

    /// A folder that isn't absolute (a literal `~`, a relative path) adds
    /// no workspace.
    #[test]
    fn a_folder_that_isnt_absolute_adds_nothing() {
        let mut spaces = MachineSpaces::default();
        for picked in ["~", "~/app", "app", ""] {
            assert_eq!(spaces.add("wsl", picked), Added::Refused, "{picked}");
        }
        assert!(spaces.list.is_empty());
    }

    /// Removing a machine forgets its workspaces and no other machine's.
    #[test]
    fn forgetting_a_machine_drops_only_its_workspaces() {
        let mut spaces = MachineSpaces::default();
        spaces.add("wsl", "/srv/app");
        spaces.add("box", "/srv/app");
        spaces.add("wsl", "/srv/web");
        assert!(spaces.forget_machines(|machine| machine == "wsl"));
        assert!(!spaces.forget_machines(|machine| machine == "wsl"));
        assert_eq!(roots(&spaces), [("box", "/srv/app")]);
    }

    /// Move up / Move down step within the workspace's machine, skipping
    /// the other machines' and stopping at either end; those stay put.
    #[test]
    fn stepping_moves_within_its_machine() {
        let mut spaces = MachineSpaces::default();
        for (machine, root) in [("wsl", "/a"), ("box", "/x"), ("wsl", "/b"), ("wsl", "/c")] {
            spaces.add(machine, root);
        }
        assert!(spaces.step("wsl", "/c", false));
        assert_eq!(
            roots(&spaces),
            [("wsl", "/a"), ("box", "/x"), ("wsl", "/c"), ("wsl", "/b")]
        );
        assert!(spaces.step("wsl", "/a", true));
        assert_eq!(
            roots(&spaces),
            [("wsl", "/c"), ("box", "/x"), ("wsl", "/a"), ("wsl", "/b")]
        );
        assert!(!spaces.step("wsl", "/c", false));
        assert!(!spaces.step("wsl", "/b", true));
        assert!(!spaces.step("box", "/x", true));
        assert!(!spaces.step("wsl", "/missing", true));
    }

    /// Dropped on another of its machine's, a workspace takes its place;
    /// on one of another machine's, or on itself, nothing moves.
    #[test]
    fn dropping_moves_onto_its_machines_workspace_only() {
        let mut spaces = MachineSpaces::default();
        for (machine, root) in [("wsl", "/a"), ("box", "/x"), ("wsl", "/b"), ("wsl", "/c")] {
            spaces.add(machine, root);
        }
        assert!(spaces.move_onto("wsl", "/a", ("wsl", "/c")));
        assert_eq!(
            roots(&spaces),
            [("wsl", "/b"), ("box", "/x"), ("wsl", "/c"), ("wsl", "/a")]
        );
        assert!(!spaces.move_onto("wsl", "/a", ("box", "/x")));
        assert!(!spaces.move_onto("wsl", "/a", ("wsl", "/a")));
        // Another machine's row with a root this machine also has moves
        // nothing either.
        spaces.add("box", "/b");
        assert!(!spaces.move_onto("wsl", "/a", ("box", "/b")));
        assert_eq!(spaces.list[3].name, "a");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gpui_kit::{TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::SessionInfo;

    use super::super::super::render::tests::drawn_workspace;
    use super::super::super::{Space, TabLayout, Workspace};
    use super::super::machines::launcher_tests::{next_record, redraw_until, relay_pair};
    use super::{SavedMachine, remote};
    use gentle_core::remote_machines::SshAddress;
    use gpui_kit::Entity;
    use pi_rpc::remote::Connection;

    /// Remote access's files for a test, removed after.
    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn listed(id: &str, cwd: Option<&str>) -> SessionInfo {
        SessionInfo {
            cwd: cwd.map(str::to_string),
            ..SessionInfo::named(id, id)
        }
    }

    type Served = (
        Entity<Workspace>,
        VisualTestContext,
        SavedMachine,
        Scratch,
        std::sync::mpsc::Receiver<serde_json::Value>,
    );

    /// A vertical sidebar with machine `box` connected and listing
    /// `sessions`; what `box` is sent arrives on the receiver.
    fn served(cx: &mut TestAppContext, name: &str, sessions: Vec<SessionInfo>) -> Served {
        served_with(cx, name, sessions, false)
    }

    /// [`served`], `box` offering terminals or not.
    fn served_with(
        cx: &mut TestAppContext,
        name: &str,
        sessions: Vec<SessionInfo>,
        terminals: bool,
    ) -> Served {
        use std::io::BufRead as _;

        let scratch = Scratch(std::env::temp_dir().join(format!(
            "gentle-machine-spaces-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let (workspace, mut cx) =
            drawn_workspace(cx, Space::new("app".into(), scratch.0.clone()), 1280., 1.);
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let connection =
            pi_rpc::remote::Connection::plain(pi_rpc::remote::Stream::Unix(ours), "box".into())
                .unwrap();
        let (sent, received) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(theirs).lines() {
                let Ok(line) = line else { break };
                if let Ok(message) = serde_json::from_str(&line) {
                    let _ = sent.send(message);
                }
            }
        });
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let mut hello = pi_rpc::remote::plain::hello();
        if terminals {
            hello["terminalSessions"] = true.into();
        }
        let (store, dir) = (scratch.0.join("settings.json"), scratch.0.join("remote"));
        cx.update(|_, cx| {
            remote::load(Some(store), Some(dir), false, cx);
            remote::serve_machine(saved.clone(), connection, &hello, sessions, cx);
            workspace.update(cx, |ws, cx| ws.set_tab_layout(TabLayout::Vertical, cx));
        });
        (workspace, cx, saved, scratch, received)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// The next message of type `kind` `box` is sent, and those before it.
    fn sent(
        received: &std::sync::mpsc::Receiver<serde_json::Value>,
        kind: &str,
    ) -> (serde_json::Value, Vec<serde_json::Value>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut before = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            let message = received
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no {kind} was sent"));
            if message["type"] == kind {
                return (message, before);
            }
            before.push(message);
        }
    }

    /// Click the `+` of `box`'s first workspace: its menu opens, and these
    /// `keys` pick in it.
    fn pick_from_plus(workspace: &Entity<Workspace>, keys: &str, cx: &mut VisualTestContext) {
        draw(cx);
        let plus = cx
            .debug_bounds("machine-workspace-new-session-0-0")
            .unwrap()
            .center();
        cx.simulate_click(plus, gpui_kit::Modifiers::none());
        draw(cx);
        assert!(
            workspace.read_with(cx, |ws, _| ws.popups_open()),
            "the + opened no menu"
        );
        cx.simulate_keystrokes(keys);
        draw(cx);
        assert!(!workspace.read_with(cx, |ws, _| ws.popups_open()));
    }

    fn started(id: &str, cwd: &str, since: u64) -> SessionInfo {
        SessionInfo {
            since: Some(since),
            ..listed(id, Some(cwd))
        }
    }

    /// The `+` of a machine workspace opens the local one's menu: New
    /// agent (a session in its folder there), New terminal while its
    /// machine offers terminals, and Continue last session.
    #[gpui_kit::test]
    fn the_plus_opens_new_agent_new_terminal_and_continue(cx: &mut TestAppContext) {
        let sessions = vec![listed("inside", Some("/srv/app/src"))];
        let (workspace, mut cx, saved, _scratch, received) =
            served_with(cx, "menu", sessions, true);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        // First: New agent.
        pick_from_plus(&workspace, "down enter", &mut cx);
        let (open, _) = sent(&received, "open");
        assert_eq!(open["cwd"], "/srv/app");
        // Third, after New terminal: Continue last session.
        pick_from_plus(&workspace, "down down down enter", &mut cx);
        let (attach, before) = sent(&received, "attach");
        assert_eq!(attach["session"], "inside");
        assert!(before.iter().all(|message| message["type"] != "open"));
    }

    /// Continue last session attaches to the session listed under the
    /// workspace whose activity began last: not one of a workspace nested
    /// in it, nor one outside it. Without terminals, New terminal isn't
    /// offered.
    #[gpui_kit::test]
    fn continue_last_session_attaches_to_the_latest_inside(cx: &mut TestAppContext) {
        let sessions = vec![
            started("older", "/srv/app/a", 10),
            started("newer", "/srv/app/b", 20),
            started("nested", "/srv/app/web/ui", 40),
            started("outside", "/srv/other", 30),
        ];
        let (workspace, mut cx, saved, _scratch, received) = served(cx, "continue", sessions);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.add_machine_space(&saved.fingerprint, "/srv/app/web", cx);
            })
        });
        pick_from_plus(&workspace, "down down enter", &mut cx);
        let (attach, _) = sent(&received, "attach");
        assert_eq!(attach["session"], "newer");
    }

    /// With no session inside the workspace, Continue last session can't
    /// be picked: the last item that can is New agent.
    #[gpui_kit::test]
    fn continue_last_session_is_unavailable_with_none_inside(cx: &mut TestAppContext) {
        let sessions = vec![listed("outside", Some("/srv/other"))];
        let (workspace, mut cx, saved, _scratch, received) = served(cx, "none", sessions);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        pick_from_plus(&workspace, "up enter", &mut cx);
        let (open, before) = sent(&received, "open");
        assert_eq!(open["cwd"], "/srv/app");
        assert!(before.iter().all(|message| message["type"] != "attach"));
    }

    /// A local workspace's `+` menu still offers New agent, New terminal
    /// and Continue last session, in that order: its second item opens a
    /// terminal tab in that workspace.
    #[gpui_kit::test]
    fn a_local_workspace_plus_still_opens_a_terminal_second(cx: &mut TestAppContext) {
        let (workspace, mut cx, _saved, _scratch, _received) = served(cx, "local", Vec::new());
        draw(&mut cx);
        let tabs =
            |cx: &mut VisualTestContext| workspace.read_with(cx, |ws, _| ws.spaces[0].tabs.len());
        let before = tabs(&mut cx);
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let at = gpui_kit::point(gpui_kit::px(10.), gpui_kit::px(10.));
                ws.open_workspace_add_menu(0, at, window, cx)
            })
        });
        draw(&mut cx);
        assert!(workspace.read_with(&cx, |ws, _| ws.popups_open()));
        cx.simulate_keystrokes("down down enter");
        draw(&mut cx);
        assert_eq!(tabs(&mut cx), before + 1);
        let kind = workspace.read_with(&cx, |ws, _| {
            let pane = ws.spaces[0].tabs.last().unwrap().leaves()[0];
            ws.panes[&pane].item.kind
        });
        assert_eq!(kind, super::super::super::PaneKind::Terminal);
    }

    /// A machine workspace's row shows the badge a local one does.
    #[gpui_kit::test]
    fn a_machine_workspace_row_shows_the_workspace_badge(cx: &mut TestAppContext) {
        let (workspace, mut cx, saved, _scratch, _received) = served(cx, "badge", Vec::new());
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        draw(&mut cx);
        let badge = cx
            .debug_bounds("machine-workspace-badge-0-0")
            .expect("no badge");
        let row = cx.debug_bounds("machine-workspace-0-0").unwrap();
        assert!(row.contains(&badge.center()));
    }

    /// A machine workspace lists under its machine even with no session;
    /// a session running inside one lists under the innermost, and only
    /// there; the rest stay in the machine's own list. Its `+` opens a
    /// session in its folder there, and the saved state carries it.
    #[gpui_kit::test]
    fn a_machine_workspace_lists_the_sessions_inside_it_under_its_machine(cx: &mut TestAppContext) {
        let sessions = vec![
            listed("inside", Some("/srv/app/src")),
            listed("deeper", Some("/srv/app/web/ui")),
            listed("sibling", Some("/srv/apps")),
            listed("unsaid", None),
        ];
        let (workspace, mut cx, saved, _scratch, received) = served(cx, "nest", sessions);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                for root in ["/srv/app", "/srv/app/web", "/srv/empty"] {
                    ws.add_machine_space(&saved.fingerprint, root, cx);
                }
                // The same folder again adds nothing.
                ws.add_machine_space(&saved.fingerprint, "/srv/app/", cx);
            })
        });
        draw(&mut cx);
        for row in [
            "machine-workspace-0-0",
            "machine-workspace-0-1",
            // No session there: listed all the same.
            "machine-workspace-0-2",
            "sidebar-remote-session-0-w0-0",
            "sidebar-remote-session-0-w1-0",
            // The machine's own list: the sibling folder and the unsaid one.
            "sidebar-remote-session-0-0",
            "sidebar-remote-session-0-1",
        ] {
            assert!(cx.debug_bounds(row).is_some(), "{row} isn't drawn");
        }
        for row in [
            "machine-workspace-0-3",
            "sidebar-remote-session-0-w0-1",
            "sidebar-remote-session-0-2",
            "machine-no-sessions",
        ] {
            assert!(cx.debug_bounds(row).is_none(), "{row} is drawn");
        }
        let nested = cx.debug_bounds("sidebar-remote-session-0-w0-0").unwrap();
        let space = cx.debug_bounds("machine-workspace-0-0").unwrap();
        let next = cx.debug_bounds("machine-workspace-0-1").unwrap();
        assert!(space.origin.y < nested.origin.y && nested.origin.y < next.origin.y);

        // Its + menu's New agent: a session in that folder, on that machine.
        let plus = cx
            .debug_bounds("machine-workspace-new-session-0-1")
            .unwrap()
            .center();
        cx.simulate_click(plus, gpui_kit::Modifiers::none());
        draw(&mut cx);
        cx.simulate_keystrokes("down enter");
        draw(&mut cx);
        let (open, _) = sent(&received, "open");
        assert_eq!(open["cwd"], "/srv/app/web");

        let saved_spaces = workspace.read_with(&cx, |ws, cx| ws.snapshot(cx).machine_workspaces);
        let roots: Vec<_> = saved_spaces
            .iter()
            .map(|space| {
                (
                    space.machine.as_str(),
                    space.name.as_str(),
                    space.root.as_str(),
                )
            })
            .collect();
        let machine = saved.fingerprint.as_str();
        assert_eq!(
            roots,
            [
                (machine, "app", "/srv/app"),
                (machine, "web", "/srv/app/web"),
                (machine, "empty", "/srv/empty"),
            ]
        );

        // Folded, its sessions hide; removed, they go back to the machine.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.toggle_machine_space(&saved.fingerprint, "/srv/app/web", cx);
            })
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("sidebar-remote-session-0-w1-0").is_none());
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.remove_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.remove_machine_space(&saved.fingerprint, "/srv/app/web", cx);
            })
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("sidebar-remote-session-0-3").is_some());
        assert!(cx.debug_bounds("machine-workspace-0-0").is_some());
        assert!(cx.debug_bounds("machine-workspace-0-1").is_none());
    }

    /// Removing a machine from the list forgets its workspaces, and only
    /// its own: one of a machine not listed (not loaded yet, say) stays, as
    /// do a listed machine's while it is merely disconnected.
    #[gpui_kit::test]
    fn removing_a_machine_forgets_its_workspaces(cx: &mut TestAppContext) {
        let (workspace, mut cx, saved, scratch, _received) = served(cx, "removed", Vec::new());
        // Where the machine list is saved, for the removal to save it.
        std::fs::create_dir_all(scratch.0.join("remote")).unwrap();
        // As `Workspace::new` does; the test's workspace is built without it.
        let _removals =
            cx.update(|_, cx| workspace.update(cx, |_, cx| Workspace::follow_machine_removals(cx)));
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.add_machine_space("not-loaded", "/srv/app", cx);
            });
            remote::set_machine_state(
                &saved.fingerprint,
                remote::MachineState::Unreachable("gone".into()),
                cx,
            );
        });
        draw(&mut cx);
        let machines = |cx: &mut VisualTestContext| -> Vec<String> {
            workspace.read_with(cx, |ws, cx| {
                ws.snapshot(cx)
                    .machine_workspaces
                    .into_iter()
                    .map(|space| space.machine)
                    .collect()
            })
        };
        assert_eq!(
            machines(&mut cx),
            [saved.fingerprint.clone(), "not-loaded".into()]
        );
        cx.update(|_, cx| remote::remove_machine(&saved.fingerprint, cx));
        draw(&mut cx);
        assert_eq!(machines(&mut cx), ["not-loaded".to_string()]);
    }

    /// While searching, a machine whose only match is one of its
    /// workspaces' names still lists, with that workspace and not the
    /// others; a workspace holding a matching session lists too.
    #[gpui_kit::test]
    fn searching_finds_a_machine_by_its_workspace(cx: &mut TestAppContext) {
        let sessions = vec![listed("inside", Some("/srv/app/src"))];
        let (workspace, mut cx, saved, _scratch, _received) = served(cx, "search", sessions);
        let search = |query: &'static str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.tab_search
                        .update(cx, |state, cx| state.set_value(query, window, cx))
                })
            });
            draw(cx);
        };
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.add_machine_space(&saved.fingerprint, "/srv/empty", cx);
            })
        });
        search("EMPT", &mut cx);
        assert!(cx.debug_bounds("sidebar-machine-0").is_some());
        assert!(cx.debug_bounds("machine-workspace-0-1").is_some());
        assert!(cx.debug_bounds("machine-workspace-0-0").is_none());
        search("insi", &mut cx);
        assert!(cx.debug_bounds("machine-workspace-0-0").is_some());
        assert!(cx.debug_bounds("sidebar-remote-session-0-w0-0").is_some());
        assert!(cx.debug_bounds("machine-workspace-0-1").is_none());
        search("nothing-matches", &mut cx);
        assert!(cx.debug_bounds("sidebar-machine-0").is_none());
    }

    /// A machine workspace's `+` shows only while its machine is
    /// connected; the workspace itself stays.
    #[gpui_kit::test]
    fn the_plus_hides_while_the_machine_is_away(cx: &mut TestAppContext) {
        let (workspace, mut cx, saved, _scratch, _received) = served(cx, "away", Vec::new());
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        draw(&mut cx);
        assert!(
            cx.debug_bounds("machine-workspace-new-session-0-0")
                .is_some()
        );
        cx.update(|_, cx| {
            remote::set_machine_state(
                &saved.fingerprint,
                remote::MachineState::Unreachable("gone".into()),
                cx,
            );
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("machine-workspace-0-0").is_some());
        assert!(
            cx.debug_bounds("machine-workspace-new-session-0-0")
                .is_none()
        );
    }

    /// Picking a folder that already is one of the machine's workspaces
    /// adds nothing and unfolds that one, so it shows.
    #[gpui_kit::test]
    fn picking_an_added_folder_again_unfolds_it(cx: &mut TestAppContext) {
        let (workspace, mut cx, saved, _scratch, _received) = served(cx, "again", Vec::new());
        let spaces = cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.toggle_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.add_machine_space(&saved.fingerprint, "/srv/app/", cx);
                ws.machine_spaces.list.clone()
            })
        });
        assert_eq!(spaces.len(), 1);
        assert!(spaces[0].sidebar_expanded);
    }

    /// Renaming in place: Enter and leaving the field apply the name,
    /// Escape puts the old one back.
    #[gpui_kit::test]
    fn renaming_applies_on_enter_or_blur_and_escape_cancels(cx: &mut TestAppContext) {
        let (workspace, mut cx, saved, _scratch, _received) = served(cx, "rename", Vec::new());
        let machine = saved.fingerprint.clone();
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.add_machine_space(&machine, "/srv/app", cx))
        });
        draw(&mut cx);
        let type_name = |name: &'static str, cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                workspace.update(cx, |ws, cx| {
                    ws.start_machine_space_rename(&machine, "/srv/app", window, cx);
                    let input = ws.machine_spaces.rename.as_ref().unwrap().input.clone();
                    input.update(cx, |state, cx| state.set_value(name, window, cx));
                })
            });
            draw(cx);
        };
        let name = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |ws, _| ws.machine_spaces.list[0].name.clone())
        };
        type_name("web", &mut cx);
        cx.simulate_keystrokes("enter");
        draw(&mut cx);
        assert_eq!(name(&mut cx), "web");
        type_name("site", &mut cx);
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert_eq!(name(&mut cx), "web");
        assert!(workspace.read_with(&cx, |ws, _| ws.machine_spaces.rename.is_none()));
        // GPUI tells of a blur only in an active window.
        cx.update(|window, _| window.activate_window());
        type_name("docs", &mut cx);
        cx.update(|window, cx| workspace.update(cx, |ws, cx| ws.focus.focus(window, cx)));
        draw(&mut cx);
        assert_eq!(name(&mut cx), "docs");
    }

    /// A machine with no workspace of its own lists its sessions flat, in
    /// its server's order, as before.
    #[gpui_kit::test]
    fn a_machine_without_workspaces_lists_its_sessions_flat(cx: &mut TestAppContext) {
        let sessions = vec![
            listed("one", Some("/srv/app")),
            listed("two", Some("/srv/other")),
            listed("three", None),
        ];
        let (_workspace, mut cx, _saved, _scratch, _received) = served(cx, "flat", sessions);
        draw(&mut cx);
        let rows: Vec<_> = [
            "sidebar-remote-session-0-0",
            "sidebar-remote-session-0-1",
            "sidebar-remote-session-0-2",
        ]
        .into_iter()
        .map(|row| cx.debug_bounds(row).expect(row).origin.y)
        .collect();
        assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(cx.debug_bounds("sidebar-remote-session-0-3").is_none());
        assert!(cx.debug_bounds("machine-workspace-0-0").is_none());
    }

    /// `box`'s shells as it lists them: each id and the folder it runs in.
    fn shells(list: &[(&str, &str)]) -> Vec<remote::TerminalInfo> {
        list.iter()
            .map(|(terminal, cwd)| remote::TerminalInfo {
                terminal: (*terminal).into(),
                cwd: (*cwd).into(),
            })
            .collect()
    }

    /// Shell `id` of `box` shown in a pane of its own, as a relay terminal.
    fn show_shell(
        workspace: &Entity<Workspace>,
        saved: &SavedMachine,
        id: &str,
        cx: &mut VisualTestContext,
    ) -> Connection {
        let (desktop, relay) = relay_pair();
        let machine = saved.fingerprint.clone();
        cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                let shell = remote::RelayTerminal::for_test(desktop, id);
                ws.show_relay_terminal(machine, "box · shell".into(), shell, None, window, cx);
            })
        });
        relay
    }

    /// Whether the row `selector` names is drawn inside the row `holder`.
    fn drawn_inside(
        cx: &mut VisualTestContext,
        selector: &'static str,
        holder: &'static str,
    ) -> bool {
        match (cx.debug_bounds(selector), cx.debug_bounds(holder)) {
            (Some(row), Some(holder)) => holder.contains(&row.center()),
            _ => false,
        }
    }

    /// A machine's shells whose folder is inside one of its workspaces
    /// list under it (the innermost), open in a pane or not, and not in the
    /// machine's own list.
    #[gpui_kit::test]
    fn a_terminal_inside_a_machine_workspace_lists_under_it(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (workspace, mut cx, saved, _scratch, _received) =
            served_with(cx, "terminals-in", Vec::new(), true);
        cx.update(|_, cx| {
            remote::set_terminal_list(
                &saved.fingerprint,
                shells(&[("shell", "/srv/app/src"), ("deeper", "/srv/app/web/ui")]),
                cx,
            );
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx);
                ws.add_machine_space(&saved.fingerprint, "/srv/app/web", cx);
            })
        });
        let _shell = show_shell(&workspace, &saved, "shell", &mut cx);
        draw(&mut cx);
        for row in [
            "machine-workspace-terminal-0-0-0",
            "machine-workspace-terminal-0-1-0",
        ] {
            assert!(cx.debug_bounds(row).is_some(), "{row} isn't drawn");
        }
        for row in [
            "machine-workspace-terminal-0-0-1",
            "machine-workspace-terminal-0-1-1",
            "machine-no-sessions",
        ] {
            assert!(cx.debug_bounds(row).is_none(), "{row} is drawn");
        }
        // The open shell under the outer one, the listed one under the inner.
        assert!(drawn_inside(
            &mut cx,
            "open-relay-terminal",
            "machine-workspace-terminal-0-0-0"
        ));
        assert!(drawn_inside(
            &mut cx,
            "detached-relay-terminal",
            "machine-workspace-terminal-0-1-0"
        ));
        let outer = cx.debug_bounds("machine-workspace-0-0").unwrap();
        let nested = cx.debug_bounds("machine-workspace-terminal-0-0-0").unwrap();
        let inner = cx.debug_bounds("machine-workspace-0-1").unwrap();
        assert!(outer.origin.y < nested.origin.y && nested.origin.y < inner.origin.y);

        // Folded, its shells hide with its sessions.
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| {
                ws.toggle_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        draw(&mut cx);
        assert!(
            cx.debug_bounds("machine-workspace-terminal-0-0-0")
                .is_none()
        );
        assert!(
            cx.debug_bounds("machine-workspace-terminal-0-1-0")
                .is_some()
        );
    }

    /// A machine's shells outside every workspace of it (a sibling folder
    /// too) stay in the machine's own list, after its workspaces.
    #[gpui_kit::test]
    fn a_terminal_outside_the_machine_workspaces_stays_in_its_list(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let (workspace, mut cx, saved, _scratch, _received) =
            served_with(cx, "terminals-out", Vec::new(), true);
        cx.update(|_, cx| {
            remote::set_terminal_list(
                &saved.fingerprint,
                shells(&[("shell", "/srv/apps"), ("other", "/srv/other")]),
                cx,
            );
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        let _shell = show_shell(&workspace, &saved, "shell", &mut cx);
        draw(&mut cx);
        assert!(
            cx.debug_bounds("machine-workspace-terminal-0-0-0")
                .is_none()
        );
        let space = cx.debug_bounds("machine-workspace-0-0").unwrap();
        for row in ["open-relay-terminal", "detached-relay-terminal"] {
            let drawn = cx.debug_bounds(row).unwrap_or_else(|| panic!("{row}"));
            assert!(space.origin.y < drawn.origin.y, "{row}");
        }
    }

    /// A shell the workspace's New terminal opens lists under it at once,
    /// before its machine lists its shells again.
    #[gpui_kit::test]
    fn a_terminal_the_workspace_opens_lists_under_it_at_once(cx: &mut TestAppContext) {
        use remote::TestTerminalConnections;
        use serde_json::json;

        cx.executor().allow_parking();
        let (workspace, mut cx, saved, _scratch, _received) =
            served_with(cx, "terminals-new", Vec::new(), true);
        let mut hello = pi_rpc::remote::plain::hello();
        hello["terminalSessions"] = true.into();
        let (desktop, relay) = relay_pair();
        // The listing asked after the open is never answered.
        let (lister, _unanswered) = relay_pair();
        cx.update(|_, cx| {
            remote::set_terminal_list(&saved.fingerprint, Vec::new(), cx);
            let mut queue = TestTerminalConnections::default();
            queue.0.push_back((desktop, hello.clone()));
            queue.0.push_back((lister, hello));
            cx.set_global(queue);
            workspace.update(cx, |ws, cx| {
                ws.add_machine_space(&saved.fingerprint, "/srv/app", cx)
            })
        });
        // Second: New terminal.
        pick_from_plus(&workspace, "down down enter", &mut cx);
        let open = next_record(&mut cx, &relay);
        assert_eq!(open["type"], "terminal_open");
        assert_eq!(open["cwd"], "/srv/app");
        relay
            .send(&json!({"type":"terminal_opened", "id":open["id"], "terminal":"t1"}))
            .unwrap();
        redraw_until(&mut cx, |cx| {
            workspace.read_with(cx, |ws, cx| {
                ws.relay_terminal_pane(&saved.fingerprint, "t1", cx)
                    .is_some()
            })
        });
        draw(&mut cx);
        assert!(drawn_inside(
            &mut cx,
            "open-relay-terminal",
            "machine-workspace-terminal-0-0-0"
        ));
    }

    /// A machine with no workspace of its own lists its shells as before:
    /// open ones, then the rest, after its sessions.
    #[gpui_kit::test]
    fn a_machine_without_workspaces_lists_its_terminals_as_before(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let sessions = vec![listed("one", Some("/srv/app"))];
        let (workspace, mut cx, saved, _scratch, _received) =
            served_with(cx, "terminals-flat", sessions, true);
        cx.update(|_, cx| {
            remote::set_terminal_list(
                &saved.fingerprint,
                shells(&[("shell", "/srv/app"), ("other", "/srv/app/src")]),
                cx,
            )
        });
        let _shell = show_shell(&workspace, &saved, "shell", &mut cx);
        draw(&mut cx);
        let rows: Vec<_> = [
            "sidebar-remote-session-0-0",
            "open-relay-terminal",
            "detached-relay-terminal",
        ]
        .into_iter()
        .map(|row| cx.debug_bounds(row).expect(row).origin.y)
        .collect();
        assert!(rows.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            cx.debug_bounds("machine-workspace-terminal-0-0-0")
                .is_none()
        );
    }
}
