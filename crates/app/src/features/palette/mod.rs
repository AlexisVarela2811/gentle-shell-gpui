//! The switcher (⌘K), after Tern's: one search field over segmented
//! categories — the app's screens and pane commands plus every Gentle Shell
//! slash command the backend reports, the window's workspaces (switch,
//! rename, delete, create), files under the workspace root and git branches.

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use gentle_core::command_key;
use gentle_core::commands::Screen;
use gentle_core::fuzzy::{FileEntry, Needle};

use crate::features::workspaces::{LayoutPreset, TabLayout};
use crate::shared::language;

mod commands;
mod keyboard;
mod rows;
mod sources;
#[cfg(test)]
mod tests;
mod view;

use commands::{card_rows, command_row, screen_rows};
pub use sources::switch_branch;
pub(crate) use sources::walk_files;
use sources::{Branch, list_branches};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteAction {
    Providers,
    Profiles,
    Sessions,
    Usage,
    Memory,
    Docs,
    History,
    Devices,
    Settings,
    /// Configuration → Remote access, where machines are added.
    AddMachine,
    /// Create (if missing) and open the user's `keymap.json`.
    OpenKeymap,
    /// Re-read `keymap.json` and rebind every shortcut.
    ReloadKeymap,
    /// The onboarding screen: dependency checks and installs.
    Setup,
    /// The first-run welcome screen, from its intro.
    Welcome,
    /// Put the `gsd` command on the user's PATH.
    InstallGsd,
    #[cfg(target_os = "linux")]
    DesktopEntry {
        install: bool,
    },
    /// The folder explorer: pick a folder and open Gentle Shell there.
    OpenExplorer,
    Agents,
    /// A new tab with an agent pane.
    NewTab,
    NewTerminalTab,
    NewCanvasTab,
    /// A new pane of the focused kind, tiled Hyprland-style.
    TilePane,
    SplitRight,
    SplitDown,
    SplitLeft,
    SplitUp,
    FocusPaneLeft,
    FocusPaneRight,
    FocusPaneUp,
    FocusPaneDown,
    ResizePaneLeft,
    ResizePaneRight,
    ResizePaneUp,
    ResizePaneDown,
    TogglePaneMode,
    /// Split the focused pane with an agent / terminal beside it.
    NewAgentPane,
    NewTerminalPane,
    /// The focused pane leaves its tab for a new one right after it.
    MoveToNewTab,
    /// Every pane of the shown tab in a tab of its own.
    UnsplitTab,
    ClosePane,
    ReopenClosed,
    /// Resume the newest saved session of the shown workspace not already open.
    ContinueLastSession,
    ToggleSidebar,
    /// Compact the vertical tab sidebar to its icon rail, or expand it.
    ToggleCompactSidebar,
    /// Show or hide the vertical tab sidebar.
    ToggleTabsSidebar,
    /// Move through the tab sidebar from the keyboard.
    BrowseTabs,
    /// Go back to the Command center.
    CommandCenter,
    OpenFiles,
    OpenGit,
    SetLayoutPreset(LayoutPreset),
    /// Focus the active pane's composer (⌘L / Ctrl+Shift+L).
    FocusComposer,
    /// Show the Files sidebar and focus the file tree (⌘⇧B / Ctrl+Shift+B).
    FocusFiles,
    /// Show the Files sidebar and focus the changes list (⌘⇧G / Ctrl+Shift+G).
    FocusChanges,
    /// Switch to the next / previous tab in this workspace.
    NextTab,
    PrevTab,
    /// Switch to the next / previous workspace in sidebar order.
    NextWorkspace,
    PrevWorkspace,
    /// Switch to the next / previous agent tab in this workspace.
    NextAgent,
    PrevAgent,
    /// Move focus to the next / previous pane in this tab.
    FocusNextPane,
    FocusPrevPane,
    /// Switch to tab N (9 = the last tab).
    ActivateTab(usize),
    SetTabLayout(TabLayout),
    /// Send `/name` as a prompt in the active agent pane.
    Command(String),
    /// A Gentle Shell command whose UI is terminal-only, opened natively.
    Screen(Screen),
    SwitchWorkspace(usize),
    /// Show the tab with this id, in whichever workspace it is.
    GoToTab(usize),
    /// Rename the workspace with this id: its index may change while the
    /// palette is open.
    RenameWorkspace {
        id: u64,
        name: String,
    },
    DeleteWorkspace(usize),
    /// A new workspace named `name`, rooted at the current folder. One in
    /// another folder comes from the explorer ([`Self::OpenExplorer`]).
    CreateWorkspace {
        name: String,
    },
    /// Show the workspace at a recent folder, creating it when there is none.
    OpenFolder(PathBuf),
    /// Remove a folder from the recent folders; the palette stays open.
    ForgetFolder(PathBuf),
    /// Select the machine whose key it is, as its row in the sidebar's
    /// Machines does: ⌘O browses its folders.
    SelectMachine(String),
    /// Show the tab following a machine's session, or open one: another
    /// machine's, or one of this machine's that no tab holds.
    OpenRemoteSession(crate::features::remote::SessionRef),
    /// Pick a folder on the machine whose key it is to start a session in.
    NewRemoteSession(String),
    OpenFile(PathBuf),
    /// Asks for confirmation before running `git switch`.
    SwitchBranch(String),
    /// An agent tab in the worktree a branch is checked out in.
    OpenWorktree(PathBuf),
    /// Maximize, restore, hide or close the browser card that had the keyboard
    /// (the workspace's id for it).
    BrowserCard {
        stage: u64,
        command: CardCommand,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardCommand {
    Maximize,
    Restore,
    Hide,
    Close,
}

/// The browser card that had the keyboard when the switcher opened (on the
/// card or in its page), for its commands.
pub struct BrowserCard {
    /// The workspace's id for it.
    pub stage: u64,
    pub title: String,
    pub maximized: bool,
    /// In the window's right column, where cards don't maximize.
    pub docked: bool,
}

pub enum PaletteEvent {
    Run(PaletteAction),
    /// The inline rename closed, committed or not: the workspaces may have
    /// changed behind it, so the list wants them as they are now.
    RenameClosed,
    Close,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    All,
    Commands,
    Workspaces,
    Tabs,
    Files,
    Branches,
}

const CATEGORIES: [Category; 6] = [
    Category::All,
    Category::Commands,
    Category::Workspaces,
    Category::Tabs,
    Category::Files,
    Category::Branches,
];

impl Category {
    /// Its chip in the category row.
    fn label(self, cx: &App) -> String {
        language::text(
            cx,
            match self {
                Category::All => "palette.category.all",
                Category::Commands => "palette.category.commands",
                Category::Workspaces => "palette.category.workspaces",
                Category::Tabs => "palette.category.tabs",
                Category::Files => "palette.category.files",
                Category::Branches => "palette.category.branches",
            },
        )
    }

    /// The search field's prompt while this category is shown.
    fn placeholder(self, cx: &App) -> String {
        language::text(
            cx,
            match self {
                Category::All => "palette.placeholder.all",
                Category::Commands => "palette.placeholder.commands",
                Category::Workspaces => "palette.placeholder.workspaces",
                Category::Tabs => "palette.placeholder.tabs",
                Category::Files => "palette.placeholder.files",
                Category::Branches => "palette.placeholder.branches",
            },
        )
    }
}

/// A workspace as the switcher lists it.
#[derive(Clone, Debug)]
pub struct WorkspaceRow {
    /// The same workspace's while the app runs, wherever it moves.
    pub id: u64,
    /// Index in the window's workspace list.
    pub index: usize,
    pub name: String,
    pub tabs: usize,
    pub current: bool,
    pub activity: Activity,
}

/// What a workspace's agents are doing: how many work, how many wait on
/// you (an agent that waits isn't counted as working), and how many finished
/// a run nobody has seen yet (issue #586).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub working: usize,
    pub needs_you: usize,
    pub done: usize,
}

/// A tab of any workspace as the palette lists it.
#[derive(Clone, Debug)]
pub struct TabRow {
    /// The tab's id: its index may change while the palette is open.
    pub id: usize,
    pub title: String,
    pub workspace: String,
    pub icon: IconName,
    /// The tab on screen.
    pub current: bool,
    /// Instead of a tab, one of this machine's sessions no tab holds,
    /// listed under `workspace`: choosing it opens a tab attached to it.
    pub detached: Option<crate::features::remote::SessionRef>,
}

pub struct PaletteInput {
    pub tabs: Vec<TabRow>,
    /// Slash commands of the active agent pane.
    pub commands: Vec<gentle_core::commands::SlashCommand>,
    pub workspaces: Vec<WorkspaceRow>,
    /// Folders recently opened or closed as workspaces, most recent first,
    /// without those open now: listed once checked on disk.
    pub recent: Task<Vec<PathBuf>>,
    /// The current workspace's root, for files and branches.
    pub root: PathBuf,
    pub category: Category,
    /// Current window tab placement; determines the available view command.
    pub tab_layout: TabLayout,
    /// The browser card with the keyboard: its commands come first.
    pub browser_card: Option<BrowserCard>,
}

#[derive(Clone)]
struct Row {
    icon: IconName,
    title: String,
    meta: String,
    detail: String,
    group: String,
    action: PaletteAction,
    /// A command the backend lists but can't run yet: shown, never run.
    pending: bool,
    /// The workspace's id: its row gets rename/delete buttons.
    workspace: Option<u64>,
    current: bool,
}

/// The inline rename of a workspace.
struct Renaming {
    /// The workspace's id.
    id: u64,
    /// The name the field opened with.
    from: String,
    input: Entity<InputState>,
}

enum Line {
    Header(String),
    Row(usize),
}

pub(crate) const MAX_FILES: usize = 20_000;

pub struct PaletteView {
    tabs: Vec<TabRow>,
    query: Entity<InputState>,
    category: Category,
    selected: usize,
    commands: Vec<Row>,
    workspaces: Vec<WorkspaceRow>,
    recent: Vec<PathBuf>,
    root: PathBuf,
    files: Option<Vec<FileEntry>>,
    branches: Option<Vec<Branch>>,
    renaming: Option<Renaming>,
    /// The query as last matched.
    needle: Needle,
    /// Matched rows and their display lines, recomputed by
    /// [`Self::refresh_rows`] when the query, category or sources change.
    rows: Vec<Row>,
    lines: Vec<Line>,
    scroll: ScrollHandle,
    /// The workspace switcher's keys, one cap each, for the footer.
    switch_keys: Vec<SharedString>,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

impl EventEmitter<PaletteEvent> for PaletteView {}

impl PaletteView {
    pub fn new(input: PaletteInput, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder(input.category.placeholder(cx)));
        query.update(cx, |state, cx| state.focus(window, cx));
        let subscription = cx.subscribe(&query, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.selected = 0;
                this.scroll.scroll_to_item(0);
                this.refresh_rows(cx);
                cx.notify();
            }
        });
        let mut commands = input
            .browser_card
            .map(|card| card_rows(card, cx))
            .unwrap_or_default();
        commands.extend(screen_rows(input.tab_layout, cx));
        commands.extend(
            input
                .commands
                .into_iter()
                .filter_map(|command| command_row(command, cx)),
        );

        let root = input.root.clone();
        let files = cx.spawn(async move |this, cx| {
            let files = cx
                .background_executor()
                .spawn(async move {
                    walk_files(&root, MAX_FILES)
                        .into_iter()
                        .map(FileEntry::new)
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.files = Some(files);
                this.refresh_rows(cx);
                cx.notify();
            });
        });
        let root = input.root.clone();
        let branches = cx.spawn(async move |this, cx| {
            let branches = cx
                .background_executor()
                .spawn(async move { list_branches(&root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.branches = Some(branches);
                this.refresh_rows(cx);
                cx.notify();
            });
        });

        let recent = cx.spawn(async move |this, cx| {
            let recent = input.recent.await;
            let _ = this.update(cx, |this, cx| {
                this.recent = recent;
                this.refresh_rows(cx);
                cx.notify();
            });
        });

        let mut this = Self {
            tabs: input.tabs,
            query,
            category: input.category,
            selected: 0,
            commands,
            workspaces: input.workspaces,
            recent: Vec::new(),
            root: input.root,
            files: None,
            branches: None,
            renaming: None,
            needle: Needle::default(),
            rows: Vec::new(),
            lines: Vec::new(),
            scroll: ScrollHandle::new(),
            switch_keys: switch_keys(cx),
            _subscriptions: vec![subscription],
            _tasks: vec![files, branches, recent],
        };
        this.refresh_rows(cx);
        this
    }

    /// Run a row's action. A branch's worktree whose folder is gone (its
    /// row says so) opens no agent tab.
    fn run(action: &PaletteAction, pending: bool, cx: &mut Context<Self>) {
        if pending {
            return;
        }
        if let PaletteAction::OpenWorktree(folder) = action
            && !folder.exists()
        {
            return;
        }
        cx.emit(PaletteEvent::Run(action.clone()));
    }

    /// The recent folders listed now, in order.
    #[cfg(test)]
    pub(crate) fn listed_folders(&self) -> Vec<PathBuf> {
        let actions = self.rows.iter().map(|row| &row.action);
        actions
            .filter_map(|action| match action {
                PaletteAction::OpenFolder(folder) => Some(folder.clone()),
                _ => None,
            })
            .collect()
    }

    /// The names of the workspaces listed now, in order.
    #[cfg(test)]
    pub(crate) fn listed_workspaces(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|row| row.workspace.is_some())
            .map(|row| row.title.clone())
            .collect()
    }

    pub fn category(&self) -> Category {
        self.category
    }

    pub fn set_category(
        &mut self,
        category: Category,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.category = category;
        self.selected = 0;
        if self.renaming.take().is_some() {
            cx.emit(PaletteEvent::RenameClosed);
        }
        self.scroll.scroll_to_item(0);
        let placeholder = category.placeholder(cx);
        self.query.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
            state.focus(window, cx);
        });
        self.refresh_rows(cx);
        cx.notify();
    }

    /// The workspaces changed while the switcher is open (an agent started,
    /// finished or asked something): re-list them in place.
    pub fn set_workspaces(
        &mut self,
        workspaces: Vec<WorkspaceRow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspaces = workspaces;
        // The field goes with its workspace, and leaves the keyboard it had
        // to the search field.
        let gone = self
            .renaming
            .take_if(|renaming| !self.workspaces.iter().any(|w| w.id == renaming.id));
        if gone.is_some_and(|gone| gone.input.focus_handle(cx).is_focused(window)) {
            self.query.update(cx, |state, cx| state.focus(window, cx));
        }
        self.refresh_rows(cx);
        cx.notify();
    }

    /// Only what their agents do changed: the rows stay, and with them the
    /// one Enter runs. The workspaces they name may have moved or gone since:
    /// each takes its own's activity, or keeps what it had.
    pub fn set_activity(&mut self, workspaces: Vec<WorkspaceRow>, cx: &mut Context<Self>) {
        for shown in &mut self.workspaces {
            if let Some(now) = workspaces.iter().find(|now| now.id == shown.id) {
                shown.activity = now.activity;
            }
        }
        cx.notify();
    }
}

/// The workspace switcher's keys as caps: ⌃ ⌘ K on a Mac; elsewhere Ctrl Alt
/// K, with the command key chosen in Ctrl's place (Super Alt K).
fn switch_keys(cx: &App) -> Vec<SharedString> {
    if cfg!(target_os = "macos") {
        return ["⌃", "⌘", "K"].map(SharedString::from).to_vec();
    }
    let (command, desktop) = crate::shared::command_key::current(cx);
    let keys = command_key::keys("ctrl-cmd-k", "ctrl-alt-k", command, desktop);
    command_key::display(&keys, desktop)
        .split('+')
        .map(|cap| SharedString::from(cap.to_owned()))
        .collect()
}
