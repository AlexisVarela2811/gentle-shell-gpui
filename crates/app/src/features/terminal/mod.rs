//! A real terminal pane: the user's login shell in a PTY (rio-vt's
//! `teletypewriter` + `Machine` + `Crosswords`) or a relay-owned shell,
//! painted cell-accurately with GPUI.

mod apc;
mod boxdrawing;
mod card;
mod colors;
mod images;
mod keys;
mod link_menu;
mod links;
mod mouse;
mod paste;

pub(crate) use keys::{CONTEXT as KEY_CONTEXT, SendKeystroke, shortcut_catalog};

use card::{Hovered, PastedPaths, PathBounds, PathPaint, PathSpans, hovered_path, paint_card};
use images::{ImageLayer, ImagePaint, ImageStore, convert, image_paints, paint_images};
use link_menu::{Choice, Menu, MenuEvent, System, choices, labels, web_labels};
use links::{Links, ask, repository_root_of};
use paste::{
    ClipboardPaste, MAX_PASTED_IMAGES, PastedImage, SavedImages, TempImages, clipboard_paste,
    paste_sends_ctrl_v, pasted_paths_text, save_images,
};

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use gentle_core::box_drawing::{self, Corner, Piece};
use gentle_core::double_interrupt::{self, DoubleInterrupt, Outcome};
use gentle_core::paths::ShellKind;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{WindowExt as _, notification::Notification};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rio_vt::ansi::CursorShape;
use rio_vt::ansi::graphics::{KITTY_PLACEHOLDER, OverlayViewport};
use rio_vt::config::colors::{AnsiColor, NamedColor};
use rio_vt::corcovado::channel::Sender as MachineSender;
use rio_vt::crosswords::grid::Scroll;
use rio_vt::crosswords::pos::{Column, Line, Pos, Side};
use rio_vt::crosswords::square::{Square, Wide};
use rio_vt::crosswords::style::StyleFlags;
use rio_vt::crosswords::{Crosswords, CrosswordsSize, Mode};
use rio_vt::event::sync::FairMutex;
use rio_vt::event::{EventListener, Msg, RioEvent, TerminalDamage, WindowId, WindowSize};
use rio_vt::performer::Machine;
use rio_vt::performer::handler::Processor;
use rio_vt::selection::{Selection, SelectionType};
use rio_vt::teletypewriter;

use crate::features::files::FileDrag;
use crate::features::remote::{self, RelayTerminal, TerminalRecord};
use crate::platform::shell_idle::ShellIdle;
use crate::shared::language;
use crate::shared::ui;

/// Lines of scrollback the pane keeps: alacritty's default, which the pane
/// always had.
const SCROLLBACK_LINES: usize = 10_000;

/// The pane's default cursor shape: a thin line, as the user asked for over
/// the engine's (and alacritty's) block. A program can still ask for another.
const DEFAULT_CURSOR: CursorShape = CursorShape::Beam;

/// Font size and padding in px at 100 %; they follow the interface size.
const FONT_SIZE: f32 = 13.;
const LINE_HEIGHT: f32 = 1.3;
const PADDING: f32 = 10.;

pub(crate) const INITIAL_GRID: (u16, u16) = (24, 80);

/// The terminal's font size: its own chosen size at the interface zoom,
/// independent of the interface font size (which sets the rem).
fn font_size(window: &Window) -> Pixels {
    ui::terminal_px(FONT_SIZE, window.rem_size())
}

/// Events a terminal pane reports to its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The OSC title changed (or was reset); re-read [`TerminalView::title`].
    TitleChanged,
    /// The shell process exited; the workspace closes the pane.
    Exited,
    /// Ctrl+C twice at an idle prompt: close the pane like ⌘W would.
    CloseRequested,
    /// This computer's shell wrote ([`TerminalView::shell_cwd`] may have
    /// changed: a `cd` prints its prompt), at most once every
    /// [`SHELL_WROTE_EVERY`]; a write within it is told when it is up.
    ShellWrote,
    /// A file link was clicked: the host shows the file, at its line, the
    /// way it opens an agent's file.
    OpenPath { path: PathBuf, line: Option<u32> },
}

/// Forwards PTY/terminal events from the I/O thread to the view.
#[derive(Clone)]
struct Listener {
    events: async_channel::Sender<RioEvent>,
    relay: bool,
}

impl EventListener for Listener {
    fn send_event(&self, event: RioEvent, _: WindowId) {
        // OSC 52 from a relay is untrusted. Human copy and paste bypass
        // these emulator events and still use the host clipboard.
        if !self.relay
            || !matches!(
                event,
                RioEvent::ClipboardStore(..) | RioEvent::ClipboardLoad(..)
            )
        {
            let _ = self.events.try_send(event);
        }
    }
}

/// Where the grid was last painted; shared with the paint closure so mouse
/// events can map pixels to cells.
struct Geometry {
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    columns: usize,
    lines: usize,
    /// The grid the engine was last sized to, its cells' pixels included:
    /// it is told again only when this changes.
    engine_size: Option<(usize, usize, u16, u16)>,
}

impl Geometry {
    /// One cell in whole pixels: what the PTY's window size always reported.
    fn cell_px(&self) -> (u16, u16) {
        (
            f32::from(self.cell.width) as u16,
            f32::from(self.cell.height) as u16,
        )
    }

    /// The grid for the engine, which sizes images with the cell's pixels.
    fn size(&self) -> CrosswordsSize {
        let (width, height) = self.cell_px();
        CrosswordsSize::new_with_dimensions(
            self.columns,
            self.lines,
            u32::from(width) * self.columns as u32,
            u32::from(height) * self.lines as u32,
            u32::from(width),
            u32::from(height),
        )
    }

    fn window_size(&self) -> WindowSize {
        let (width, height) = self.cell_px();
        WindowSize {
            rows: self.lines as u16,
            cols: self.columns as u16,
            width: width * self.columns as u16,
            height: height * self.lines as u16,
        }
    }

    /// Sizes `term` for the grid last measured, cells' pixels included (a
    /// font or zoom change that keeps the counts still moves the images
    /// the engine places by cells), and says whether its counts of columns
    /// or lines changed, which is what the PTY is told.
    fn sync(&mut self, columns: usize, lines: usize, term: &mut Crosswords<Listener>) -> bool {
        let resized = self.columns != columns || self.lines != lines;
        if resized {
            self.columns = columns;
            self.lines = lines;
        }
        let (width, height) = self.cell_px();
        let size = (self.columns, self.lines, width, height);
        if self.engine_size != Some(size) {
            self.engine_size = Some(size);
            term.resize(self.size());
        }
        resized
    }

    /// Viewport cell under `position`, clamped to the grid, and the cell half.
    fn cell_at(&self, position: Point<Pixels>) -> (usize, usize, Side) {
        let cw = f32::from(self.cell.width).max(1.);
        let ch = f32::from(self.cell.height).max(1.);
        let x = f32::from(position.x - self.origin.x).max(0.);
        let y = f32::from(position.y - self.origin.y).max(0.);
        let col = ((x / cw) as usize).min(self.columns.saturating_sub(1));
        let row = ((y / ch) as usize).min(self.lines.saturating_sub(1));
        let side = if x - col as f32 * cw > cw / 2. {
            Side::Right
        } else {
            Side::Left
        };
        (row, col, side)
    }
}

/// Whether a read that found the shell in `folder` and the foreground
/// program in `foreground` changes the folders kept: the shell's folder is
/// another one, or the foreground program's is, including when none can be
/// told any more (S8 of PR #1310). A read that found no shell folder is no
/// change: both folders kept are the last known ones, as a foreground folder
/// read `None` may then be only one that could not be told.
fn folders_changed(
    folder: &Option<PathBuf>,
    foreground: &Option<PathBuf>,
    shell_folder: &Option<PathBuf>,
    foreground_folder: &Option<PathBuf>,
) -> bool {
    folder.is_some() && (folder != shell_folder || foreground != foreground_folder)
}

/// The program and arguments a PTY of this computer runs when no backend
/// runs its shell: [`login_shell`], or a test's shell.
type LocalShell = fn() -> (String, Vec<String>);

// Tests: how many times this thread read a shell's folder from the system.
#[cfg(test)]
thread_local! {
    pub(crate) static SHELL_CWD_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

enum Launch {
    Pty(PathBuf, Option<Vec<String>>, LocalShell),
    Relay(RemoteShell),
}

/// At most how often a shell of this computer that keeps writing tells
/// its pane so ([`TerminalEvent::ShellWrote`]).
const SHELL_WROTE_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

struct RemoteShell {
    machine: String,
    id: String,
    title: SharedString,
    connection: Option<Rc<RelayTerminal>>,
    ending_detached: bool,
}

pub struct TerminalView {
    term: Arc<FairMutex<Crosswords<Listener>>>,
    pty: Option<MachineSender<Msg>>,
    host_pty: bool,
    relay: Option<RemoteShell>,
    error: Option<SharedString>,
    focus_handle: FocusHandle,
    cwd: Option<PathBuf>,
    /// The process of this computer's login shell (on Linux and macOS),
    /// whose folder [`Self::shell_cwd`] reads; `None` for a backend's or
    /// another machine's shell, a PTY that didn't start, and on Windows.
    shell: Option<u32>,
    /// Its folder as last read ([`Self::shell_cwd`]).
    shell_folder: Option<PathBuf>,
    /// The PTY's master side (on Linux and macOS), which tells the program
    /// in the terminal's foreground; `None` for a backend's shell, a PTY
    /// that didn't start.
    #[cfg(unix)]
    master: Option<Master>,
    /// The foreground program's folder as last read ([`Self::link_folders`]).
    foreground_folder: Option<PathBuf>,
    _focused: Subscription,
    /// When [`TerminalEvent::ShellWrote`] was last told, and whether a
    /// write waits to be told once [`SHELL_WROTE_EVERY`] is up.
    shell_told: Option<Instant>,
    shell_due: bool,
    osc_title: Option<String>,
    exited: bool,
    geometry: Rc<RefCell<Geometry>>,
    images: Rc<RefCell<ImageStore>>,
    /// The images pasted in this pane, for the card while the pointer rests
    /// on one of their paths.
    pasted: Rc<RefCell<Vec<PastedImage>>>,
    /// The PNGs a paste wrote to the temp folder: they go with the pane.
    temp_images: TempImages,
    /// The pasted image whose path the pointer is on, if any, and the
    /// rectangle it is on: for its card.
    hovered: Rc<RefCell<Option<Hovered>>>,
    /// Where the last frame painted each pasted path, for the pointer.
    path_bounds: Rc<RefCell<PathBounds>>,
    /// The pasted paths the last frame found in the rows: looked for again
    /// only when the rows or the pasted images change.
    spans: Rc<RefCell<PathSpans>>,
    /// The file links the last frame found in the rows, looked for again
    /// only when the rows, the shell's folder or the disk's answers change.
    links: Rc<RefCell<Links>>,
    /// Where the last frame painted each link, for the pointer.
    link_bounds: Rc<RefCell<PathBounds>>,
    /// The link under the pointer, if any: painted in the accent.
    hovered_link: Rc<Cell<Option<usize>>>,
    /// S12: the menu over the link under the pointer, while the pointer is
    /// on the link or on the menu.
    link_menu: Option<LinkMenu>,
    /// The link a plain press went down on, what it opens, and the cell it
    /// went down on: released on the same link, opening the same thing,
    /// without leaving that cell, it opens (S15 of PR #1310).
    pressed_link: Option<(usize, links::Target, Pos, Side)>,
    /// Where the pointer is, while it is over the pane: the hover follows
    /// a path that moves under it.
    pointer: Rc<Cell<Option<Point<Pixels>>>>,
    /// The cell measured for a font size and family; measured again when the
    /// interface size or the terminal font changes.
    cell: Option<(Pixels, SharedString, CellMetrics)>,
    selecting: bool,
    /// The buttons whose press went to the program, each at the cell its
    /// last report named: its release follows, there when its cell can't be
    /// reported.
    reported_buttons: Vec<(MouseButton, usize, usize)>,
    /// The last move reported to the program: its button and cell, so a
    /// pointer resting in a cell is not reported again.
    reported_move: Option<(u8, usize, usize)>,
    scroll_accum: f32,
    /// Dead-key / IME composition in progress.
    marked: Option<String>,
    /// Tells whether the shell is idle at its prompt; `None` when it can't
    /// be told (a backend's shell, a PTY that didn't start), and then a
    /// double Ctrl+C never closes the pane.
    shell_idle: Option<ShellIdle>,
    /// A first Ctrl+C at an idle prompt, waiting for the second.
    double_interrupt: DoubleInterrupt,
    /// Counts the close hints shown, so each one runs its own fade.
    close_hints: u64,
    /// The shell's output repaints at most ~30 times a second.
    stream_pace: ui::StreamPace,
    /// The syntax the shell reads, so a dropped or pasted path is quoted
    /// for it: a POSIX shell's everywhere but this Windows computer's own
    /// shell (cmd or PowerShell). A backend's (`wsl.exe`, `ssh`) and another
    /// machine's are Linux or macOS shells.
    shell_kind: ShellKind,
    /// The shell runs on this computer (the floating one), so a dropped
    /// path is typed as this computer writes it; a pane's shell runs where
    /// the workspace's agents do and reads it as that backend spells it.
    local_shell: bool,
}

impl EventEmitter<TerminalEvent> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Drop for TerminalView {
    fn drop(&mut self) {
        if let Some(pty) = &self.pty {
            let _ = pty.send(Msg::Shutdown);
        }
    }
}

/// The local login shell (`$SHELL`, else the account's): its program and
/// arguments.
#[cfg(unix)]
fn login_shell() -> (String, Vec<String>) {
    let program = std::env::var("SHELL")
        .ok()
        .filter(|s| !s.is_empty() && Path::new(s).exists())
        .or_else(|| pi_rpc::account_shell()?.into_os_string().into_string().ok())
        .or_else(|| {
            Path::new("/bin/zsh")
                .exists()
                .then(|| "/bin/zsh".to_string())
        })
        .unwrap_or_else(|| "/bin/sh".to_string());
    (program, vec!["-l".to_string()])
}

/// The local login shell: its program and arguments.
#[cfg(windows)]
fn login_shell() -> (String, Vec<String>) {
    let program = std::env::var("COMSPEC")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "powershell.exe".to_string());
    (program, Vec::new())
}

/// The syntax the shell a `program` of this computer starts as reads.
fn local_shell_kind(program: &str) -> ShellKind {
    if cfg!(windows) {
        ShellKind::windows_program(program)
    } else {
        ShellKind::Posix
    }
}

/// macOS GUI launches (`launchd`) inherit no locale variables, leaving shells
/// like Zsh in the `C` locale where non-ASCII bytes render as `<ffffffff>`.
/// True when none of `LC_ALL`, `LC_CTYPE`, or `LANG` is set to a non-empty value.
#[cfg(target_os = "macos")]
fn needs_utf8_locale(
    lc_all: Option<&std::ffi::OsStr>,
    lc_ctype: Option<&std::ffi::OsStr>,
    lang: Option<&std::ffi::OsStr>,
) -> bool {
    [lc_all, lc_ctype, lang]
        .into_iter()
        .all(|value| value.is_none_or(std::ffi::OsStr::is_empty))
}

/// Starts the PTY and its I/O thread. Also a way to ask whether the shell is
/// idle, its process (Linux and macOS) and the PTY's master side, for the
/// local login shell only: a backend's shell (`wsl.exe`, `ssh`) runs its
/// jobs, in its folders, where this machine can't see them.
type Spawned = (
    MachineSender<Msg>,
    Option<ShellIdle>,
    Option<u32>,
    Option<Master>,
);

fn spawn_pty(
    cwd: &Path,
    term: Arc<FairMutex<Crosswords<Listener>>>,
    listener: Listener,
    size: WindowSize,
    backend: Option<Vec<String>>,
    local_shell: LocalShell,
) -> anyhow::Result<Spawned> {
    // Where the project's agents run, the backend's login shell in the
    // project folder; there the folder is the backend's, so the PTY starts
    // from the user's home here.
    let (program, args, working_directory, local) = match backend {
        Some(argv) => (
            argv[0].clone(),
            argv[1..].to_vec(),
            dirs::home_dir().unwrap_or_else(std::env::temp_dir),
            false,
        ),
        None => {
            let (program, args) = local_shell();
            // The PTY takes the folder as text: one that isn't UTF-8 (Linux)
            // would reach it mangled, and the shell wouldn't start.
            let working_directory = if cwd.is_dir() && cwd.to_str().is_some() {
                cwd.to_path_buf()
            } else {
                dirs::home_dir().unwrap_or_else(|| cwd.to_path_buf())
            };
            (program, args, working_directory, true)
        }
    };
    let mut env = HashMap::from([
        ("TERM".to_string(), "xterm-256color".to_string()),
        ("COLORTERM".to_string(), "truecolor".to_string()),
        ("TERM_PROGRAM".to_string(), "GentleShell".to_string()),
        // What is typed here is the user's, even if an agent started this app.
        (
            crate::platform::instance::AGENT_ENV.to_string(),
            String::new(),
        ),
    ]);
    #[cfg(target_os = "macos")]
    if local
        && needs_utf8_locale(
            std::env::var_os("LC_ALL").as_deref(),
            std::env::var_os("LC_CTYPE").as_deref(),
            std::env::var_os("LANG").as_deref(),
        )
    {
        env.insert("LC_CTYPE".to_string(), "UTF-8".to_string());
    }
    if local && let Some(bin) = crate::platform::shims::terminal_bin() {
        let inherited = std::env::var_os("PATH");
        let entries = inherited.iter().flat_map(std::env::split_paths);
        if let Ok(path) = std::env::join_paths(entries.chain([bin]))
            && let Ok(path) = path.into_string()
        {
            env.insert("PATH".into(), path);
        }
    }
    // A backend's argv carries paths with spaces: quote each argument, as
    // the PTY's command line is one string on Windows.
    #[cfg(windows)]
    let args = windows_argv(&args);
    let working_directory = Some(working_directory.display().to_string());
    let env = Some(env.into_iter().collect());
    // The Windows PTY takes no pixel size.
    #[cfg(unix)]
    let mut pty = teletypewriter::create_pty_with_spawn(
        Some(&program),
        args,
        &working_directory,
        env,
        size.cols,
        size.rows,
        size.width,
        size.height,
    )?;
    #[cfg(windows)]
    let mut pty = teletypewriter::create_pty(
        Some(&program),
        args,
        &working_directory,
        env,
        size.cols,
        size.rows,
    )?;
    // The process the PTY keeps for a shell of this computer, whose
    // folder is read ([`TerminalView::shell_cwd`]); `None` for a
    // backend's shell, and on Windows.
    #[cfg(unix)]
    let shell = if local {
        u32::try_from(*pty.child.pid).ok()
    } else {
        None
    };
    #[cfg(not(unix))]
    let shell = None;
    // The master side of a shell of this computer's PTY, kept to tell the
    // program in its foreground ([`TerminalView::link_folders`]).
    let master = local.then(|| master_fd(&mut pty)).flatten();
    let shell_idle = if local {
        ShellIdle::new(&mut pty, &program)
    } else {
        None
    };
    let machine = Machine::new(
        term,
        apc::FilteredPty::new(pty),
        listener,
        WindowId::from(0),
        0,
    )
    .map_err(|err| anyhow::anyhow!("{err}"))?;
    let sender = machine.channel();
    machine.spawn();
    Ok((sender, shell_idle, shell, master))
}

/// A PTY's master side as the pane keeps it.
#[cfg(unix)]
type Master = std::os::fd::OwnedFd;
#[cfg(not(unix))]
type Master = ();

/// The PTY's master side, a copy that outlives the PTY's own.
#[cfg(unix)]
fn master_fd(pty: &mut teletypewriter::Pty) -> Option<Master> {
    use std::os::fd::AsFd as _;
    use teletypewriter::ProcessReadWrite as _;

    pty.reader().as_fd().try_clone_to_owned().ok()
}

/// On Windows the foreground program can't be asked.
#[cfg(not(unix))]
fn master_fd(_pty: &mut teletypewriter::Pty) -> Option<Master> {
    None
}

/// The two characters a Windows command line treats specially.
#[cfg(any(windows, test))]
const BACKSLASH: char = '\u{5c}';
#[cfg(any(windows, test))]
const TAB: char = '\u{9}';

/// Each argument quoted the way the C runtime reads a Windows command line
/// (after the Rust standard library's own argument escaping).
#[cfg(any(windows, test))]
fn windows_argv(args: &[String]) -> Vec<String> {
    args.iter()
        .map(|arg| {
            let quote = arg.is_empty() || arg.contains([' ', TAB]);
            let mut quoted = String::with_capacity(arg.len() + 2);
            if quote {
                quoted.push('"');
            }
            let mut backslashes = 0;
            for c in arg.chars() {
                if c == BACKSLASH {
                    backslashes += 1;
                } else {
                    if c == '"' {
                        // n backslashes before a quote make 2n + 1 of them.
                        quoted.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
                    }
                    backslashes = 0;
                }
                quoted.push(c);
            }
            if quote {
                // n trailing backslashes make 2n of them, before the quote.
                quoted.extend(std::iter::repeat_n(BACKSLASH, backslashes));
                quoted.push('"');
            }
            quoted
        })
        .collect()
}

impl TerminalView {
    /// The modes the program inside asked for: the alternate screen says a
    /// full-screen program runs, bracketed paste that it takes pastes itself.
    fn modes(&self) -> Mode {
        self.term.lock().mode()
    }
}

fn mono_font() -> Font {
    font(ui::terminal_mono())
}

/// Registers the terminal's key bindings from the app's defaults (like every
/// other feature's `bind_keys`), so a keymap reload rebinds them instead of
/// the first terminal installing them once.
pub(crate) fn bind_keys(cx: &mut App) {
    keys::bind_keys(cx);
}

/// Starts background maintenance for terminal panes (sweeping leftover
/// pasted-image PNGs from crashed launches without blocking startup).
pub(crate) fn init(cx: &mut App) {
    cx.background_executor()
        .spawn(async { paste::sweep_stale_temp_images() })
        .detach();
}

/// Gives the engine a relayed shell's `bytes`, and says whether the
/// frame may then be presented: not while a synchronized update (mode
/// 2026) holds it. The PTY path's I/O loop parses the output as it comes
/// and only tells of the damage once the hold is over; the update's end is
/// output too, so the bytes can't wait for it.
fn relay_output(
    term: &mut Crosswords<Listener>,
    parser: &mut Processor,
    filter: &mut apc::ApcFilter,
    bytes: &[u8],
) -> bool {
    parser.advance(term, &filter.feed(bytes));
    !term.synchronized_output()
}

impl TerminalView {
    pub fn new(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = crate::features::backend::terminal(&cwd);
        Self::build(Launch::Pty(cwd, backend, login_shell), window, cx)
    }

    /// The floating shell runs on this computer, independently of where
    /// the workspace runs its agents and terminal panes.
    pub fn new_local(cwd: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::build(Launch::Pty(cwd, None, login_shell), window, cx)
    }

    /// A shell of this computer in `cwd` that runs `shell` instead of the
    /// user's login shell.
    #[cfg(all(test, unix))]
    pub(crate) fn with_shell(
        cwd: PathBuf,
        shell: LocalShell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(Launch::Pty(cwd, None, shell), window, cx)
    }

    pub(crate) fn new_remote(
        machine: String,
        title: SharedString,
        connection: RelayTerminal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            Launch::Relay(RemoteShell {
                machine,
                id: connection.id().to_owned(),
                title,
                connection: Some(Rc::new(connection)),
                ending_detached: false,
            }),
            window,
            cx,
        )
    }

    fn build(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = async_channel::unbounded::<RioEvent>();
        let listener = Listener {
            events: tx,
            relay: matches!(launch, Launch::Relay(_)),
        };
        let font_size = font_size(window);
        let metrics = Self::measure_cell(font_size, window);
        let geometry = Geometry {
            origin: Point::default(),
            cell: metrics.size,
            columns: 80,
            lines: 24,
            engine_size: None,
        };
        let launches_on_host = matches!(&launch, Launch::Pty(_, None, _));
        let shell_kind = match &launch {
            // A backend's (`wsl.exe`, `ssh`) and another machine's are Linux or macOS shells.
            Launch::Pty(_, Some(_), _) | Launch::Relay(_) => ShellKind::Posix,
            Launch::Pty(_, None, local_shell) => local_shell_kind(&local_shell().0),
        };
        let term = Arc::new(FairMutex::new(Crosswords::new(
            geometry.size(),
            DEFAULT_CURSOR,
            listener.clone(),
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        )));
        // One cell per code point, as the pane always laid text out; the
        // engine clusters graphemes until told otherwise.
        term.lock().set_grapheme_clustering(false);
        // A shell of this computer (the login shell, no backend) gets paths
        // typed into it; a backend's or another machine's doesn't.
        let local_shell = matches!(&launch, Launch::Pty(_, None, _));
        let (cwd, relay, pty, master, shell_idle, error, shell) = match launch {
            Launch::Pty(cwd, backend, local_shell_fn) => match spawn_pty(
                &cwd,
                term.clone(),
                listener,
                geometry.window_size(),
                backend,
                local_shell_fn,
            ) {
                Ok((sender, shell_idle, shell, master)) => (
                    Some(cwd),
                    None,
                    Some(sender),
                    master,
                    shell_idle,
                    None,
                    shell,
                ),
                Err(err) => (
                    Some(cwd),
                    None,
                    None,
                    None,
                    None,
                    Some(SharedString::from(format!(
                        "{} {err}",
                        language::text(cx, "terminal.error.start.prefix")
                    ))),
                    None,
                ),
            },
            Launch::Relay(relay) => {
                Self::read_relay(relay.connection.as_ref().unwrap().incoming(), cx);
                (None, Some(relay), None, None, None, None, None)
            }
        };
        // Windows keeps no master side ([`TerminalView::master`]).
        #[cfg(not(unix))]
        let _ = master;

        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                let mut batch = vec![event];
                while let Ok(event) = rx.try_recv() {
                    batch.push(event);
                }
                let alive = this.update(cx, |this, cx| {
                    // Output alone repaints at the stream's pace; anything
                    // else (an exit, a title) at once.
                    let output = batch
                        .iter()
                        .all(|e| matches!(e, RioEvent::TerminalDamaged(_)));
                    for event in batch {
                        this.on_term_event(event, cx);
                    }
                    if output {
                        ui::repaint_stream(this, |this| &mut this.stream_pace, cx);
                    } else {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let focus_handle = cx.focus_handle();
        Self {
            term,
            host_pty: launches_on_host && pty.is_some(),
            pty,
            relay,
            error,
            _focused: cx.on_focus(&focus_handle, window, |this, _, cx| this.on_focused(cx)),
            focus_handle,
            cwd,
            shell,
            shell_folder: None,
            #[cfg(unix)]
            master,
            foreground_folder: None,
            shell_told: None,
            shell_due: false,
            osc_title: None,
            exited: false,
            geometry: Rc::new(RefCell::new(geometry)),
            images: Rc::new(RefCell::new(ImageStore::default())),
            pasted: Rc::new(RefCell::new(Vec::new())),
            temp_images: TempImages::default(),
            hovered: Rc::new(RefCell::new(None)),
            path_bounds: Rc::new(RefCell::new(Vec::new())),
            spans: Rc::new(RefCell::new(PathSpans::default())),
            links: Rc::new(RefCell::new(Links::default())),
            link_bounds: Rc::new(RefCell::new(Vec::new())),
            hovered_link: Rc::new(Cell::new(None)),
            link_menu: None,
            pressed_link: None,
            pointer: Rc::new(Cell::new(None)),
            cell: Some((font_size, ui::terminal_mono(), metrics)),
            selecting: false,
            reported_buttons: Vec::new(),
            reported_move: None,
            scroll_accum: 0.,
            marked: None,
            shell_idle,
            double_interrupt: DoubleInterrupt::default(),
            close_hints: 0,
            stream_pace: Default::default(),
            shell_kind,
            local_shell,
        }
    }

    fn read_relay(incoming: async_channel::Receiver<serde_json::Value>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            // Escape sequences (including UTF-8) can span output records.
            let mut parser = Processor::default();
            let mut filter = apc::ApcFilter::new();
            loop {
                // A synchronized update (mode 2026) holds the frame until
                // the terminal's deadline: wait for it, or for the next
                // record, whichever comes first.
                let deadline = this
                    .update(cx, |this, _| this.term.lock().sync_update_deadline())
                    .ok()
                    .flatten();
                let received = if let Some(deadline) = deadline {
                    let timer = cx
                        .background_executor()
                        .timer(deadline.saturating_duration_since(Instant::now()));
                    smol::future::or(async { Some(incoming.recv().await) }, async {
                        timer.await;
                        None
                    })
                    .await
                } else {
                    Some(incoming.recv().await)
                };
                let alive = this.update(cx, |this, cx| {
                    let Some(relay) = &mut this.relay else {
                        return false;
                    };
                    let Some(connection) = &relay.connection else {
                        return false;
                    };
                    let was_closing = connection.closing();
                    let record = match received {
                        None => {
                            this.term.lock().end_sync_update();
                            cx.notify();
                            return true;
                        }
                        Some(Ok(message)) => connection.record(&message),
                        Some(Err(_)) => {
                            // EOF only detaches. Keep the screen readable.
                            this.term.lock().end_sync_update();
                            relay.connection = None;
                            if was_closing {
                                remote::refresh_terminals(&relay.machine, cx);
                            }
                            cx.notify();
                            return false;
                        }
                    };
                    match record {
                        Ok(Some(TerminalRecord::Output(bytes))) => {
                            let presents = relay_output(
                                &mut this.term.lock(),
                                &mut parser,
                                &mut filter,
                                &bytes,
                            );
                            remote::shell_wrote(&relay.machine, cx);
                            if presents {
                                ui::repaint_stream(this, |this| &mut this.stream_pace, cx);
                            }
                            return true;
                        }
                        Ok(Some(TerminalRecord::Ended)) => {
                            relay.connection = None;
                            remote::terminal_ended(&relay.machine, &relay.id, cx);
                            this.shell_exited(cx);
                            cx.notify();
                            return false;
                        }
                        Ok(Some(TerminalRecord::Refused(why))) => {
                            if was_closing && !connection.closing() {
                                remote::refresh_terminals(&relay.machine, cx);
                            }
                            this.error = Some(why.into());
                        }
                        Err(error) => {
                            relay.connection = None;
                            if was_closing {
                                remote::refresh_terminals(&relay.machine, cx);
                            }
                            this.error = Some(error.to_string().into());
                            cx.notify();
                            return false;
                        }
                        Ok(None) => return true,
                    }
                    cx.notify();
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn is_remote(&self) -> bool {
        self.relay.is_some()
    }

    pub(crate) fn relay_machine(&self) -> Option<&str> {
        self.relay.as_ref().map(|relay| relay.machine.as_str())
    }

    /// What the pane says went wrong: its shell didn't start, or was cut off.
    pub(crate) fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    /// The machine (its key) and the relay's id of the shell this pane
    /// shows from another machine; `None` for a shell of this computer.
    pub(crate) fn relay_terminal(&self) -> Option<(&str, &str)> {
        self.relay
            .as_ref()
            .map(|relay| (relay.machine.as_str(), relay.id.as_str()))
    }

    /// Shell identity survives EOF so its pane and inventory still list once.
    pub(crate) fn follows_terminal(&self, machine: &str, id: &str) -> bool {
        !self.exited
            && self
                .relay
                .as_ref()
                .is_some_and(|relay| relay.machine == machine && relay.id == id)
    }

    pub(crate) fn can_reattach(&self) -> bool {
        !self.exited
            && self
                .relay
                .as_ref()
                .is_some_and(|relay| relay.connection.is_none() && !relay.ending_detached)
    }

    pub(crate) fn end_relay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(relay) = &mut self.relay else {
            return;
        };
        if self.exited || relay.ending_detached {
            return;
        }
        if let Some(connection) = &relay.connection {
            if connection.closing() {
                return;
            }
            self.error = connection.end().err().map(|error| {
                remote::refresh_terminals(&relay.machine, cx);
                error.to_string().into()
            });
        } else {
            // A shell that can't be ended (relay restarted, machine gone) never keeps its pane.
            let title = relay.title.clone();
            let abandon = move |this: &mut Self,
                                error: anyhow::Error,
                                window: &mut Window,
                                cx: &mut Context<Self>| {
                window.push_notification(Notification::warning(format!("{title}: {error}")), cx);
                this.shell_exited(cx);
            };
            match remote::close_detached_terminal(&relay.machine, &relay.id, cx) {
                Ok(close) => {
                    relay.ending_detached = true;
                    self.error = None;
                    cx.spawn_in(window, async move |this, cx| {
                        let result = close.await;
                        let _ = this.update_in(cx, |this, window, cx| {
                            if let Some(relay) = &mut this.relay {
                                relay.ending_detached = false;
                            }
                            match result {
                                Ok(()) => this.shell_exited(cx),
                                Err(error) => abandon(this, error, window, cx),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
                Err(error) => abandon(self, error, window, cx),
            }
        }
        cx.notify();
    }

    pub(crate) fn has_pty(&self) -> bool {
        self.pty.is_some()
    }

    /// Whether this pane opened a host shell, even if its cwd is no longer
    /// known. Local PTYs can also carry VM shells; the spawn choice is the
    /// authority, not the current backend setting or the presence of a PTY.
    pub(crate) fn is_host_pty(&self) -> bool {
        self.host_pty
    }

    /// The folder this computer's login shell worked in when last read
    /// (after it wrote, or when the pane gained focus: never on a draw);
    /// `None` when that can't be told ([`Self::shell`]), before the first
    /// read, or once it has exited.
    pub(crate) fn shell_cwd(&self) -> Option<PathBuf> {
        self.shell_folder.clone().filter(|_| !self.exited)
    }

    /// Read the shell's folder from its process ([`Self::shell_cwd`]);
    /// whether it changed.
    fn read_shell_cwd(&mut self) -> bool {
        let Some(pid) = self.shell.filter(|_| !self.exited) else {
            return false;
        };
        #[cfg(test)]
        SHELL_CWD_READS.with(|reads| reads.set(reads.get() + 1));
        let folder = pi_rpc::process_cwd(pid);
        let foreground = self.foreground_folder_of(pid, folder.clone());
        let changed = folders_changed(
            &folder,
            &foreground,
            &self.shell_folder,
            &self.foreground_folder,
        );
        if changed {
            self.shell_folder = folder;
            self.foreground_folder = foreground;
        }
        changed
    }

    /// The folder of the program in the terminal's foreground (on Linux and
    /// macOS, through the PTY's master side); the shell's folder when there
    /// is none to ask, and on Windows.
    #[cfg(unix)]
    fn foreground_folder_of(&self, shell: u32, shell_folder: Option<PathBuf>) -> Option<PathBuf> {
        use std::os::fd::AsRawFd as _;

        self.master.as_ref().map_or(shell_folder, |master| {
            pi_rpc::foreground_cwd(master.as_raw_fd(), shell)
        })
    }

    #[cfg(not(unix))]
    fn foreground_folder_of(&self, _shell: u32, shell_folder: Option<PathBuf>) -> Option<PathBuf> {
        shell_folder
    }

    /// The folders a relative link is read in, in order (S14): the
    /// foreground program's; then, while one is known, the pane's starting
    /// one and the shell's (S10 of PR #1310); else the shell owns the
    /// terminal, and its folder comes first, before the pane's starting one.
    /// Each once.
    fn link_folders(&self) -> Vec<PathBuf> {
        let starting = self.cwd.clone();
        let shell = self.shell_cwd();
        let foreground = self.foreground_folder.clone().filter(|_| !self.exited);
        let (second, third) = if foreground.is_some() {
            (starting, shell)
        } else {
            (shell, starting)
        };
        [foreground, second, third]
            .into_iter()
            .flatten()
            .fold(Vec::new(), |mut folders, folder| {
                if !folders.contains(&folder) {
                    folders.push(folder);
                }
                folders
            })
    }

    /// The pane gained focus: this computer's shell's folder is read
    /// again (the docked panels redraw when it moved); another machine's
    /// shell has that machine asked again at its quickest
    /// ([`remote::shell_focused`]).
    fn on_focused(&mut self, cx: &mut Context<Self>) {
        if let Some(relay) = &self.relay {
            remote::shell_focused(&relay.machine, cx);
        } else if self.read_shell_cwd() {
            cx.notify();
        }
    }

    /// This computer's shell wrote: tell [`TerminalEvent::ShellWrote`] now,
    /// or, within [`SHELL_WROTE_EVERY`] of the last time, once it is up (on
    /// the app's clock), so its last `cd` is told; nothing while it writes
    /// nothing.
    fn tell_shell_wrote(&mut self, cx: &mut Context<Self>) {
        if self.shell.is_none() || self.shell_due {
            return;
        }
        let now = cx.background_executor().now();
        let wait = self.shell_told.map_or(std::time::Duration::ZERO, |told| {
            SHELL_WROTE_EVERY.saturating_sub(now.saturating_duration_since(told))
        });
        if wait.is_zero() {
            self.shell_told = Some(now);
            // S9 (PR #1310): the folders the frame resolves links in may
            // have moved: the pane repaints, whatever its host does with
            // the event.
            if self.read_shell_cwd() {
                cx.notify();
            }
            cx.emit(TerminalEvent::ShellWrote);
            return;
        }
        self.shell_due = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                this.shell_due = false;
                this.tell_shell_wrote(cx);
            });
        })
        .detach();
    }

    /// Whether a command runs at the shell's prompt, which closing the
    /// terminal (or quitting) stops. A shell this machine can't follow (a
    /// backend's) counts as idle: nothing tells.
    pub fn running_command(&self) -> bool {
        !self.exited && self.shell_idle.as_ref().is_some_and(|shell| !shell.idle())
    }

    /// OSC title if the shell set one, otherwise `user@cwd-leaf`.
    pub fn title(&self) -> SharedString {
        if let Some(title) = self.osc_title.as_ref().filter(|t| !t.trim().is_empty()) {
            return title.clone().into();
        }
        if let Some(relay) = &self.relay {
            return relay.title.clone();
        }
        let cwd = self.cwd.as_deref().unwrap_or_else(|| Path::new(""));
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let leaf = cwd
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| cwd.display().to_string());
        if user.is_empty() {
            leaf.into()
        } else {
            format!("{user}@{leaf}").into()
        }
    }

    fn measure_cell(font_size: Pixels, window: &mut Window) -> CellMetrics {
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&mono_font());
        let advance = |c: char| text_system.advance(font_id, font_size, c).ok();
        let width = advance('m').map(|s| s.width).unwrap_or(font_size * 0.6);
        let probes: Vec<Pixels> = MONOSPACE_PROBES
            .iter()
            .filter_map(|&c| advance(c).map(|s| s.width))
            .collect();
        CellMetrics {
            size: size(width, px((f32::from(font_size) * LINE_HEIGHT).round())),
            monospace: same_advance(width, &probes),
        }
    }

    fn cell_size(&mut self, window: &mut Window) -> CellMetrics {
        let font_size = font_size(window);
        let family = ui::terminal_mono();
        match &self.cell {
            Some((measured, measured_family, cell))
                if *measured == font_size && *measured_family == family =>
            {
                *cell
            }
            _ => {
                let cell = Self::measure_cell(font_size, window);
                self.cell = Some((font_size, family, cell));
                cell
            }
        }
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if bytes.is_empty() {
            return;
        }
        if let Some(pty) = &self.pty {
            let _ = pty.send(Msg::Input(bytes));
        } else if let Some(connection) = self
            .relay
            .as_ref()
            .and_then(|relay| relay.connection.as_ref())
        {
            let _ = connection.input(&bytes);
        }
    }

    /// Type `text` at the shell's prompt without pressing Enter, once the
    /// login shell has drawn it (the cursor left the origin, then settled), so
    /// the line editor receives it as typed input rather than early typeahead.
    /// Gives up waiting after a few seconds and types anyway.
    pub fn type_when_ready(&self, text: String, cx: &mut Context<Self>) {
        let term = self.term.clone();
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let mut last = None;
            let mut steady = 0;
            while started.elapsed() < std::time::Duration::from_secs(6) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let point = term.lock().cursor().pos;
                let moved = point.row.0 > 0 || point.col.0 > 0;
                steady = if moved && last == Some(point) {
                    steady + 1
                } else {
                    0
                };
                last = Some(point);
                if steady >= 3 {
                    break;
                }
            }
            let _ = this.update(cx, |this, cx| this.input(text.into_bytes(), cx));
        })
        .detach();
    }

    /// User input: jump back to the live screen, drop the selection, send.
    fn input(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        {
            let mut term = self.term.lock();
            term.scroll_display(Scroll::Bottom);
            term.selection = None;
        }
        self.write(bytes);
        cx.notify();
    }

    fn on_term_event(&mut self, event: RioEvent, cx: &mut Context<Self>) {
        match event {
            // A full reset (RIS) comes through as an empty title.
            RioEvent::Title(_, title) => {
                self.osc_title = (!title.is_empty()).then_some(title);
                cx.emit(TerminalEvent::TitleChanged);
            }
            RioEvent::ResetTitle => {
                self.osc_title = None;
                cx.emit(TerminalEvent::TitleChanged);
            }
            RioEvent::ClipboardStore(_, text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text))
            }
            RioEvent::ClipboardLoad(_, _, format) => {
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text())
                    .unwrap_or_default();
                self.write(format(&text).into_bytes());
            }
            RioEvent::ColorRequest(_, index, format) => {
                let rgb = colors::for_index(index, self.term.lock().colors());
                self.write(format(rgb).into_bytes());
            }
            RioEvent::PtyWrite(_, text) => self.write(text.into_bytes()),
            RioEvent::TextAreaSizeRequest(_, format) => {
                let size = self.geometry.borrow().window_size();
                self.write(format(size).into_bytes());
            }
            RioEvent::UpdateGraphics { queues, .. } => {
                // Off the UI thread: a big image takes a moment to convert.
                let raw = self.images.borrow_mut().update(queues);
                if raw.is_empty() {
                    return;
                }
                cx.spawn(async move |this, cx| {
                    let converted = cx
                        .background_executor()
                        .spawn(async move { convert(raw) })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        this.images.borrow_mut().converted(converted);
                        cx.notify();
                    });
                })
                .detach();
            }
            RioEvent::ChildExited(..) | RioEvent::CloseTerminal(_) => self.shell_exited(cx),
            // New content (`TerminalDamaged`, which redraws the pane) tells
            // this computer's shell wrote; the window-level events a pane
            // doesn't use.
            RioEvent::TerminalDamaged(_) => self.tell_shell_wrote(cx),
            _ => {}
        }
    }

    /// The shell ended (its process exited; the other machine closed it
    /// or lost it): told once.
    fn shell_exited(&mut self, cx: &mut Context<Self>) {
        if !self.exited {
            self.exited = true;
            cx.emit(TerminalEvent::Exited);
        }
    }

    /// Copy (⌘C; Ctrl+Shift+C or Ctrl+Insert off macOS): the terminal's
    /// selection to the clipboard.
    fn copy(&mut self, _: &keys::Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.drop_first_interrupt(cx);
        if let Some(text) = self
            .term
            .lock()
            .selection_to_string()
            .filter(|t| !t.is_empty())
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// Paste (⌘V; Ctrl+Shift+V or Shift+Insert off macOS, and Windows'
    /// Ctrl+V at the shell prompt through [`Self::paste_or_ctrl_v`]): the
    /// clipboard's text to the shell, bracketed when the program asked for it;
    /// an image and no text is handed over as Ctrl+V on macOS while a
    /// full-screen program that didn’t ask for pastes runs (the alternate
    /// screen, without bracketed paste), or else saved for the shell and typed
    /// as its path so resting the pointer on the path shows the picture.
    fn paste(&mut self, _: &keys::Paste, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_first_interrupt(cx);
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        match clipboard_paste(&item) {
            ClipboardPaste::Text(text) => self.paste_text(&text, cx),
            ClipboardPaste::Images(images) => self.paste_images(images, window, cx),
            ClipboardPaste::Nothing => {}
        }
    }

    /// Windows' plain Ctrl+V: a paste at the shell prompt, but the program's
    /// own ^V (Vim's block selection, tmux, less) while it holds the
    /// alternate screen. Decided from the live mode when the key is pressed,
    /// not from the key context of the last frame: the program can switch
    /// screens after that frame was drawn.
    fn paste_or_ctrl_v(
        &mut self,
        _: &keys::PasteOrCtrlV,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.modes().contains(Mode::ALT_SCREEN) {
            self.drop_first_interrupt(cx);
            self.shell_key(keys::CTRL_V, cx);
        } else {
            self.paste(&keys::Paste, window, cx);
        }
    }

    /// `host`, a path on this computer, as this pane's shell reads it.
    fn shell_side_path(&self, host: &Path) -> String {
        match (self.local_shell, self.cwd.as_deref()) {
            // This computer's shell reads the path as it is.
            (true, _) => host.to_string_lossy().into_owned(),
            // A backend's shell, as the backend reads it.
            (false, Some(cwd)) => crate::features::backend::there(cwd, host),
            // Another machine's shell has no folder here, so no backend
            // applies: the path as it is.
            (false, None) => host.to_string_lossy().into_owned(),
        }
    }

    /// Files or folders dropped on the pane from Finder: their paths typed at
    /// the prompt, escaped for the shell, the way a paste would type them. The
    /// pane takes the focus, so typing goes on. Skipped with a short notice on
    /// remote panes whose shell runs on another machine.
    fn drop_paths(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.is_remote() {
            if !self.exited && !paths.is_empty() {
                window.push_notification(
                    Notification::info(language::text(cx, "terminal.relay.drop_paths_skipped")),
                    cx,
                );
            }
            return;
        }
        let translated: Vec<PathBuf> = paths
            .iter()
            .map(|path| PathBuf::from(self.shell_side_path(path)))
            .collect();
        let Some(text) = gentle_core::terminal_drop::dropped_paths(&translated, self.shell_kind)
        else {
            return;
        };
        self.drop_first_interrupt(cx);
        window.focus(&self.focus_handle, cx);
        self.paste_text(&text, cx);
    }

    /// `text` to the shell as a paste: bracketed when the program asked for
    /// it, otherwise with its line ends as the Return key.
    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let bracketed = self.term.lock().mode().contains(Mode::BRACKETED_PASTE);
        let bytes = if bracketed {
            // Strip ESC so pasted text cannot end the bracket early.
            let body = text.replace('\x1b', "");
            format!("\x1b[200~{body}\x1b[201~").into_bytes()
        } else {
            text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
        };
        self.input(bytes, cx);
    }

    /// Saves each image where the shell can open it and types the paths, as
    /// a text paste; the pane then shows each path as a token. On macOS, a
    /// full-screen program that didn't ask for pastes gets the image as its
    /// own Ctrl+V instead. Refused with a short notice on remote panes, whose
    /// shell runs on another machine, before anything reaches it.
    fn paste_images(&mut self, images: Vec<Vec<u8>>, window: &mut Window, cx: &mut Context<Self>) {
        if self.exited {
            return;
        }
        if self.is_remote() {
            window.push_notification(
                Notification::info(language::text(cx, "terminal.relay.paste_image_skipped")),
                cx,
            );
            return;
        }
        let mode = self.modes();
        if paste_sends_ctrl_v(
            mode.contains(Mode::ALT_SCREEN),
            mode.contains(Mode::BRACKETED_PASTE),
        ) {
            self.shell_key(keys::CTRL_V, cx);
            return;
        }
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            // Off the UI thread: decoding and encoding a screenshot takes a moment.
            let saved = cx
                .background_executor()
                .spawn(async move { save_images(images, &std::env::temp_dir()) })
                .await;
            // A pane gone meanwhile drops `saved` with the PNGs it holds.
            let _ = window.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| this.images_saved(saved, window, cx))
            });
        })
        .detach();
    }

    /// Types the saved images' paths as a text paste, each as one word, and
    /// keeps each picture for the card while the pointer rests on its path;
    /// only the newest are kept. The PNGs are the pane's from here on: they
    /// go with it. An image that couldn't be saved tells the user with a
    /// short notice.
    fn images_saved(&mut self, saved: SavedImages, window: &mut Window, cx: &mut Context<Self>) {
        let SavedImages { saved, failed } = saved;
        if failed > 0 {
            window.push_notification(
                Notification::info(language::text(cx, "terminal.image_paste.save_failed")),
                cx,
            );
        }
        let new_count = saved.len();
        let mut typed_paths = Vec::with_capacity(saved.len());
        let mut pasted = self.pasted.borrow_mut();
        for image in saved {
            // The host path stays native here, so Drop removes the local temp PNG.
            let typed = self.shell_side_path(image.path.as_ref());
            // The hitbox matches the text the pane is about to type.
            let shown = pasted_paths_text(std::slice::from_ref(&typed), self.shell_kind);
            self.temp_images.keep(image.path);
            typed_paths.push(typed);
            pasted.push(PastedImage {
                path: shown,
                image: image.image,
            });
        }
        // The pictures that go keep their PNG, which the shell may still open;
        // their textures are freed at the next repaint, as the engine's
        // dropped images are. They share the pane's image budget with the
        // engine's images: past the count, and over it, the oldest go.
        let bytes = |image: &PastedImage| image.image.width * image.image.height * 4;
        let mut images = self.images.borrow_mut();
        // An engine image's arrival since may have let pictures go.
        let evicted = std::mem::take(&mut images.pasted_evicted);
        images
            .dropped
            .extend(pasted.drain(..evicted).map(|image| image.image.image));
        // Counted once they are gone, so they are not counted twice.
        let over = pasted.len().saturating_sub(MAX_PASTED_IMAGES);
        images.pasted_removed(over, pasted[..over].iter().map(bytes).sum());
        // Only the pictures just saved are new to the count.
        let new_sizes: Vec<usize> = pasted[pasted.len() - new_count..]
            .iter()
            .map(bytes)
            .collect();
        let over = over + images.pasted_kept(&new_sizes);
        images
            .dropped
            .extend(pasted.drain(..over).map(|image| image.image.image));
        drop(images);
        drop(pasted);
        if !typed_paths.is_empty() {
            self.paste_text(&pasted_paths_text(&typed_paths, self.shell_kind), cx);
        }
    }

    /// Any key but Ctrl+C drops a first Ctrl+C waiting for its second.
    fn drop_first_interrupt(&mut self, cx: &mut Context<Self>) {
        if self.double_interrupt.reset() {
            cx.notify();
        }
    }

    /// Plain Tab is the shell's completion. The window's Root binds Tab to
    /// focus traversal, but the terminal's own binding outranks it (a deeper
    /// key context), so the key arrives here with the focus still in the pane.
    fn complete(&mut self, _: &keys::Complete, _: &mut Window, cx: &mut Context<Self>) {
        self.shell_key(keys::TAB, cx);
    }

    /// Shift+Tab is the shell's back-tab, the same way: menus and completion
    /// paging inside the shell, not reverse focus traversal.
    fn back_tab(&mut self, _: &keys::BackTab, _: &mut Window, cx: &mut Context<Self>) {
        self.shell_key(keys::BACK_TAB, cx);
    }

    /// A keystroke handed over as an action (the leader pressed twice),
    /// encoded like a key pressed here.
    fn send_keystroke(
        &mut self,
        action: &keys::SendKeystroke,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let app_cursor = self.term.lock().mode().contains(Mode::APP_CURSOR);
        let bytes = keys::key_to_bytes_with(&action.0, app_cursor, self.keys_disambiguated());
        if let Some(bytes) = bytes {
            self.shell_key(&bytes, cx);
        }
    }

    /// PR #1310, round 5: whether the program asked for its keys told apart
    /// (`modifyOtherKeys`, or the kitty keyboard protocol's disambiguate
    /// flag): then a Ctrl+Shift key is not its Ctrl key's control byte.
    fn keys_disambiguated(&self) -> bool {
        let term = self.term.lock();
        term.modify_other_keys().is_some()
            || term
                .keyboard_mode()
                .contains(rio_vt::ansi::KeyboardModes::DISAMBIGUATE_ESC_CODES)
    }

    /// A key the shell owns, sent once. A composition in progress keeps it,
    /// as it keeps every other key in `on_key_down`.
    fn shell_key(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if self.marked.is_some() {
            cx.propagate();
            return;
        }
        self.input(bytes.to_vec(), cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let interrupt = self.marked.is_none() && keys::is_interrupt(ks);
        if !interrupt {
            self.drop_first_interrupt(cx);
        }
        // Composition in progress or plain text: the input handler delivers it.
        if self.marked.is_some()
            || keys::is_text_input(ks)
            || (cfg!(windows) && keys::altgr_composes(ks, event.prefer_character_input))
        {
            return;
        }
        let app_cursor = self.term.lock().mode().contains(Mode::APP_CURSOR);
        let modified = self.keys_disambiguated();
        if let Some(bytes) = keys::key_to_bytes_with(ks, app_cursor, modified) {
            // The interrupt always reaches the shell, the closing press too.
            let outcome = if interrupt {
                self.press_interrupt(event.is_held, cx)
            } else {
                Outcome::Interrupt
            };
            self.input(bytes, cx);
            cx.stop_propagation();
            if outcome == Outcome::Close {
                cx.emit(TerminalEvent::CloseRequested);
            }
        }
    }

    /// A Ctrl+C: at an idle prompt the first one shows the close hint for
    /// [`double_interrupt::WINDOW`] and a second within it closes the pane.
    /// The shell is asked before the interrupt goes out, so a press that
    /// stops a running command never arms the close.
    fn press_interrupt(&mut self, held: bool, cx: &mut Context<Self>) -> Outcome {
        let idle = !held && !self.exited && self.shell_idle.as_ref().is_some_and(ShellIdle::idle);
        let now = Instant::now();
        let outcome = self.double_interrupt.press(now, idle, held);
        if outcome == Outcome::Hint {
            self.close_hints += 1;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(double_interrupt::WINDOW)
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.double_interrupt.armed() == Some(now) {
                        this.double_interrupt.reset();
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
        outcome
    }

    fn grid_point(&self, position: Point<Pixels>) -> (Pos, Side) {
        let (row, col, side) = self.geometry.borrow().cell_at(position);
        let offset = self.term.lock().display_offset() as i32;
        (Pos::new(Line(row as i32 - offset), Column(col)), side)
    }

    /// A press: the program's when it asked for the mouse (Shift keeps the
    /// left button's selection local, and sends nothing), else a selection.
    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let reports = self.modes().intersects(Mode::MOUSE_MODE);
        let selecting = event.button == MouseButton::Left && (!reports || event.modifiers.shift);
        if selecting {
            let (point, side) = self.grid_point(event.position);
            // A plain press on a link may open it: released on the same
            // link, without leaving the cell it went down on.
            self.pressed_link = (event.click_count == 1 && !event.modifiers.shift)
                .then(|| hovered_path(&self.link_bounds.borrow(), event.position))
                .flatten()
                .and_then(|(link, _)| {
                    self.links
                        .borrow()
                        .span(link)
                        .map(|span| (link, span.target(), point, side))
                });
            let mut term = self.term.lock();
            match term.selection.as_mut() {
                Some(selection) if event.modifiers.shift => selection.update(point, side),
                _ => {
                    let ty = match event.click_count {
                        2 => SelectionType::Semantic,
                        n if n >= 3 => SelectionType::Lines,
                        _ => SelectionType::Simple,
                    };
                    term.selection = Some(Selection::new(ty, point, side));
                }
            }
        } else if reports && !event.modifiers.shift {
            let (row, col, _) = self.geometry.borrow().cell_at(event.position);
            // One button's release is not another's: a new gesture reports
            // its first move.
            if self.mouse_report(event.button, &event.modifiers, col, row, true) {
                self.reported_buttons
                    .retain(|(button, ..)| *button != event.button);
                self.reported_buttons.push((event.button, col, row));
            }
            self.reported_move = None;
        } else {
            if !reports {
                // Nothing is the program's: no release is owed.
                self.reported_buttons.clear();
            }
            self.reported_move = None;
        }
        // Only the left button starts or ends a selection: another
        // button's press leaves one in progress going.
        if event.button == MouseButton::Left {
            self.selecting = selecting;
        }
        cx.notify();
    }

    /// A move: the selection's while one is in progress, else the
    /// program's when it asked for moves, with a button held or without.
    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer.set(Some(event.position));
        if !self.selecting {
            // A pasted path under the pointer shows its picture.
            let hovered = hovered_path(&self.path_bounds.borrow(), event.position);
            if hovered != *self.hovered.borrow() {
                *self.hovered.borrow_mut() = hovered;
                cx.notify();
            }
            // A link under the pointer takes the accent, and shows its menu.
            let hovered_link = hovered_path(&self.link_bounds.borrow(), event.position);
            let link = hovered_link.map(|(link, _)| link);
            if link != self.hovered_link.get() {
                self.hovered_link.set(link);
                cx.notify();
            }
            self.show_hovered_link_menu(hovered_link, window, cx);
            let mode = self.modes();
            // Only a button the program saw pressed drags: in all-motion
            // mode (1003) the engine sets no drag flag.
            let held = event.pressed_button.filter(|button| {
                mode.intersects(Mode::MOUSE_DRAG | Mode::MOUSE_MOTION)
                    && self.reported_buttons.iter().any(|(at, ..)| at == button)
            });
            let button = match held {
                Some(button) => match mouse::code(button) {
                    Some(code) => code | mouse::MOTION,
                    None => return,
                },
                None if mode.contains(Mode::MOUSE_MOTION) => mouse::NO_BUTTON | mouse::MOTION,
                _ => return,
            };
            let (row, col, _) = self.geometry.borrow().cell_at(event.position);
            // A move is reported once per cell, not once per event.
            if self.reported_move == Some((button, col, row)) {
                return;
            }
            if let Some(report) = mouse::encode(
                mode,
                button,
                mouse::modifiers(&event.modifiers),
                col,
                row,
                true,
            ) {
                self.reported_move = Some((button, col, row));
                // The cell the program last heard for the button.
                if let Some((.., at_column, at_row)) = held.and_then(|held| {
                    self.reported_buttons
                        .iter_mut()
                        .find(|(reported, ..)| *reported == held)
                }) {
                    *at_column = col;
                    *at_row = row;
                }
                self.write(report);
            }
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (point, side) = self.grid_point(event.position);
        // A drag off the cell the press went down on is not a click on a link.
        if self
            .pressed_link
            .as_ref()
            .is_some_and(|(_, _, at, on)| (*at, *on) != (point, side))
        {
            self.pressed_link = None;
        }
        if let Some(selection) = self.term.lock().selection.as_mut() {
            selection.update(point, side);
        }
        cx.notify();
    }

    /// A release: the program's when the press was, else the selection's end.
    fn on_mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .reported_buttons
            .iter()
            .position(|(button, ..)| *button == event.button)
        {
            let (_, column, row) = self.reported_buttons.remove(index);
            // Reporting went off since the press: nothing asks for a release.
            if !self.modes().intersects(Mode::MOUSE_MODE) {
                self.reported_move = None;
                return;
            }
            let (at_row, at_col, _) = self.geometry.borrow().cell_at(event.position);
            // Past what the encoding holds, the release goes where the
            // program last heard of the button.
            if !self.mouse_report(event.button, &event.modifiers, at_col, at_row, false) {
                self.mouse_report(event.button, &event.modifiers, column, row, false);
            }
            self.reported_move = None;
            return;
        }
        // Only the left button ends a selection or a click on a link.
        if event.button != MouseButton::Left {
            return;
        }
        self.selecting = false;
        let link = self.pressed_link.take().filter(|(link, target, ..)| {
            // The link in the pressed cell is the pressed one only while it
            // opens what the pressed one opened.
            hovered_path(&self.link_bounds.borrow(), event.position).is_some_and(|(over, _)| {
                over == *link
                    && self
                        .links
                        .borrow()
                        .span(over)
                        .is_some_and(|span| span.target() == *target)
            })
        });
        let mut term = self.term.lock();
        if term.selection.as_ref().is_some_and(|s| s.is_empty()) {
            term.selection = None;
        }
        drop(term);
        if let Some((link, ..)) = link {
            self.open_link(link, cx);
        }
        cx.notify();
    }

    /// S6: a clicked link opens where its kind says: a web page in the
    /// system's browser, a folder in the file manager, any other file in
    /// the app's viewer at its line, as an agent's file opens.
    fn open_link(&self, link: usize, cx: &mut Context<Self>) {
        let Some(span) = self.links.borrow().span(link) else {
            return;
        };
        let line = span.line;
        match span.target() {
            links::Target::System(path) if links::system_opens(&path) => cx.open_with_system(&path),
            // S16 (PR #1310): a page the system's opener may not have is
            // shown in the viewer, as the session's links show it.
            // S7 (PR #1310, round 2): a link outlives a change of its file;
            // one that is no regular file opens nothing.
            links::Target::System(path) if links::regular_or_dir(&path) => {
                cx.emit(TerminalEvent::OpenPath { path, line })
            }
            links::Target::System(_) => {}
            // PR #1310, round 5 (S5): a web link in the browser, an `http` or
            // `https` address only; another scheme opens nothing.
            links::Target::Web(url) if links::opens_in_browser(&url) => cx.open_url(&url),
            links::Target::Web(_) => {}
            links::Target::Reveal(path) => cx.reveal_path(&path),
            // S7, an ordinary link: the viewer reads the file on the UI
            // thread, so it too is given a regular file or a folder only.
            links::Target::Viewer { path, line } if links::regular_or_dir(&path) => {
                cx.emit(TerminalEvent::OpenPath { path, line })
            }
            links::Target::Viewer { .. } => {}
        }
    }

    /// [`Self::show_link_menu`] for where the pointer is now: off the links,
    /// an open menu stays while the pointer is on it or within a row of it,
    /// and its link is still shown. A pointer the pane no longer knows is on
    /// the menu: leaving the pane any other way closed it.
    fn show_hovered_link_menu(
        &mut self,
        hovered: Option<(usize, Bounds<Pixels>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let held = hovered.is_none()
            && self.link_menu.as_ref().is_some_and(|open| {
                self.pointer
                    .get()
                    .is_none_or(|position| open.holds(position))
                    // A concealed link keeps its span and has no bounds.
                    && self
                        .link_bounds
                        .borrow()
                        .iter()
                        .any(|(_, link)| *link == open.link)
                    && self
                        .links
                        .borrow()
                        .span(open.link)
                        .is_some_and(|span| span.target() == open.target)
            });
        if !held {
            self.show_link_menu(hovered, window, cx);
        }
    }

    /// Where the menu of a link drawn at `bounds` opens: under it, by the
    /// pointer, a row to its left so that straight down meets an entry.
    fn link_menu_position(&self, bounds: Bounds<Pixels>) -> Point<Pixels> {
        let x = self.pointer.get().map_or(bounds.left(), |pointer| {
            (pointer.x - self.geometry.borrow().cell.height)
                .max(bounds.left())
                .min(bounds.right())
        });
        point(x, bounds.bottom())
    }

    /// The pointer moved along the open menu's link: once past the menu's
    /// sides, or on another of the link's rows, the menu follows it.
    fn follow_pointer(&mut self, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let position = self.link_menu_position(bounds);
        let margin = self.geometry.borrow().cell.height / 2.;
        let pointer = self.pointer.get();
        let Some(open) = self.link_menu.as_mut() else {
            return;
        };
        let under = pointer.zip(*open.frame.borrow()).is_none_or(|(at, frame)| {
            at.x >= frame.left() + margin && at.x <= frame.right() - margin
        });
        if (!under || open.position.y != position.y) && open.position != position {
            open.position = position;
            cx.notify();
        }
    }

    /// S12: the menu over the link under the pointer. The one open stays
    /// while it is for the same link, another link's replaces it, and off
    /// the links, or with the pointer, it closes. It opens under the link,
    /// by the pointer, which it follows along the link, and takes the
    /// keyboard from nobody (PR #1310, round 4): the pointer entering it
    /// does, [`entered_link_menu`].
    fn show_link_menu(
        &mut self,
        hovered: Option<(usize, Bounds<Pixels>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hovered = hovered.and_then(|(link, bounds)| {
            self.links
                .borrow()
                .span(link)
                .map(|span| (link, span.target(), span, bounds))
        });
        // The one open stays while it is for the same link: its place in the
        // row's links and what it opens (S15 of PR #1310).
        if let Some(open) = self.link_menu.as_ref()
            && let Some((link, target, _, bounds)) = &hovered
            && *link == open.link
            && target == &open.target
        {
            self.follow_pointer(*bounds, cx);
            return;
        }
        // A menu replacing one that had the keyboard gets it and whose it
        // was before (S18), as the same menu refitted would have: read
        // before the one open closes, which gives the keyboard back.
        let had_keys = self.link_menu.as_ref().and_then(|open| {
            open.menu
                .focus_handle(cx)
                .is_focused(window)
                .then(|| open.previous.clone())
        });
        self.close_link_menu(window, cx);
        let Some((link, target, span, bounds)) = hovered else {
            return;
        };
        // What the entries open, as the link was when its menu opened.
        let (path, line, dir, system) = (span.path, span.line, span.dir, span.system);
        let web = span.web.is_some();
        let system_name = System::here();
        let menu = cx.new(|cx| {
            // PR #1310, round 5 (S3): the menu of a web link has one entry.
            let entries = if web {
                [Choice::OpenLink]
                    .into_iter()
                    .zip(web_labels(system_name, cx))
                    .map(|(choice, label)| (choice, SharedString::from(label)))
                    .collect()
            } else {
                choices(dir)
                    .iter()
                    .copied()
                    .zip(labels(dir, system_name, cx))
                    // S16 (PR #1310): no entry hands the path to the system's
                    // opener unless the disk said it may have it. PR #1310,
                    // round 3: the menu asks the disk for nothing: the answer
                    // the scan's batch read builds it, and a choice made is
                    // checked again then (`choose_link`).
                    .filter(|(choice, _)| *choice != Choice::System || system)
                    .map(|(choice, label)| (choice, SharedString::from(label)))
                    .collect()
            };
            Menu::new(entries, cx)
        });
        // S18 (PR #1310): the control that held the keyboard before the menu
        // takes it gets it back when the menu closes.
        let mut previous = None;
        if let Some(before) = had_keys {
            menu.focus_handle(cx).focus(window, cx);
            previous = before;
        }
        let chosen = target.clone();
        let events = cx.subscribe_in(
            &menu,
            window,
            move |this, _, event: &MenuEvent, window, cx| match event {
                MenuEvent::Choose(choice) => {
                    this.choose_link(*choice, &chosen, &path, line, cx);
                    this.close_link_menu(window, cx);
                }
                MenuEvent::Dismiss => this.close_link_menu(window, cx),
                MenuEvent::Entered => this.entered_link_menu(window, cx),
                MenuEvent::Left => {
                    let position = window.mouse_position();
                    this.left_link_hover(position, window, cx);
                }
            },
        );
        self.link_menu = Some(LinkMenu {
            menu,
            link,
            target,
            previous,
            position: self.link_menu_position(bounds),
            frame: Rc::new(RefCell::new(None)),
            reach: self.geometry.borrow().cell.height,
            _events: events,
        });
        cx.notify();
    }

    /// S12: a chosen entry: the file in the app's viewer at its line, the
    /// path in the system's own opener, or in the file manager, selected.
    /// PR #1310, round 5 (S5): the entry of a web link opens it in the
    /// browser, an `http` or `https` address only.
    fn choose_link(
        &self,
        choice: Choice,
        target: &links::Target,
        path: &Path,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        if let (Choice::OpenLink, links::Target::Web(url)) = (choice, target) {
            if links::opens_in_browser(url) {
                cx.open_url(url);
            }
            return;
        }
        match choice {
            Choice::Viewer if links::regular_or_dir(path) => cx.emit(TerminalEvent::OpenPath {
                path: path.to_path_buf(),
                line,
            }),
            // S7 (PR #1310, round 2): what is no regular file opens nothing.
            Choice::Viewer => {}
            Choice::System if links::system_opens(path) => cx.open_with_system(path),
            // PR #1310, round 3: the menu is built from what the scan read,
            // which may be stale: an opener's entry the opener may no longer
            // have opens the file in the viewer, as a click does.
            Choice::System if links::regular_or_dir(path) => cx.emit(TerminalEvent::OpenPath {
                path: path.to_path_buf(),
                line,
            }),
            // S16 (PR #1310): what the opener may not have opens nothing:
            // its menu had no entry for it.
            Choice::System => {}
            Choice::Reveal => cx.reveal_path(path),
            // Handled above: a web link's entry.
            Choice::OpenLink => {}
        }
    }

    /// S12: the pane's or the menu's hover ended: under the menu, which
    /// covers the pane, while the keyboard is in use, or with the pointer
    /// gone. The menu closes only in the last case.
    fn left_link_hover(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_link = self.link_menu.as_ref().is_some_and(|open| {
            hovered_path(&self.link_bounds.borrow(), position)
                .is_some_and(|(link, _)| link == open.link)
        });
        if !on_link
            && !self
                .link_menu
                .as_ref()
                .is_some_and(|open| open.holds(position))
        {
            self.show_link_menu(None, window, cx);
            return;
        }
        if on_link {
            // PR #1310, review round 5: back on its link the menu stays,
            // but the keyboard goes to whoever had it before.
            self.release_link_menu_keys(window, cx);
        }
    }

    /// PR #1310, review round 5: the pointer leaving the menu for its link
    /// gives the keyboard back while the menu stays open. The record of who
    /// had it is cleared, so a menu that replaces this one takes the keyboard
    /// from nobody.
    fn release_link_menu_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self
            .link_menu
            .as_ref()
            .is_some_and(|open| open.menu.focus_handle(cx).is_focused(window));
        if !focused {
            return;
        }
        let target = self
            .link_menu
            .as_ref()
            .and_then(|open| open.previous.clone())
            .filter(|previous| previous != &self.focus_handle)
            .unwrap_or_else(|| self.focus_handle.clone());
        target.focus(window, cx);
        if let Some(open) = self.link_menu.as_mut() {
            open.previous = None;
        }
    }

    /// S12: closes the link menu, giving the focus back if the menu holds
    /// it: to the control that had it before the menu took it, when another
    /// did (S18 of PR #1310), else to the pane.
    fn close_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_link_menu_keys(window, cx);
        let Some(_open) = self.link_menu.take() else {
            return;
        };
        cx.notify();
    }

    /// PR #1310, round 4: the pointer entering an entry of the open menu
    /// gives it the keyboard, remembering whose it was (S18). A menu that
    /// had it keeps it, and whose it was.
    fn entered_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.link_menu.as_mut() else {
            return;
        };
        if open.menu.focus_handle(cx).is_focused(window) {
            return;
        }
        open.previous = window.focused(cx);
        open.menu.focus_handle(cx).focus(window, cx);
    }

    /// S12: the menu for the link under the pointer, where the last frame
    /// painted it: for a link that moved under a pointer that didn't.
    fn link_under_pointer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hovered = self
            .pointer
            .get()
            .and_then(|position| hovered_path(&self.link_bounds.borrow(), position));
        self.hovered_link.set(hovered.map(|(link, _)| link));
        self.show_hovered_link_menu(hovered, window, cx);
    }

    /// S15 (PR #1310): an open menu is for the link under the pointer as
    /// this frame shows it: another link in its place gets another menu. A
    /// closed one stays closed until the pointer moves.
    fn refit_link_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_menu.is_none() {
            return;
        }
        let hovered = self
            .pointer
            .get()
            .and_then(|position| hovered_path(&self.link_bounds.borrow(), position));
        self.show_hovered_link_menu(hovered, window, cx);
    }

    /// `button` pressed or released at a cell, as the program's modes encode
    /// it: whether the program heard it.
    fn mouse_report(
        &self,
        button: MouseButton,
        modifiers: &Modifiers,
        column: usize,
        row: usize,
        pressed: bool,
    ) -> bool {
        let Some(code) = mouse::code(button) else {
            return false;
        };
        let Some(report) = mouse::encode(
            self.modes(),
            code,
            mouse::modifiers(modifiers),
            column,
            row,
            pressed,
        ) else {
            return false;
        };
        self.write(report);
        true
    }

    /// The pointer left the pane: where it was is forgotten, whether or not
    /// a pasted path was hovered, and none is hovered any more.
    fn on_hover(&mut self, hovered: &bool, window: &mut Window, cx: &mut Context<Self>) {
        if !*hovered {
            self.pointer.set(None);
            self.left_link_hover(window.mouse_position(), window, cx);
            // S8 (PR #1310, round 2): with no pointer position, a frame
            // would keep the saved link's accent: none is saved.
            if self.hovered_link.replace(None).is_some() {
                cx.notify();
            }
            if self.hovered.borrow().is_some() {
                *self.hovered.borrow_mut() = None;
                cx.notify();
            }
        }
    }

    /// The wheel: the program's when it asked for the mouse (S2), arrow
    /// keys on the alternate screen (S4), else the scrollback.
    fn on_scroll_event(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line_height = f32::from(self.cell_size(window).size.height).max(1.);
        self.scroll_accum += f32::from(event.delta.pixel_delta(px(line_height)).y);
        let lines = (self.scroll_accum / line_height).trunc() as i32;
        if lines == 0 {
            return;
        }
        self.scroll_accum -= lines as f32 * line_height;
        let mode = self.term.lock().mode();
        if mode.intersects(Mode::MOUSE_MODE) {
            // The wheel is a button for the program, in its encoding.
            let (row, col, _) = self.geometry.borrow().cell_at(event.position);
            let button = if lines > 0 {
                mouse::WHEEL_UP
            } else {
                mouse::WHEEL_DOWN
            };
            let modifiers = mouse::modifiers(&event.modifiers);
            if let Some(report) = mouse::encode(mode, button, modifiers, col, row, true) {
                self.write(report.repeat(lines.unsigned_abs() as usize));
                return;
            }
            // Past what the encoding holds, the wheel is the pane's own.
        }
        if mode.contains(Mode::ALT_SCREEN) {
            let app_cursor = mode.contains(Mode::APP_CURSOR);
            let arrow = match (lines > 0, app_cursor) {
                (true, true) => "\x1bOA",
                (true, false) => "\x1b[A",
                (false, true) => "\x1bOB",
                (false, false) => "\x1b[B",
            };
            self.write(arrow.repeat(lines.unsigned_abs() as usize).into_bytes());
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    /// Pixel bounds of the cursor cell, for IME candidate windows.
    fn cursor_bounds(&self) -> Bounds<Pixels> {
        let geometry = self.geometry.borrow();
        let term = self.term.lock();
        let point = term.cursor().pos;
        let row = point.row.0 + term.display_offset() as i32;
        let origin = geometry.origin
            + gpui_kit::point(
                geometry.cell.width * point.col.0 as f32,
                geometry.cell.height * row.max(0) as f32,
            );
        Bounds::new(origin, geometry.cell)
    }
}

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_ref().map_or(0, |m| m.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|m| 0..m.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.input(text.as_bytes().to_vec(), cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.cursor_bounds())
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

// ── Painting ───────────────────────────────────────────────────────────────

/// The terminal cell and whether the font fills it evenly. A font that isn't
/// monospace (a proportional fallback, or the user's choice) still gets every
/// glyph on its cell, painted one by one.
#[derive(Clone, Copy)]
struct CellMetrics {
    size: Size<Pixels>,
    monospace: bool,
}

/// Narrow, wide and punctuation glyphs whose advances differ in any
/// proportional font.
const MONOSPACE_PROBES: [char; 3] = ['i', 'W', '.'];

/// Whether every probed advance matches the cell width (within rounding).
fn same_advance(width: Pixels, probes: &[Pixels]) -> bool {
    let width = f32::from(width);
    let tolerance = (width * 0.01).max(0.01);
    probes
        .iter()
        .all(|probe| (f32::from(*probe) - width).abs() <= tolerance)
}

/// A horizontal run of text painted from one origin.
struct Batch {
    row: usize,
    col: usize,
    text: String,
    runs: Vec<TextRun>,
    /// Undecorated spaces seen after the last glyph; only materialized when
    /// another glyph follows on the same row.
    pending_spaces: usize,
    next_col: usize,
    ascii: bool,
}

struct CursorPaint {
    bounds: Bounds<Pixels>,
    shape: CursorShape,
    focused: bool,
}

struct Frame {
    backgrounds: Vec<(Bounds<Pixels>, Hsla)>,
    batches: Vec<Batch>,
    /// Box-drawing glyphs the terminal draws itself (row, col, glyph, color),
    /// so their lines join across rows at any line spacing.
    boxes: Vec<(usize, usize, char, Hsla)>,
    /// What the pane draws beyond those lines (dashed, double and diagonal
    /// lines, Block Elements): the shape, the cell's size, where, in its color.
    shapes: Vec<ShapePaint>,
    cursor: Option<CursorPaint>,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    /// The images this frame shows, in the engine's layers.
    images: Vec<ImagePaint>,
    /// The pasted pictures, for their cards.
    paths: Vec<PathPaint>,
    /// Where the frame painted each pasted path, with its image.
    path_bounds: PathBounds,
    /// The pasted image whose path the pointer is on, and the rectangle.
    hovered: Option<Hovered>,
    /// Where the frame painted each link, with its link.
    link_bounds: PathBounds,
    /// The link under the pointer, as this frame's hitboxes have it.
    hovered_link: Option<usize>,
    /// Images the engine dropped since the last repaint; their textures
    /// are freed when this frame is painted.
    freed: Vec<Arc<RenderImage>>,
}

impl Frame {
    /// Where a batch is painted: always on its cell of the grid.
    fn batch_origin(&self, batch: &Batch) -> Point<Pixels> {
        self.origin
            + gpui_kit::point(
                self.cell.width * batch.col as f32,
                self.cell.height * batch.row as f32,
            )
    }
}

#[derive(Clone, PartialEq)]
struct RunStyle {
    color: Hsla,
    bold: bool,
    italic: bool,
    underline: bool,
    undercurl: bool,
    strike: bool,
}

impl RunStyle {
    fn run(&self, len: usize) -> TextRun {
        let mut font = mono_font();
        if self.bold {
            font.weight = FontWeight::BOLD;
        }
        if self.italic {
            font.style = FontStyle::Italic;
        }
        TextRun {
            len,
            font,
            color: self.color,
            background_color: None,
            underline: (self.underline || self.undercurl).then(|| UnderlineStyle {
                thickness: px(1.),
                color: Some(self.color),
                wavy: self.undercurl,
            }),
            strikethrough: self.strike.then(|| StrikethroughStyle {
                thickness: px(1.),
                color: Some(self.color),
            }),
        }
    }

    fn matches(&self, run: &TextRun) -> bool {
        run.color == self.color
            && (run.font.weight == FontWeight::BOLD) == self.bold
            && (run.font.style == FontStyle::Italic) == self.italic
            && run.underline.is_some() == (self.underline || self.undercurl)
            && run.underline.is_some_and(|u| u.wavy) == self.undercurl
            && run.strikethrough.is_some() == self.strike
    }
}

impl Batch {
    fn new(row: usize, col: usize, ascii: bool) -> Self {
        Self {
            row,
            col,
            text: String::new(),
            runs: Vec::new(),
            pending_spaces: 0,
            next_col: col,
            ascii,
        }
    }

    fn push(&mut self, text: &str, style: &RunStyle, width: usize) {
        if self.pending_spaces > 0 {
            // Blank cells between glyphs: never underlined or struck through.
            let plain = RunStyle {
                underline: false,
                undercurl: false,
                strike: false,
                ..style.clone()
            };
            self.text
                .extend(std::iter::repeat_n(' ', self.pending_spaces));
            self.push_run(self.pending_spaces, &plain);
            self.next_col += self.pending_spaces;
            self.pending_spaces = 0;
        }
        self.text.push_str(text);
        self.push_run(text.len(), style);
        self.next_col += width;
    }

    /// The last `len` bytes of text drawn in `style`.
    fn push_run(&mut self, len: usize, style: &RunStyle) {
        match self.runs.last_mut() {
            Some(last) if style.matches(last) => last.len += len,
            _ => self.runs.push(style.run(len)),
        }
    }
}

/// A cell the pane draws beyond its box-drawing lines (a dashed, double or
/// diagonal line, or a Block Element): the shape, the cell's size, where, in
/// its color.
struct ShapePaint {
    shape: boxdrawing::Shape,
    cell: Size<Pixels>,
    at: Point<Pixels>,
    color: Hsla,
}

/// The paths the rows name, for a frame: the pasted images' (for their
/// cards) and the file links.
struct Paths<'a> {
    pasted: PastedPaths<'a>,
    links: &'a mut Links,
}

/// What the pointer is on: a pasted image's path (for its card) and a link
/// (painted in the accent); and where it is, for the link under it to be
/// this frame's (S23 of PR #1310).
#[derive(Clone, Copy, Default)]
struct Pointer {
    pasted: Option<Hovered>,
    link: Option<usize>,
    at: Option<Point<Pixels>>,
}

fn build_frame(
    term: &mut Crosswords<Listener>,
    images: &mut ImageStore,
    paths: &mut Paths,
    hovered: Pointer,
    origin: Point<Pixels>,
    metrics: CellMetrics,
    focused: bool,
) -> Frame {
    let cell = metrics.size;
    // The whole grid, every time: the frame is rebuilt on each repaint.
    let overrides = *term.colors();
    let mut palette = colors::FrameColors::new(&overrides);
    let mut rows = Vec::new();
    let mut row_styles = Vec::new();
    let mut extras = Default::default();
    term.snapshot_visible(
        &TerminalDamage::Full,
        &mut rows,
        &mut row_styles,
        &mut extras,
    );
    // The PTY thread holds its next wake-up back until the renderer has
    // taken the damage; this snapshot is that.
    term.damage_event_in_flight = false;
    let offset = term.display_offset() as i32;
    let selection = term.selection.as_ref().and_then(|s| s.to_range(term));
    let cursor = term.cursor();
    let cursor_visible = cursor.content != CursorShape::Hidden;
    let solid_cursor = focused && cursor_visible && cursor.content == CursorShape::Block;
    let selection_bg = {
        let mut c = ui::petal();
        c.a = 0.32;
        c
    };
    let cursor_text = colors::hsla(colors::background_default());

    let mut frame = Frame {
        backgrounds: Vec::new(),
        batches: Vec::new(),
        boxes: Vec::new(),
        shapes: Vec::new(),
        cursor: None,
        origin,
        cell,
        images: Vec::new(),
        paths: Vec::new(),
        path_bounds: Vec::new(),
        link_bounds: Vec::new(),
        hovered_link: None,
        hovered: hovered.pasted,
        freed: std::mem::take(&mut images.dropped),
    };
    let pasted = &mut paths.pasted;
    // Each pasted path's cells, for the pointer and its card; the path's
    // glyphs stay as they are.
    let path_fg = palette.foreground(AnsiColor::Named(NamedColor::Foreground), false);
    let style = || RunStyle {
        color: path_fg,
        bold: false,
        italic: false,
        underline: false,
        undercurl: false,
        strike: false,
    };
    for span in pasted.spans.get(&rows, pasted.images) {
        let Some(picture) = pasted.images.get(span.image) else {
            continue;
        };
        frame.paths.push(PathPaint {
            index: span.image,
            image: picture.image.image.clone(),
            natural: (picture.image.width, picture.image.height),
            style: style(),
        });
        // Each run of the path's cells is hovered on its own: a path that soft-
        // wraps is hovered on each of its rows.
        for &(row, col, count) in &span.parts {
            let bounds = Bounds::new(
                origin + gpui_kit::point(cell.width * col as f32, cell.height * row as f32),
                size(cell.width * count as f32, cell.height),
            );
            frame.path_bounds.push((bounds, span.image));
        }
    }
    // Each link's cells: underlined, in the accent under the pointer; and
    // where each is painted, for the pointer. A concealed cell (SGR 8) is
    // none of a link's, to the eye and to the pointer: its text stays
    // invisible and is under no pointer (S21 of PR #1310).
    let concealed =
        |row: usize, col: usize| row_styles[row][col].flags.contains(StyleFlags::HIDDEN);
    let mut link_of = HashMap::new();
    let uri_of = |id: u16| {
        extras
            .get(&id)
            .and_then(|extras| extras.hyperlink.as_ref())
            .map(|hyperlink| hyperlink.uri().to_string())
    };
    for (link, span) in paths.links.get(&rows, uri_of).iter().enumerate() {
        for &(row, col, count) in &span.parts {
            // Each run of shown cells of the link's run, `from` to `column`.
            let mut from = None;
            for column in col..=col + count {
                if column < col + count && !concealed(row, column) {
                    from.get_or_insert(column);
                    continue;
                }
                let Some(start) = from.take() else {
                    continue;
                };
                let at =
                    origin + gpui_kit::point(cell.width * start as f32, cell.height * row as f32);
                frame.link_bounds.push((
                    Bounds::new(at, size(cell.width * (column - start) as f32, cell.height)),
                    link,
                ));
                for shown in start..column {
                    link_of.insert((row, shown), (link, false));
                }
            }
        }
    }
    // The link under the pointer is this frame's, from its hitboxes (S23 of
    // PR #1310): one the disk just made a link is hovered by the frame that
    // shows it, not by the one after the pointer moves.
    let hovered_link = match hovered.at {
        Some(at) => hovered_path(&frame.link_bounds, at).map(|(link, _)| link),
        None => hovered.link,
    };
    frame.hovered_link = hovered_link;
    for (link, under) in link_of.values_mut() {
        *under = hovered_link == Some(*link);
    }
    let columns = rows.first().map_or(0, |cells| cells.inner.len());
    let hidden = vec![vec![false; columns]; rows.len()];
    let mut bg_run: Option<(usize, usize, usize, Hsla)> = None; // row, start col, end col, color
    let mut batch: Option<Batch> = None;
    let cell_origin = |row: usize, col: usize| {
        origin + gpui_kit::point(cell.width * col as f32, cell.height * row as f32)
    };

    let flush_bg = |frame: &mut Frame, run: Option<(usize, usize, usize, Hsla)>| {
        if let Some((row, start, end, color)) = run {
            let bounds = Bounds::new(
                cell_origin(row, start),
                size(cell.width * (end - start) as f32, cell.height),
            );
            frame.backgrounds.push((bounds, color));
        }
    };

    for (row, cells) in rows.iter().enumerate() {
        let styles = &row_styles[row];
        for (col, square) in cells.inner.iter().enumerate() {
            let width = match square.wide() {
                // The second cell of a wide character, and its line wrap.
                Wide::Spacer | Wide::LeadingSpacer => continue,
                Wide::Wide => 2,
                Wide::Narrow => 1,
            };
            let point = Pos::new(Line(row as i32 - offset), Column(col));
            let style = styles[col];
            let flags = style.flags;
            let hidden = hidden[row][col];

            let mut fg = palette.foreground(style.fg, flags.contains(StyleFlags::DIM));
            let mut bg = palette.background(style.bg);
            if flags.contains(StyleFlags::INVERSE) {
                let new_bg = fg;
                fg = bg.unwrap_or(cursor_text);
                bg = Some(new_bg);
            }
            if selection.is_some_and(|s| s.contains(point)) {
                bg = Some(selection_bg);
            }
            let is_cursor = cursor_visible && point == cursor.pos;
            if is_cursor {
                let row_px = cell_origin(row, col);
                frame.cursor = Some(CursorPaint {
                    bounds: Bounds::new(row_px, size(cell.width * width as f32, cell.height)),
                    shape: cursor.content,
                    focused,
                });
                if solid_cursor {
                    fg = cursor_text;
                }
            }
            if flags.contains(StyleFlags::HIDDEN) {
                fg.a = 0.;
            }

            // Backgrounds, merged per row.
            match (&mut bg_run, bg) {
                (Some((r, _, end, color)), Some(c)) if *r == row && *end == col && *color == c => {
                    *end = col + width
                }
                (_, Some(c)) => {
                    flush_bg(&mut frame, bg_run.take());
                    bg_run = Some((row, col, col + width, c));
                }
                (_, None) => flush_bg(&mut frame, bg_run.take()),
            }

            // Text. A link's cell is underlined, in the accent under the pointer.
            let link = link_of.get(&(row, col)).copied();
            let decorated = !hidden
                && (flags.intersects(StyleFlags::ALL_UNDERLINES | StyleFlags::STRIKEOUT)
                    || link.is_some());
            // A Unicode image placeholder shows its image and a token's path
            // shows its picture, never a glyph.
            let placeholder = square.c() == KITTY_PLACEHOLDER;
            let c = if placeholder || hidden {
                ' '
            } else {
                square.c()
            };
            let blank = (c == ' ' || c == '\0' || c == '\t') && !decorated;
            let contiguous = batch
                .as_ref()
                .is_some_and(|b| b.row == row && b.next_col + b.pending_spaces == col);
            if blank {
                if let Some(b) = batch.as_mut().filter(|_| contiguous) {
                    b.pending_spaces += width;
                }
                continue;
            }
            if width == 1 && !decorated && square.extras_id_checked().is_none() {
                if box_drawing::is_box_drawing(c) {
                    frame.boxes.push((row, col, c, fg));
                    continue;
                }
                if let Some(shape) = boxdrawing::shape(c) {
                    frame.shapes.push(ShapePaint {
                        shape,
                        cell,
                        at: cell_origin(row, col),
                        color: fg,
                    });
                    continue;
                }
            }
            // A cell's text on the stack; only one with combining marks
            // allocates.
            let c = if c == '\0' { ' ' } else { c };
            let mut utf8 = [0u8; 4];
            let combined: String;
            let text: &str = match square.extras_id_checked().and_then(|id| extras.get(&id)) {
                Some(extra) if !placeholder && !extra.zerowidth.is_empty() => {
                    combined = std::iter::once(c)
                        .chain(extra.zerowidth.iter().copied())
                        .collect();
                    &combined
                }
                _ => c.encode_utf8(&mut utf8),
            };
            let ascii = text.is_ascii() && width == 1;
            let style = RunStyle {
                color: fg,
                bold: flags.contains(StyleFlags::BOLD),
                italic: flags.contains(StyleFlags::ITALIC),
                underline: flags.intersects(
                    StyleFlags::UNDERLINE
                        | StyleFlags::DOUBLE_UNDERLINE
                        | StyleFlags::DOTTED_UNDERLINE
                        | StyleFlags::DASHED_UNDERLINE,
                ),
                undercurl: flags.contains(StyleFlags::UNDERCURL),
                strike: flags.contains(StyleFlags::STRIKEOUT),
            };
            let mut style = style;
            if let Some((_, under_pointer)) = link {
                style.underline = true;
                if under_pointer {
                    style.color = ui::accent();
                }
            }
            // Non-ASCII glyphs (wide chars, box drawing, fallback fonts) get their
            // own origin so they never push the rest of the row off the grid; with
            // a font that isn't monospace, every glyph does.
            let joins =
                metrics.monospace && contiguous && ascii && batch.as_ref().is_some_and(|b| b.ascii);
            if !joins {
                if let Some(done) = batch.take() {
                    frame.batches.push(done);
                }
                batch = Some(Batch::new(row, col, ascii));
            }
            if let Some(b) = batch.as_mut() {
                b.push(text, &style, width);
            }
        }
    }
    flush_bg(&mut frame, bg_run.take());
    if let Some(done) = batch.take() {
        frame.batches.push(done);
    }
    let viewport = OverlayViewport {
        cell_width: f32::from(cell.width),
        cell_height: f32::from(cell.height),
        origin_x: f32::from(origin.x),
        origin_y: f32::from(origin.y),
        // Rows as the engine counts them: from the first line ever printed.
        history_size: term.lines_evicted() as i64 + term.history_size() as i64,
        display_offset: term.display_offset() as i64,
        screen_lines: rows.len() as i64,
    };
    let combining = |square: &Square| {
        square
            .extras_id_checked()
            .and_then(|id| extras.get(&id))
            .map_or_else(Vec::new, |extra| extra.zerowidth.clone())
    };
    frame.images = image_paints(term, images, &rows, &row_styles, combining, &viewport);
    frame
}

fn paint_frame(
    frame: Frame,
    bounds: Bounds<Pixels>,
    font_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let cursor_color = ui::petal_active();
    let text_system = window.text_system().clone();
    let shaped = |text: &str, style: &RunStyle| {
        let runs = [style.run(text.chars().count())];
        text_system.shape_line(text.to_string().into(), font_size, &runs, None)
    };
    // One layer for the grid: a screen of text is thousands of glyphs, and
    // each took its own place in the window's draw order on every frame
    // the shell wrote. Within it backgrounds still go under the text.
    window.paint_layer(|window| {
        paint_images(&frame.images, ImageLayer::Background, window);
        for (bounds, color) in &frame.backgrounds {
            window.paint_quad(fill(*bounds, *color));
        }
        paint_images(&frame.images, ImageLayer::BelowText, window);
        if let Some(cursor) = frame
            .cursor
            .as_ref()
            .filter(|c| c.focused && c.shape == CursorShape::Block)
        {
            window.paint_quad(quad(
                cursor.bounds,
                px(2.),
                cursor_color,
                px(0.),
                transparent_black(),
                BorderStyle::default(),
            ));
        }
        for batch in &frame.batches {
            let origin = frame.batch_origin(batch);
            let line =
                text_system.shape_line(batch.text.clone().into(), font_size, &batch.runs, None);
            let _ = line.paint(origin, frame.cell.height, TextAlign::Left, None, window, cx);
        }
        paint_boxes(&frame, font_size, window);
        for shape in &frame.shapes {
            boxdrawing::paint(shape.shape, shape.cell, shape.color, shape.at, window);
        }
        paint_images(&frame.images, ImageLayer::AboveText, window);
    });
    if let Some(hovered) = frame.hovered {
        paint_card(
            &frame.paths,
            frame.cell,
            hovered,
            bounds,
            &shaped,
            window,
            cx,
        );
    }
    if let Some(cursor) = frame.cursor.as_ref() {
        let b = cursor.bounds;
        match (cursor.focused, cursor.shape) {
            (true, CursorShape::Block) | (_, CursorShape::Hidden) => {}
            (true, CursorShape::Beam) => {
                window.paint_quad(fill(
                    Bounds::new(b.origin, size(px(1.), b.size.height)),
                    cursor_color,
                ));
            }
            (true, CursorShape::Underline) => {
                let origin = b.origin + gpui_kit::point(px(0.), b.size.height - px(2.));
                window.paint_quad(fill(
                    Bounds::new(origin, size(b.size.width, px(2.))),
                    cursor_color,
                ));
            }
            _ => {
                window.paint_quad(outline(b, cursor_color, BorderStyle::default()));
            }
        }
    }

    for image in frame.freed {
        let _ = window.drop_image(image);
    }
}

/// Paints the box-drawing glyphs as quads that fill their cells, 1 px thick
/// at 100 % (heavy ones twice that).
fn paint_boxes(frame: &Frame, font_size: Pixels, window: &mut Window) {
    let light = (f32::from(font_size) / FONT_SIZE).round().max(1.);
    let (width, height) = (f32::from(frame.cell.width), f32::from(frame.cell.height));
    for &(row, col, c, color) in &frame.boxes {
        let origin = frame.origin
            + gpui_kit::point(
                frame.cell.width * col as f32,
                frame.cell.height * row as f32,
            );
        let bounds = |r: box_drawing::Rect| {
            Bounds::new(
                origin + gpui_kit::point(px(r.x), px(r.y)),
                size(px(r.w), px(r.h)),
            )
        };
        box_drawing::pieces(c, width, height, light, |piece| match piece {
            Piece::Fill(rect) => window.paint_quad(fill(bounds(rect), color)),
            Piece::Arc {
                rect,
                corner,
                thickness,
                radius,
            } => {
                let (t, r, zero) = (px(thickness), px(radius), px(0.));
                let (radii, edges) = match corner {
                    Corner::TopLeft => ((r, zero, zero, zero), (t, zero, zero, t)),
                    Corner::TopRight => ((zero, r, zero, zero), (t, t, zero, zero)),
                    Corner::BottomRight => ((zero, zero, r, zero), (zero, t, t, zero)),
                    Corner::BottomLeft => ((zero, zero, zero, r), (zero, zero, t, t)),
                };
                window.paint_quad(quad(
                    bounds(rect),
                    Corners {
                        top_left: radii.0,
                        top_right: radii.1,
                        bottom_right: radii.2,
                        bottom_left: radii.3,
                    },
                    transparent_black(),
                    Edges {
                        top: edges.0,
                        right: edges.1,
                        bottom: edges.2,
                        left: edges.3,
                    },
                    color,
                    BorderStyle::default(),
                ));
            }
        });
    }
}

/// S12: the menu over a link: its items, the link they are for and what
/// it opens, where it opened, where it was last drawn and the focus to
/// give back.
struct LinkMenu {
    menu: Entity<Menu>,
    link: usize,
    /// What the link opened as the menu opened: another link in its place
    /// gets another menu (S15 of PR #1310).
    target: links::Target,
    /// The control that had the keyboard when the menu took it (S18 of
    /// PR #1310), the pointer having entered it; `None` while the menu
    /// opened under the pointer alone, which takes the keyboard from no one.
    previous: Option<FocusHandle>,
    position: Point<Pixels>,
    /// The menu's bounds in the window, as the last frame drew it.
    frame: Rc<RefCell<Option<Bounds<Pixels>>>>,
    /// A row's height: the pointer's reach around the menu, so traveling
    /// from the link to an entry crosses no gap that closes it.
    reach: Pixels,
    _events: Subscription,
}

impl LinkMenu {
    /// Whether the pointer is on the menu, as it was last drawn, or within
    /// a row of it.
    fn holds(&self, position: Point<Pixels>) -> bool {
        self.frame
            .borrow()
            .is_some_and(|frame| frame.dilate(self.reach).contains(&position))
    }
}

/// S12: the menu's frame over the canvas at `position`, above what was
/// drawn before it. Its bounds are kept for [`LinkMenu::holds`], and its
/// hover's end reaches the pane. While the menu holds the focus, a key the
/// menu leaves unconsumed ends here too, so none of it reaches the program.
/// The pointer resting on a link gives it no focus (PR #1310, round 4):
/// [`MenuEvent::Entered`] does.
fn link_menu_frame(
    menu: Entity<Menu>,
    position: Point<Pixels>,
    frame: Rc<RefCell<Option<Bounds<Pixels>>>>,
    view: WeakEntity<TerminalView>,
) -> AnyElement {
    let drawn = {
        let frame = frame.clone();
        move |children: Vec<Bounds<Pixels>>, _: &mut Window, _: &mut App| {
            *frame.borrow_mut() = children.first().cloned();
        }
    };
    // The menu's hover's end reaches the pane; its entries' starts give it
    // the keyboard (`MenuEvent::Entered`).
    let hover = {
        move |hovered: &bool, window: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |this, cx| {
                if !*hovered {
                    let position = window.mouse_position();
                    this.left_link_hover(position, window, cx);
                }
            });
        }
    };
    deferred(
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(8.))
            .child(
                div()
                    .on_children_prepainted(drawn)
                    .id("terminal-link-menu")
                    .debug_selector(|| "terminal-link-menu".into())
                    .on_hover(hover)
                    // S22 (PR #1310): Tab and Shift-Tab end here too while
                    // the menu is open: the terminal binds them, and a
                    // matched action runs before a key-down listener.
                    .on_action(|_: &keys::Complete, _, _| {})
                    .on_action(|_: &keys::BackTab, _, _| {})
                    .on_key_down(|_, _, cx| cx.stop_propagation())
                    .child(menu),
            ),
    )
    .with_priority(1)
    .into_any_element()
}
impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::shared::diagnostics::render("TerminalView");
        let metrics = self.cell_size(window);
        let cell = metrics.size;
        let font_size = font_size(window);
        let focused = self.focus_handle.is_focused(window);
        let term = self.term.clone();
        let pty = self.pty.clone();
        let relay = self
            .relay
            .as_ref()
            .and_then(|relay| relay.connection.as_ref());
        let relay_resize = relay.map(Rc::downgrade);
        let relay_closing = relay.is_some_and(|connection| connection.closing())
            || self
                .relay
                .as_ref()
                .is_some_and(|shell| shell.ending_detached);
        let relay_detached =
            self.relay.is_some() && relay.is_none() && !self.exited && !relay_closing;
        let menu_entity = cx.entity().downgrade();
        let geometry = self.geometry.clone();
        let images = self.images.clone();
        let pasted = self.pasted.clone();
        let hovered = self.hovered.clone();
        let path_bounds = self.path_bounds.clone();
        let spans = self.spans.clone();
        let links = self.links.clone();
        let link_bounds = self.link_bounds.clone();
        let link_hovered = self.hovered_link.clone();
        let selecting = self.selecting;
        let menu_open = self.link_menu.is_some();
        // A remote shell's paths are on another computer: never links.
        let link_cwd = if !self.is_remote() {
            self.link_folders()
        } else {
            Vec::new()
        };
        let pointer = self.pointer.clone();
        let focus_handle = self.focus_handle.clone();
        let entity = cx.entity();
        let menu_owner = entity.downgrade();
        let link_owner = entity.downgrade();

        let grid = canvas(
            move |bounds, _window, _cx| {
                let columns = ((bounds.size.width / cell.width).floor() as usize).max(2);
                let lines = ((bounds.size.height / cell.height).floor() as usize).max(1);
                let mut geometry = geometry.borrow_mut();
                geometry.origin = bounds.origin;
                geometry.cell = cell;
                let mut term = term.lock();
                if geometry.sync(columns, lines, &mut term)
                    && let Some(pty) = &pty
                {
                    let _ = pty.send(Msg::Resize(geometry.window_size()));
                }
                if let Some(connection) = relay_resize.as_ref().and_then(std::rc::Weak::upgrade) {
                    let size = geometry.window_size();
                    let _ = connection.resize(size.rows, size.cols);
                }
                let mut images = images.borrow_mut();
                // Pasted pictures the budget let go since the last frame, the
                // oldest first: their textures are freed with it.
                let evicted = std::mem::take(&mut images.pasted_evicted);
                let mut pasted = pasted.borrow_mut();
                images
                    .dropped
                    .extend(pasted.drain(..evicted).map(|image| image.image.image));
                let mut spans = spans.borrow_mut();
                let mut links = links.borrow_mut();
                links.folders = link_cwd.clone();
                let mut paths = Paths {
                    pasted: PastedPaths::new(&pasted, &mut spans),
                    links: &mut links,
                };
                let hovered_at = Pointer {
                    pasted: *hovered.borrow(),
                    link: link_hovered.get(),
                    at: pointer.get(),
                };
                let mut frame = build_frame(
                    &mut term,
                    &mut images,
                    &mut paths,
                    hovered_at,
                    bounds.origin,
                    metrics,
                    focused,
                );
                // S12, S23 (PR #1310): the menu follows a link that moves under
                // a resting pointer, and opens for one the disk just made
                // under it, once this frame says where the links are. A
                // pointer the pane no longer knows moves nothing. An open menu
                // is checked on every frame: its link may be gone while the
                // pointer rests off it or on the menu.
                let hovered_link = frame.hovered_link;
                let moved_link = link_hovered.replace(hovered_link) != hovered_link;
                let pointed = pointer.get().is_some() && (moved_link || hovered_link.is_some());
                if !selecting && (menu_open || pointed) {
                    _window.defer(_cx, move |window, cx| {
                        let _ = menu_owner.update(cx, |this, cx| {
                            if moved_link {
                                this.link_under_pointer(window, cx);
                            } else {
                                this.refit_link_menu(window, cx);
                            }
                        });
                    });
                }
                // A path that moved under a pointer that didn't is hovered
                // where it is now.
                let moved = *path_bounds.borrow() != frame.path_bounds;
                if moved && let Some(position) = pointer.get() {
                    frame.hovered = hovered_path(&frame.path_bounds, position);
                    *hovered.borrow_mut() = frame.hovered;
                }
                *path_bounds.borrow_mut() = frame.path_bounds.clone();
                *link_bounds.borrow_mut() = frame.link_bounds.clone();
                // S11 (orca-hyperlinks T8): the candidates the frame has no
                // answer for are asked off the UI thread, in one batch; the
                // answers are kept, and the pane repaints to show them.
                let batch = links.batch();
                // S20 (PR #1310): the folders' repository root is found in
                // the batch's wake, never while the frame holds the terminal.
                let root = links.pending_root();
                if !batch.is_empty() || root.is_some() {
                    let owner = link_owner.clone();
                    let folders = link_cwd.clone();
                    let home = dirs::home_dir();
                    _cx.spawn(async move |cx| {
                        let asked_in = folders.clone();
                        // S9 (PR #1310, round 2): the fallback folders
                        // are searched in order, as a scan does.
                        let visit = root.as_ref().map(|(_, visit)| *visit);
                        let (root, answers) = cx
                            .background_executor()
                            .spawn(async move {
                                let root =
                                    root.map(|(looked_in, _)| repository_root_of(&looked_in));
                                (root, ask(batch, asked_in, home))
                            })
                            .await;
                        let _ = owner.update(cx, |this, cx| {
                            let mut links = this.links.borrow_mut();
                            // S2 (PR #1310, round 2): a root found under
                            // an earlier visit to the same folders is
                            // dropped.
                            if let (Some(root), Some(visit)) = (root, visit) {
                                links.found_root(root, visit);
                            }
                            links.store(answers, &folders, Instant::now());
                            cx.notify();
                        });
                    })
                    .detach();
                }
                frame
            },
            move |bounds, frame, window, cx| {
                window.handle_input(&focus_handle, ElementInputHandler::new(bounds, entity), cx);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    paint_frame(frame, bounds, font_size, window, cx)
                });
            },
        )
        .size_full();

        let terminal = div()
            .id("terminal")
            .debug_selector(|| "terminal-input".into())
            .key_context(keys::CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .p(rems(PADDING / 16.))
            .font_family(ui::terminal_mono())
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::complete))
            .on_action(cx.listener(Self::back_tab))
            .on_action(cx.listener(Self::send_keystroke))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::paste_or_ctrl_v))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.drop_paths(paths.paths(), window, cx);
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll_event))
            .on_hover(cx.listener(Self::on_hover))
            .drag_over::<FileDrag>(|style, _, _, _| style.bg(ui::surface_hover()))
            .on_drop(cx.listener(|this, drag: &FileDrag, window, cx| {
                this.drop_paths(std::slice::from_ref(&drag.path), window, cx);
            }))
            .child(grid)
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .debug_selector(|| "terminal-spawn-error".into())
                        .absolute()
                        .top(rems(PADDING / 16.))
                        .left(rems(PADDING / 16.))
                        .right(rems(PADDING / 16.))
                        .child(
                            ui::well_box()
                                .text_size(rems(12. / 16.))
                                .text_color(ui::danger())
                                .child(error),
                        ),
                )
            })
            .when(self.exited || relay_detached || relay_closing, |this| {
                this.child(
                    div()
                        .absolute()
                        .bottom(rems(PADDING / 16.))
                        .right(rems(PADDING / 16.))
                        .child(ui::chip(
                            language::text(
                                cx,
                                if relay_detached {
                                    "terminal.relay.detached"
                                } else if relay_closing {
                                    "terminal.relay.ending"
                                } else {
                                    "terminal.exited"
                                },
                            ),
                            ui::faint(),
                        )),
                )
            })
            .when(self.double_interrupt.armed().is_some(), |this| {
                // In the interface's font: the terminal's draws ⌃ as ^.
                this.child(
                    div()
                        .absolute()
                        .bottom(rems(PADDING / 16.))
                        .right(rems(PADDING / 16.))
                        .child(ui::close_hint(
                            self.close_hints,
                            ui::close_hint_text(cx).into(),
                            cx.theme().font_family.clone(),
                        )),
                )
            })
            .when_some(self.link_menu.as_ref(), |this, open| {
                this.child(link_menu_frame(
                    open.menu.clone(),
                    open.position,
                    open.frame.clone(),
                    cx.entity().downgrade(),
                ))
            });
        if self.relay.is_some() && !self.exited {
            terminal
                .context_menu(move |menu, _, cx| {
                    let entity = menu_entity.clone();
                    menu.item(
                        PopupMenuItem::new(language::text(cx, "terminal.relay.end"))
                            .disabled(relay_closing)
                            .on_click(move |_, window, cx| {
                                let _ = entity.update(cx, |this, cx| this.end_relay(window, cx));
                            }),
                    )
                })
                .into_any_element()
        } else {
            terminal.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::card::{PastedPaths, PathSpan, PathSpans, path_spans};
    use super::images::{DecodedImage, MAX_IMAGE_SIDE, convert, render_image, within_image_cap};
    use super::paste::as_png;
    use super::{
        BACKSLASH, CellMetrics, DEFAULT_CURSOR, Frame, Geometry, ImageLayer, ImageStore, Listener,
        PastedImage, SCROLLBACK_LINES, apc, build_frame, relay_output, same_advance, windows_argv,
    };
    use super::{Links, Paths, Pointer};
    use crate::features::files::FileDrag;
    use gpui_kit::component::h_flex;
    use gpui_kit::{
        AppContext as _, Bounds, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        StatefulInteractiveElement as _, Styled as _, VisualTestContext, Window, div, point, px,
        size,
    };
    use rio_vt::ansi::CursorShape;
    use rio_vt::ansi::graphics::{KITTY_PLACEHOLDER, UpdateQueues};
    use rio_vt::ansi::kitty_virtual::{encode_placeholder, id_to_rgb};
    use rio_vt::corcovado::channel;
    use rio_vt::crosswords::grid::Scroll;
    use rio_vt::crosswords::pos::Side;
    use rio_vt::crosswords::{Crosswords, CrosswordsSize};
    use rio_vt::event::{RioEvent, WindowId};
    use rio_vt::performer::handler::Processor;

    /// In copies of this program: the environment is shared by every test.
    #[cfg(unix)]
    #[test]
    fn the_login_shell_is_shell_or_the_accounts() {
        const CHILD: &str = "GENTLE_TEST_LOGIN_SHELL";
        if std::env::var_os(CHILD).is_some() {
            let expected = std::env::var_os("SHELL")
                .map(std::path::PathBuf::from)
                .or_else(pi_rpc::account_shell);
            let (program, args) = super::login_shell();
            // An account with no login shell has nothing to compare with.
            if let Some(expected) = expected {
                assert_eq!(std::path::PathBuf::from(program), expected);
            }
            assert_eq!(args, ["-l"]);
            return;
        }
        for shell in [Some("/bin/sh"), None] {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap());
            child
                .args([
                    "--exact",
                    "features::terminal::tests::the_login_shell_is_shell_or_the_accounts",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env_remove("SHELL");
            if let Some(shell) = shell {
                child.env("SHELL", shell);
            }
            let out = child.output().unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && said.contains("1 passed"),
                "SHELL={shell:?}: {said}{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    /// A window showing the terminal `build` makes, and the number of
    /// [`super::TerminalEvent::ShellWrote`] it told so far.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn told_view(
        cx: &mut gpui::TestAppContext,
        build: impl FnOnce(
            &mut gpui_kit::Window,
            &mut gpui_kit::Context<super::TerminalView>,
        ) -> super::TerminalView,
    ) -> (
        gpui_kit::Entity<super::TerminalView>,
        gpui_kit::VisualTestContext,
        std::rc::Rc<std::cell::Cell<usize>>,
        gpui_kit::Subscription,
    ) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let (view, cx) = cx.add_window_view(build);
        let mut cx = cx.clone();
        let told = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = told.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event, _| {
                if *event == super::TerminalEvent::ShellWrote {
                    count.set(count.get() + 1);
                }
            })
        });
        (view, cx, told, subscription)
    }

    /// The pane's content changed, as it does for each batch the shell writes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wake(view: &gpui_kit::Entity<super::TerminalView>, cx: &mut gpui_kit::VisualTestContext) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.on_term_event(RioEvent::TerminalDamaged(0), cx)
            })
        });
        cx.run_until_parked();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn silent_shell() -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec!["-c".to_string(), "exec sleep 30".to_string()],
        )
    }

    /// A shell of this computer that writes is told at once; what it
    /// writes within the second after is told once, when the second is up
    /// (on the app's clock); nothing while it writes nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_local_shells_writes_are_told_at_most_once_a_second(cx: &mut gpui::TestAppContext) {
        use std::time::Duration;

        let dir = std::env::temp_dir();
        let (view, mut cx, told, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(dir, silent_shell, window, cx)
        });
        wake(&view, &mut cx);
        assert_eq!(told.get(), 1, "not told at once");
        wake(&view, &mut cx);
        wake(&view, &mut cx);
        cx.executor().advance_clock(Duration::from_millis(999));
        cx.run_until_parked();
        assert_eq!(told.get(), 1, "told again within the second");
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert_eq!(told.get(), 2, "the write within the second was lost");
        cx.executor().advance_clock(Duration::from_secs(5));
        cx.run_until_parked();
        assert_eq!(told.get(), 2, "told while it wrote nothing");
    }

    /// A folder dropped from Finder on the pane is typed at the prompt,
    /// escaped for the shell, as Ghostty does.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn a_folder_dropped_on_the_pane_types_its_escaped_path(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::{ExternalPaths, FileDropEvent};
        use rio_vt::crosswords::pos::{Column, Line, Pos};

        // `cat` keeps the line unsent, so the terminal's echo is all it shows.
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        let pane = cx
            .debug_bounds("terminal-input")
            .expect("the pane is drawn");
        let folder = std::path::PathBuf::from("/tmp/My Folder (1)");
        cx.simulate_event(FileDropEvent::Entered {
            position: pane.center(),
            paths: ExternalPaths(vec![folder].into()),
        });
        cx.simulate_event(FileDropEvent::Submit {
            position: pane.center(),
        });

        // The screen's text drops trailing blanks; the space after the path
        // is covered in `gentle_core::terminal_drop`.
        let typed = r"/tmp/My\ Folder\ \(1\)";
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(typed) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(typed),
            "not typed at the prompt: {screen:?}"
        );
    }

    /// Pasting an image into a remote (relay) pane does nothing: it writes
    /// no local temp file, sends no local path over the relay, and tells the
    /// user why with a short notice.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn pasting_an_image_on_a_remote_pane_is_skipped(cx: &mut gpui::TestAppContext) {
        use std::io::Read as _;
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{
            AppContext as _, ClipboardEntry, ClipboardItem, Focusable as _, Image, ImageFormat,
        };
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        cx.update(|window, cx| {
            window.activate_window();
            view.focus_handle(cx).focus(window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image::from_bytes(
                    ImageFormat::Png,
                    png_bytes(2),
                ))],
            });
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (temp_count, pasted_count) = view.read_with(cx, |view, _| {
            (view.temp_images.0.len(), view.pasted.borrow().len())
        });
        assert_eq!(temp_count, 0, "remote paste must not create temp PNGs");
        assert_eq!(
            pasted_count, 0,
            "remote paste must not record pasted images"
        );
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("gentle-shell-image"),
            "remote paste must not send local paths over the relay: {sent:?}"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "remote image paste must show a short notice explaining why it was skipped"
        );
    }

    /// An image-only paste on a remote (relay) pane is refused before ⌘V is
    /// handed to a full-screen program as Ctrl+V: nothing reaches the relay,
    /// no PNG is written, and a short notice tells the user why.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn pasting_an_image_on_a_remote_pane_in_a_full_screen_program_is_skipped(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use base64::Engine as _;
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{
            AppContext as _, ClipboardEntry, ClipboardItem, Focusable as _, Image, ImageFormat,
        };
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        // The remote program takes the alternate screen.
        let alt_screen = base64::engine::general_purpose::STANDARD.encode(b"\x1b[?1049h");
        writeln!(
            peer,
            "{}",
            serde_json::json!({
                "type": "terminal_output", "terminal": "shell", "data": alt_screen
            })
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if view.read_with(cx, |view, _| view.modes().contains(super::Mode::ALT_SCREEN)) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the remote program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let before = view.read_with(cx, |view, _| view.temp_images.0.len());
        cx.update(|window, cx| {
            window.activate_window();
            view.focus_handle(cx).focus(window, cx);
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image::from_bytes(
                    ImageFormat::Png,
                    png_bytes(2),
                ))],
            });
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("gentle-shell-image"),
            "a relay pane must not forward Ctrl+V or a local path for an image: {sent:?}"
        );
        assert_eq!(
            view.read_with(cx, |view, _| view.temp_images.0.len()),
            before,
            "a refused image paste writes no PNG"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "a refused image paste must show a short notice explaining why"
        );
    }

    /// Windows' Ctrl+V action reads the screen when the key is pressed: with
    /// text on the clipboard, a full-screen program holding the alternate
    /// screen gets ^V and not the text, and once it leaves that screen the
    /// same key pastes the text at the prompt.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn ctrl_v_sends_ctrl_v_to_a_full_screen_program_and_pastes_at_the_prompt(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use base64::Engine as _;
        use gpui_kit::{AppContext as _, ClipboardItem, Focusable as _};
        use pi_rpc::remote::{Connection, Stream};

        /// The remote program writes `output`; waits until the pane's
        /// alternate screen is `alt_screen`.
        fn program_writes(
            output: &[u8],
            alt_screen: bool,
            peer: &mut TcpStream,
            view: &gpui_kit::Entity<super::TerminalView>,
            cx: &mut VisualTestContext,
        ) {
            let data = base64::engine::general_purpose::STANDARD.encode(output);
            writeln!(
                peer,
                "{}",
                serde_json::json!({
                    "type": "terminal_output", "terminal": "shell", "data": data
                })
            )
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                cx.run_until_parked();
                if view.read_with(cx, |view, _| view.modes().contains(super::Mode::ALT_SCREEN))
                    == alt_screen
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "the remote program never switched to alternate screen = {alt_screen}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// Presses Windows' Ctrl+V and returns the terminal input the relay
        /// received for it, decoded.
        fn press_ctrl_v(
            peer: &mut TcpStream,
            view: &gpui_kit::Entity<super::TerminalView>,
            cx: &mut VisualTestContext,
        ) -> Vec<u8> {
            cx.update(|window, cx| {
                window.activate_window();
                view.focus_handle(cx).focus(window, cx);
                window.dispatch_action(Box::new(super::keys::PasteOrCtrlV), cx);
            });
            let deadline = Instant::now() + Duration::from_millis(300);
            let mut received = Vec::new();
            let mut buf = [0u8; 256];
            while Instant::now() < deadline {
                cx.run_until_parked();
                while let Ok(n) = peer.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    received.extend_from_slice(&buf[..n]);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            String::from_utf8_lossy(&received)
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter(|message| message["type"].as_str() == Some("terminal_input"))
                .filter_map(|message| {
                    base64::engine::general_purpose::STANDARD
                        .decode(message["data"].as_str()?)
                        .ok()
                })
                .flatten()
                .collect()
        }

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("hello".into())));

        // The remote program takes the alternate screen.
        program_writes(b"\x1b[?1049h", true, &mut peer, &view, cx);
        assert_eq!(
            press_ctrl_v(&mut peer, &view, cx),
            super::keys::CTRL_V,
            "a full-screen program gets ^V, not the clipboard's text"
        );

        // It leaves it: the shell prompt again.
        program_writes(b"\x1b[?1049l", false, &mut peer, &view, cx);
        assert_eq!(
            press_ctrl_v(&mut peer, &view, cx),
            b"hello",
            "at the prompt Ctrl+V pastes the clipboard's text"
        );
    }

    /// Dropping Finder files (`ExternalPaths`) on a remote (relay) pane is
    /// skipped so local host paths are never typed into another machine's
    /// shell, and a short notice tells the user why.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_finder_drop_on_a_remote_pane_is_skipped_with_a_notice(cx: &mut gpui::TestAppContext) {
        use std::io::Read as _;
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{AppContext as _, ExternalPaths, FileDropEvent};
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.run_until_parked();
        let pane = cx
            .debug_bounds("terminal-input")
            .expect("the pane is drawn");
        let local_file = std::path::PathBuf::from("/tmp/My Local File.txt");
        cx.simulate_event(FileDropEvent::Entered {
            position: pane.center(),
            paths: ExternalPaths(vec![local_file].into()),
        });
        cx.simulate_event(FileDropEvent::Submit {
            position: pane.center(),
        });

        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("My Local File"),
            "relay Finder drop must not send local host paths over the relay: {sent:?}"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "relay Finder drop must show a short notice explaining why it was skipped"
        );
    }

    /// Finder drops (`ExternalPaths`) on a WSL backend pane translate host
    /// paths through `backend::there` before escaping them for the shell.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_finder_drop_on_a_wsl_backend_pane_translates_the_path(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::{ExternalPaths, FileDropEvent};
        use rio_vt::crosswords::pos::{Column, Line, Pos};

        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let argv = vec!["/bin/sh".into(), "-c".into(), "exec cat".into()];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        view.update(&mut cx, |view, _| {
            view.cwd = Some(std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me"));
        });
        cx.run_until_parked();
        let pane = cx
            .debug_bounds("terminal-input")
            .expect("the pane is drawn");
        let host_file = std::path::PathBuf::from(r"C:\Users\me\My Report.pdf");
        cx.simulate_event(FileDropEvent::Entered {
            position: pane.center(),
            paths: ExternalPaths(vec![host_file].into()),
        });
        cx.simulate_event(FileDropEvent::Submit {
            position: pane.center(),
        });

        let typed = r"/mnt/c/Users/me/My\ Report.pdf";
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(typed) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(typed),
            "WSL backend path not translated: {screen:?}"
        );
    }

    /// The hitbox of a pasted image follows the text the pane typed: the
    /// path quoted for the shell (the temp folder may have a space), not the
    /// raw path, which is nowhere on the screen.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_hitbox_of_a_pasted_image_matches_its_quoted_path(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use rio_vt::crosswords::pos::{Column, Line, Pos};

        // `cat` keeps the line unsent, so the terminal's echo is all it shows.
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.images_saved(
                    saved_image("/tmp/with space/gentle-shell-image-1.png"),
                    window,
                    cx,
                )
            })
        });
        let raw = "/tmp/with space/gentle-shell-image-1.png";
        let quoted = "'/tmp/with space/gentle-shell-image-1.png'";
        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(quoted) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(quoted),
            "the quoted path was not typed: {screen:?}"
        );
        let widths = view.read_with(&cx, |view, _| {
            let width_of = |pasted: &[PastedImage]| {
                build_frame(
                    &mut view.term.lock(),
                    &mut ImageStore::default(),
                    &mut Paths {
                        pasted: PastedPaths::new(pasted, &mut PathSpans::default()),
                        links: &mut Links::default(),
                    },
                    Pointer::default(),
                    point(px(0.), px(0.)),
                    cell(true),
                    true,
                )
                .path_bounds
                .first()
                .map(|(bounds, _)| bounds.size.width)
            };
            (width_of(&view.pasted.borrow()), width_of(&[pasted(raw)]))
        });
        let cell_width = cell(true).size.width;
        assert_eq!(
            widths.0,
            Some(cell_width * quoted.chars().count() as f32),
            "the hitbox runs over the quoted path, quotes included"
        );
        assert_eq!(
            widths.1,
            Some(cell_width * raw.chars().count() as f32),
            "the raw path's hitbox would stop short of what was typed"
        );
    }

    /// A pasted image that could not be saved tells the user with a short
    /// notice, types nothing and keeps no image.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_image_that_could_not_be_saved_tells_the_user(cx: &mut gpui::TestAppContext) {
        use gpui_kit::component::WindowExt as _;

        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let view = cx
                .new(|cx| super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx));
            built = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        });
        let view = built.expect("the terminal was built");
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.images_saved(
                    super::SavedImages {
                        saved: Vec::new(),
                        failed: 1,
                    },
                    window,
                    cx,
                )
            })
        });
        let (kept, pasted) = view.read_with(cx, |view, _| {
            (view.temp_images.0.len(), view.pasted.borrow().len())
        });
        assert_eq!((kept, pasted), (0, 0), "a failed save keeps nothing");
        assert_eq!(
            cx.update(|window, cx| window.notifications(cx).len()),
            1,
            "a failed save must show a short notice"
        );
        let screen = view.read_with(cx, |view, _| {
            let term = view.term.lock();
            let end = rio_vt::crosswords::pos::Pos::new(
                rio_vt::crosswords::pos::Line(term.screen_lines() as i32 - 1),
                rio_vt::crosswords::pos::Column(term.columns() - 1),
            );
            term.bounds_to_string(
                rio_vt::crosswords::pos::Pos::new(
                    rio_vt::crosswords::pos::Line(0),
                    rio_vt::crosswords::pos::Column(0),
                ),
                end,
            )
        });
        assert!(
            !screen.contains("gentle-shell-image"),
            "a failed save types no path: {screen:?}"
        );
    }

    /// A paste's save that kept one image, a 2 x 2 picture at `path`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn saved_image(path: &str) -> super::SavedImages {
        super::SavedImages {
            saved: vec![super::paste::SavedImage {
                path: super::paste::TempPng(path.into()),
                image: DecodedImage {
                    image: render_image(2, 2, &[0; 16]).unwrap(),
                    width: 2,
                    height: 2,
                },
            }],
            failed: 0,
        }
    }

    /// The pasted pictures are bounded to the newest: a pane pasted more
    /// images than it keeps drops the first from its list.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_pasted_pictures_are_bounded_to_the_newest(cx: &mut gpui::TestAppContext) {
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        let total = super::paste::MAX_PASTED_IMAGES + 5;
        for n in 0..total {
            let saved = saved_image(&format!("/tmp/gentle-shell-image-{n}.png"));
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.images_saved(saved, window, cx))
            });
        }
        let paths: Vec<String> = view.read_with(&cx, |view, _| {
            view.pasted
                .borrow()
                .iter()
                .map(|image| image.path.clone())
                .collect()
        });
        let newest: Vec<String> = (total - super::paste::MAX_PASTED_IMAGES..total)
            .map(|n| format!("/tmp/gentle-shell-image-{n}.png"))
            .collect();
        assert_eq!(paths, newest, "only the newest pictures stay");
    }

    /// A pasted picture is converted off the UI thread, with its save: the
    /// pane keeps nothing of it until the background task ran.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_picture_is_kept_once_the_background_save_ran(cx: &mut gpui::TestAppContext) {
        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.paste_images(vec![png_bytes(2)], window, cx)
            })
        });
        let kept = view.read_with(&cx, |view, _| {
            (view.pasted.borrow().len(), view.temp_images.0.len())
        });
        assert_eq!(kept, (0, 0), "saved and converted on the UI thread");
        cx.run_until_parked();
        let kept = view.read_with(&cx, |view, _| {
            (view.pasted.borrow().len(), view.temp_images.0.len())
        });
        assert_eq!(kept, (1, 1), "kept once the background task ran");
    }

    /// The hover follows the paths when they move under a pointer that
    /// didn't: the shell's output scrolls the path off the pane, and none is
    /// hovered any more.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_hover_follows_a_path_that_moved_under_a_still_pointer(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        let shell = || {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), "exec cat".to_string()],
            )
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), shell, window, cx)
        });
        cx.run_until_parked();
        let saved = saved_image("/tmp/gentle-shell-image-1.png");
        cx.update(|window, cx| view.update(cx, |view, cx| view.images_saved(saved, window, cx)));
        let on_screen = |cx: &gpui::VisualTestContext| {
            view.read_with(cx, |view, _| !view.path_bounds.borrow().is_empty())
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !on_screen(&cx) && Instant::now() < deadline {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(on_screen(&cx), "the path never reached the pane");
        let over = view.read_with(&cx, |view, _| view.path_bounds.borrow()[0].0.center());
        cx.simulate_mouse_move(over, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(
            view.read_with(&cx, |view, _| view.hovered.borrow().is_some()),
            "the pointer rests on the path"
        );
        // A line for each of the pane's rows, and two more: `cat` writes
        // each back, and the path's line scrolls off the top.
        let lines = view.read_with(&cx, |view, _| view.term.lock().screen_lines());
        for _ in 0..lines + 2 {
            cx.update(|_, cx| view.update(cx, |view, cx| view.shell_key(b"\n", cx)));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while on_screen(&cx) && Instant::now() < deadline {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!on_screen(&cx), "the path never scrolled off");
        assert!(
            view.read_with(&cx, |view, _| view.hovered.borrow().is_none()),
            "a path that moved out from under the pointer is still hovered"
        );
    }

    /// A pane over cat, which writes each key back and shows no prompt,
    /// so a line is where the test put it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn cat_view(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui_kit::Entity<super::TerminalView>,
        gpui_kit::VisualTestContext,
        std::rc::Rc<std::cell::Cell<usize>>,
        gpui_kit::Subscription,
    ) {
        told_view(cx, |window, cx| {
            super::TerminalView::with_shell(
                std::env::temp_dir(),
                || {
                    (
                        "/bin/sh".to_string(),
                        vec!["-c".to_string(), "exec cat".to_string()],
                    )
                },
                window,
                cx,
            )
        })
    }

    /// Runs frames until ready says so, for up to five seconds; whether it
    /// got there. The test clock moves a stream frame each time: output
    /// that came within one of the last repaint waits for a timer, which
    /// only the test clock fires.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wait_until(
        cx: &mut gpui::VisualTestContext,
        ready: impl Fn(&gpui::VisualTestContext) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !ready(cx) && std::time::Instant::now() < deadline {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(33));
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ready(cx)
    }

    /// A picture a pane lets go of over its bound has its texture freed as
    /// the engine's dropped images are: it is on the list the next repaint
    /// frees, and not among the kept ones; every PNG stays for the shell.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_picture_over_the_bound_has_its_texture_freed(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let bound = super::paste::MAX_PASTED_IMAGES;
        let mut textures = Vec::new();
        for n in 0..bound + 5 {
            let saved = saved_image(&format!("/tmp/gentle-shell-image-{n}.png"));
            textures.push(saved.saved[0].image.image.clone());
            let freed = cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.images_saved(saved, window, cx);
                    // Read before any frame is built, as the next repaint does.
                    view.images.borrow().dropped.clone()
                })
            });
            let gone = n >= bound;
            assert_eq!(
                freed.len(),
                usize::from(gone),
                "picture {n}: only it goes, and only once the bound is past"
            );
            if gone {
                assert!(
                    freed
                        .iter()
                        .any(|image| std::sync::Arc::ptr_eq(image, &textures[n - bound])),
                    "picture {}: the oldest picture's texture is the one to free",
                    n - bound
                );
            }
        }
        let (kept, pngs) = view.read_with(&cx, |view, _| {
            let kept: Vec<_> = view
                .pasted
                .borrow()
                .iter()
                .map(|image| image.image.image.clone())
                .collect();
            (kept, view.temp_images.0.len())
        });
        assert_eq!(pngs, bound + 5, "every PNG stays for the shell");
        assert_eq!(kept, textures[5..], "only the newest pictures are kept");
    }

    /// An engine image's arrival can let the oldest pasted picture go, and
    /// that eviction is pending until a frame. A save in between counts
    /// only the pictures that remain: the count stays full, the picture
    /// the engine let go of is the only one to go, and the new one stays.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_save_after_an_engine_eviction_keeps_the_count_full(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let bound = super::paste::MAX_PASTED_IMAGES;
        let mut textures = Vec::new();
        for n in 0..bound {
            let saved = saved_image(&format!("/tmp/gentle-shell-image-full-{n}.png"));
            textures.push(saved.saved[0].image.image.clone());
            cx.update(|window, cx| {
                view.update(cx, |view, cx| view.images_saved(saved, window, cx))
            });
        }
        let (kept, freed, newest) = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                // What `ImageStore::keep` leaves when the budget makes the
                // oldest pasted picture go: its eviction waits for the next
                // frame.
                view.images.borrow_mut().pasted_evicted = 1;
                let saved = saved_image("/tmp/gentle-shell-image-new.png");
                let newest = saved.saved[0].image.image.clone();
                view.images_saved(saved, window, cx);
                let kept: Vec<_> = view
                    .pasted
                    .borrow()
                    .iter()
                    .map(|image| image.image.image.clone())
                    .collect();
                let freed = view.images.borrow().dropped.clone();
                (kept, freed, newest)
            })
        });
        assert_eq!(kept.len(), bound, "the count stays full");
        assert_eq!(kept.last(), Some(&newest), "the new picture stays");
        assert_eq!(
            kept[..bound - 1],
            textures[1..],
            "only the picture the engine let go of is gone"
        );
        assert!(
            freed
                .iter()
                .all(|image| std::sync::Arc::ptr_eq(image, &textures[0])),
            "only its texture is freed"
        );
    }

    /// Where the frames paint the path of the pasted image image, once it
    /// is there.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wait_for_path(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        image: usize,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        cx.run_until_parked();
        let shown = wait_until(cx, |cx| path_of(view, cx, image).is_some());
        assert!(shown, "the path of image {image} never reached the pane");
        path_of(view, cx, image).unwrap()
    }

    /// Where the frames paint the path of the pasted image image, if they
    /// do.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn path_of(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui::VisualTestContext,
        image: usize,
    ) -> Option<gpui_kit::Bounds<gpui_kit::Pixels>> {
        view.read_with(cx, |view, _| {
            view.path_bounds
                .borrow()
                .iter()
                .find(|(_, of)| *of == image)
                .map(|(bounds, _)| *bounds)
        })
    }

    /// Whether a pasted path is under the pointer.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn hovered(view: &gpui_kit::Entity<super::TerminalView>, cx: &gpui::VisualTestContext) -> bool {
        view.read_with(cx, |view, _| view.hovered.borrow().is_some())
    }

    /// Types `bytes` at the shell and lets the frames that follow settle.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn type_in(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        bytes: &[u8],
    ) {
        cx.update(|_, cx| view.update(cx, |view, cx| view.shell_key(bytes, cx)));
        cx.run_until_parked();
    }

    /// Moves the screen `rows` lines down, the cursor to the line's start,
    /// as output would, without the shell: `cat` writes each typed line
    /// back at its own pace, which would scroll the screen after the test
    /// measured it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn feed_rows(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        rows: usize,
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                Processor::default()
                    .advance(&mut *view.term.lock(), "\r\n".repeat(rows).as_bytes());
                cx.notify();
            })
        });
        cx.run_until_parked();
    }

    /// The pointer's place follows a selection drag: dragged from a path to
    /// an empty place, a path that appears later is looked for where the
    /// drag ended, not where it began.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_pointer_follows_a_selection_drag(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let first = "/tmp/gentle-shell-image-1.png";
        let second = "/tmp/gentle-shell-image-2.png";
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.pasted
                    .borrow_mut()
                    .extend([pasted(first), pasted(second)]);
            })
        });
        // The first path on the last row, with room to its right.
        let lines = view.read_with(&cx, |view, _| view.term.lock().screen_lines());
        feed_rows(&view, &mut cx, lines + 2);
        type_in(&view, &mut cx, first.as_bytes());
        let first_path = wait_for_path(&view, &mut cx, 0);
        let (columns, cell) = view.read_with(&cx, |view, _| {
            let geometry = view.geometry.borrow();
            (geometry.columns, geometry.cell)
        });
        assert!(
            columns > 80,
            "room for both paths on one row: {columns} columns"
        );
        let from = first_path.center();
        // The middle of the gap the second path is typed after.
        let to = gpui_kit::point(
            first_path.origin.x
                + first_path.size.width
                + cell.width * (first.len() as f32 + 2.) / 2.,
            from.y,
        );
        cx.simulate_mouse_move(from, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(hovered(&view, &cx), "the pointer rests on the path");
        cx.simulate_mouse_down(
            from,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        cx.simulate_mouse_move(
            to,
            Some(gpui_kit::MouseButton::Left),
            gpui_kit::Modifiers::none(),
        );
        cx.run_until_parked();
        cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        // The second path is typed after the first, on the same row: the
        // paths moved, and none is where the drag ended.
        let spaces = vec![b' '; first.len() + 2];
        type_in(
            &view,
            &mut cx,
            &[spaces.as_slice(), second.as_bytes()].concat(),
        );
        let second_path = wait_for_path(&view, &mut cx, 1);
        assert!(
            second_path.origin.x > to.x,
            "the second path starts right of where the drag ended: {second_path:?} vs {to:?}"
        );
        assert!(
            !hovered(&view, &cx),
            "the drag ended over an empty place: no path is under the pointer"
        );
    }

    /// The pointer leaving the pane forgets where it was, whether or not a
    /// path was hovered: one that moves under that place later shows no
    /// preview.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pointer_that_left_with_nothing_hovered_is_forgotten(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, _, _subscription) = cat_view(cx);
        cx.run_until_parked();
        let path = "/tmp/gentle-shell-image-1.png";
        let saved = |path: &str| saved_image(path);
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.images_saved(saved(path), window, cx))
        });
        // The path scrolls off the top: the pointer rests on the last
        // row, where nothing is.
        let first = wait_for_path(&view, &mut cx, 0);
        let lines = view.read_with(&cx, |view, _| view.term.lock().screen_lines());
        feed_rows(&view, &mut cx, lines + 2);
        assert!(wait_until(&mut cx, |cx| path_of(&view, cx, 0).is_none()));
        let last_row = gpui_kit::point(
            first.origin.x + px(1.),
            first.origin.y + first.size.height * (lines as f32 - 0.5),
        );
        cx.simulate_mouse_move(last_row, None, gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert!(!hovered(&view, &cx), "nothing is under the pointer");
        cx.update(|window, cx| view.update(cx, |view, cx| view.on_hover(&false, window, cx)));
        cx.run_until_parked();
        // Pasted again, the path is typed on that last row.
        cx.update(|window, cx| {
            view.update(cx, |view, cx| view.images_saved(saved(path), window, cx))
        });
        assert!(
            wait_for_path(&view, &mut cx, 0).contains(&last_row),
            "the path never reached the row the pointer had rested on"
        );
        assert!(
            !hovered(&view, &cx),
            "the pointer left the pane: its old place shows no preview"
        );
    }

    /// An image the engine decoded is converted off the UI thread: the
    /// store takes it only once the background task ran, never while the
    /// pane handled the engine's update.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn an_image_the_engine_decoded_is_converted_off_the_ui_thread(cx: &mut gpui::TestAppContext) {
        let (_term, events) = term_with_events(&kitty_image(7, 2, 2));
        let queues = loop {
            match events.try_recv() {
                Ok(RioEvent::UpdateGraphics { queues, .. }) => break queues,
                Ok(_) => continue,
                Err(_) => panic!("the engine reported no image"),
            }
        };
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(std::env::temp_dir(), silent_shell, window, cx)
        });
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.on_term_event(
                    RioEvent::UpdateGraphics {
                        route_id: 0,
                        queues,
                    },
                    cx,
                )
            })
        });
        let before = view.read_with(&cx, |view, _| view.images.borrow().images.len());
        assert_eq!(before, 0, "converted on the UI thread");
        cx.run_until_parked();
        let after = view.read_with(&cx, |view, _| view.images.borrow().images.len());
        assert_eq!(after, 1, "converted once the background task ran");
    }

    /// A pasted image saved for a WSL backend pane translates its path for
    /// the shell and hover card while keeping the host path for cleanup.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_pasted_image_on_a_wsl_backend_pane_translates_its_path_and_keeps_host_cleanup(
        cx: &mut gpui::TestAppContext,
    ) {
        use std::time::{Duration, Instant};

        use rio_vt::crosswords::pos::{Column, Line, Pos};

        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let argv = vec!["/bin/sh".into(), "-c".into(), "exec cat".into()];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        let host_path = r"C:\Temp\gentle-shell-image-1.png";
        let wsl_path = "/mnt/c/Temp/gentle-shell-image-1.png";
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.cwd = Some(std::path::PathBuf::from(r"\\wsl.localhost\Ubuntu\home\me"));
                view.images_saved(saved_image(host_path), window, cx)
            })
        });
        let (tracked, hovered) = view.read_with(&cx, |view, _| {
            (
                view.temp_images
                    .0
                    .iter()
                    .map(|png| png.0.clone())
                    .collect::<Vec<_>>(),
                view.pasted
                    .borrow()
                    .iter()
                    .map(|img| img.path.clone())
                    .collect::<Vec<_>>(),
            )
        });
        assert_eq!(tracked, vec![std::path::PathBuf::from(host_path)]);
        assert_eq!(hovered, vec![wsl_path.to_string()]);

        let deadline = Instant::now() + Duration::from_secs(5);
        let screen = loop {
            cx.run_until_parked();
            let screen = cx.update(|_, cx| {
                let term = view.read(cx).term.clone();
                let term = term.lock();
                let end = Pos::new(
                    Line(term.screen_lines() as i32 - 1),
                    Column(term.columns() - 1),
                );
                term.bounds_to_string(Pos::new(Line(0), Column(0)), end)
            });
            if screen.contains(wsl_path) || Instant::now() > deadline {
                break screen;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(
            screen.contains(wsl_path),
            "WSL pasted image path not typed: {screen:?}"
        );
    }

    // ── A row dragged from the Files panel onto a pane ───────────────────

    /// A row a test drags from the Files panel, beside the pane it drops on.
    struct DropHost {
        terminal: gpui_kit::Entity<super::TerminalView>,
        files: Vec<FileDrag>,
    }

    const ROW_0: &str = "gs-test-file-row-0";
    const ROW_1: &str = "gs-test-file-row-1";

    impl Render for DropHost {
        fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .children(
                    self.files.iter().enumerate().map(|(i, drag)| {
                        drag_row(if i == 0 { ROW_0 } else { ROW_1 }, drag.clone())
                    }),
                )
                .child(div().flex_1().h_full().child(self.terminal.clone()))
        }
    }

    /// A row that drags `drag`, as the Files panel's rows do.
    fn drag_row(selector: &'static str, drag: FileDrag) -> impl IntoElement {
        div()
            .id(selector)
            .debug_selector(move || selector.into())
            .w(px(120.))
            .h(px(24.))
            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
    }

    /// A window with Files-panel rows to drag and the pane they drop on,
    /// built by `make`.
    fn drop_window(
        cx: &mut gpui::TestAppContext,
        files: Vec<FileDrag>,
        make: impl FnOnce(
            &mut Window,
            &mut gpui_kit::Context<super::TerminalView>,
        ) -> super::TerminalView,
    ) -> (gpui_kit::Entity<DropHost>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let mut built = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let terminal = cx.new(|cx| make(&mut *window, cx));
            let host = cx.new(|_| DropHost { terminal, files });
            built = Some(host.clone());
            gpui_kit::base::Root::new(host, window, cx)
        });
        (built.expect("the drop host was built"), cx)
    }

    fn bounds(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        cx.run_until_parked();
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
    }

    /// Drag the row drawn as `from` onto the middle of the pane, in steps,
    /// as a hand would, and let go there.
    fn drag_file_row(cx: &mut VisualTestContext, from: &'static str) {
        let start = bounds(cx, from).center();
        let to = bounds(cx, "terminal-input").center();
        cx.simulate_mouse_down(
            start,
            gpui_kit::MouseButton::Left,
            gpui_kit::Modifiers::none(),
        );
        for step in 1..=6 {
            let t = step as f32 / 6.;
            let at = point(
                start.x + (to.x - start.x) * t,
                start.y + (to.y - start.y) * t,
            );
            cx.simulate_mouse_move(
                at,
                Some(gpui_kit::MouseButton::Left),
                gpui_kit::Modifiers::none(),
            );
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
        cx.run_until_parked();
    }

    /// A shell that only waits, so the pane's own shell neither writes nor
    /// exits while the test reads the bytes the pane hands its PTY. It waits
    /// on its input, so it exits as soon as the PTY closes: a reader thread
    /// that outlives its test wakes the next test's scheduler.
    #[cfg(unix)]
    fn waiting_shell() -> (String, Vec<String>) {
        (
            "/bin/sh".to_string(),
            vec![
                "-c".to_string(),
                "while read -r line; do :; done".to_string(),
            ],
        )
    }

    #[cfg(windows)]
    fn waiting_shell() -> (String, Vec<String>) {
        (
            "cmd.exe".to_string(),
            vec![
                "/d".to_string(),
                "/c".to_string(),
                "ping -n 31 127.0.0.1 >nul".to_string(),
            ],
        )
    }

    fn waiting_argv() -> Vec<String> {
        let (program, args) = waiting_shell();
        std::iter::once(program).chain(args).collect()
    }

    /// A pane beside a Files-panel row, its PTY replaced by a channel the
    /// test reads: the exact bytes the pane types. `backend` is the pane's
    /// backend argv (`None`: this computer's own shell, cmd on Windows).
    fn captured_pane(
        cx: &mut gpui::TestAppContext,
        backend: Option<Vec<String>>,
        files: Vec<FileDrag>,
    ) -> (
        gpui_kit::Entity<DropHost>,
        &mut VisualTestContext,
        channel::Receiver<rio_vt::event::Msg>,
    ) {
        let (tx, rx) = channel::channel::<rio_vt::event::Msg>();
        let (host, cx) = drop_window(cx, files, move |window, cx| {
            let mut view = super::TerminalView::build(
                super::Launch::Pty(std::env::temp_dir(), backend, waiting_shell),
                window,
                cx,
            );
            // Stop the real shell the pane started; the test reads what the
            // pane hands its PTY instead.
            if let Some(real) = view.pty.take() {
                let _ = real.send(rio_vt::event::Msg::Shutdown);
            }
            view.pty = Some(tx);
            // No backend translation: the path is typed as this computer
            // spells it, on every platform.
            view.cwd = None;
            view
        });
        (host, cx, rx)
    }

    /// Every byte the pane typed into its PTY.
    pub(super) fn typed_bytes(rx: &channel::Receiver<rio_vt::event::Msg>) -> Vec<u8> {
        let mut typed = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let rio_vt::event::Msg::Input(bytes) = msg {
                typed.extend_from_slice(&bytes);
            }
        }
        typed
    }

    /// A row dragged from the Files panel onto a local pane types its path
    /// at the prompt followed by one space, so the next dropped row does not
    /// glue onto it: plain and with a space, on every shell.
    #[gpui::test]
    fn a_file_row_dropped_on_a_local_pane_types_its_path_and_a_space(
        cx: &mut gpui::TestAppContext,
    ) {
        let (plain, spaced, expected_plain, expected_spaced) = if cfg!(windows) {
            (
                std::path::PathBuf::from(r"C:\notes.txt"),
                std::path::PathBuf::from(r"C:\my report.pdf"),
                r"C:\notes.txt ",
                r#""C:\my report.pdf" "#,
            )
        } else {
            (
                std::path::PathBuf::from("/tmp/notes.txt"),
                std::path::PathBuf::from("/tmp/my report.pdf"),
                r"/tmp/notes.txt ",
                r"/tmp/my\ report.pdf ",
            )
        };
        let (_host, cx, rx) = captured_pane(
            cx,
            None,
            vec![
                FileDrag::new(plain, "notes.txt", false),
                FileDrag::new(spaced, "my report.pdf", false),
            ],
        );

        drag_file_row(cx, ROW_0);
        assert_eq!(
            String::from_utf8_lossy(&typed_bytes(&rx)),
            expected_plain,
            "a plain name must be typed with its trailing space"
        );

        drag_file_row(cx, ROW_1);
        assert_eq!(
            String::from_utf8_lossy(&typed_bytes(&rx)),
            expected_spaced,
            "a name with a space must be quoted and typed with its trailing space"
        );
    }

    /// A name with a line end is typed as `$'...'` on a POSIX shell so the
    /// line end never reaches it: the rest of the name cannot run as a
    /// command. A WSL, SSH or remote pane gets this on Windows too.
    #[gpui::test]
    fn a_file_row_with_a_control_character_dropped_on_a_posix_pane_is_ansi_c_quoted(
        cx: &mut gpui::TestAppContext,
    ) {
        let (path, expected) = if cfg!(windows) {
            (
                std::path::PathBuf::from("C:\\tmp\\line\nbreak.txt"),
                "$'C:\\\\tmp\\\\line\\nbreak.txt' ",
            )
        } else {
            (
                std::path::PathBuf::from("/tmp/line\nbreak.txt"),
                "$'/tmp/line\\nbreak.txt' ",
            )
        };
        let (_host, cx, rx) = captured_pane(
            cx,
            Some(waiting_argv()),
            vec![FileDrag::new(path, "line\nbreak.txt", false)],
        );

        drag_file_row(cx, ROW_0);
        let typed = typed_bytes(&rx);
        assert_eq!(
            String::from_utf8_lossy(&typed),
            expected,
            "a line end in the name must be ANSI-C quoted, not typed raw"
        );
        assert!(
            typed.iter().all(|byte| !byte.is_ascii_control()),
            "a raw control byte reached the PTY: {typed:?}"
        );
    }

    /// A row dragged from the Files panel onto a remote (relay) pane is
    /// skipped like Finder's files: no local path is typed into another
    /// machine's shell, and a short notice explains why.
    #[gpui::test]
    fn a_file_row_dropped_on_a_remote_pane_is_skipped_with_a_notice(cx: &mut gpui::TestAppContext) {
        use std::io::Read as _;
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use gpui_kit::component::WindowExt as _;
        use pi_rpc::remote::{Connection, Stream};

        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_nonblocking(true).unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (_host, cx) = drop_window(
            cx,
            vec![FileDrag::new(
                std::path::PathBuf::from("/tmp/My Local File.txt"),
                "My Local File.txt",
                false,
            )],
            move |window, cx| {
                let terminal =
                    crate::features::remote::RelayTerminal::for_test(connection, "shell");
                super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
            },
        );

        drag_file_row(cx, ROW_0);
        let deadline = Instant::now() + Duration::from_millis(300);
        let mut received = Vec::new();
        let mut buf = [0u8; 256];
        while Instant::now() < deadline {
            cx.run_until_parked();
            while let Ok(n) = peer.read(&mut buf) {
                if n == 0 {
                    break;
                }
                received.extend_from_slice(&buf[..n]);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let sent = String::from_utf8_lossy(&received);
        assert!(
            !sent.contains("terminal_input") && !sent.contains("My Local File"),
            "relay drop must not send local host paths over the relay: {sent:?}"
        );
        let notices = cx.update(|window, cx| window.notifications(cx).len());
        assert_eq!(
            notices, 1,
            "relay drop must show a short notice explaining why it was skipped"
        );
    }

    /// Neither a backend's shell nor another machine's tells it wrote:
    /// their folders aren't this computer's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn only_a_shell_of_this_computer_tells_it_wrote(cx: &mut gpui::TestAppContext) {
        use std::net::{TcpListener, TcpStream};
        use std::time::Duration;

        use pi_rpc::remote::{Connection, Stream};

        let (backend, mut backend_cx, backend_told, _backend) = told_view(cx, |window, cx| {
            let argv = vec!["/bin/sh".into(), "-c".into(), "exec sleep 30".into()];
            let launch = super::Launch::Pty(std::env::temp_dir(), Some(argv), super::login_shell);
            super::TerminalView::build(launch, window, cx)
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_peer, _) = listener.accept().unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (relay, mut relay_cx, relay_told, _relay) = told_view(cx, |window, cx| {
            let terminal = crate::features::remote::RelayTerminal::for_test(connection, "shell");
            super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
        });
        for _ in 0..3 {
            wake(&backend, &mut backend_cx);
            wake(&relay, &mut relay_cx);
        }
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!((backend_told.get(), relay_told.get()), (0, 0));
    }

    /// A shell of this computer that moved while writing nothing is read
    /// again when its pane gains focus, not before.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_local_shells_folder_is_read_again_on_focus(cx: &mut gpui::TestAppContext) {
        use std::time::{Duration, Instant};

        use gpui_kit::Focusable as _;

        let dir = std::env::temp_dir().join(format!(
            "gentle-shell-focus-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let opened = dir.clone();
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let shell = || {
                let script = "cd moved && exec sleep 30";
                ("/bin/sh".to_string(), vec!["-c".to_string(), script.into()])
            };
            super::TerminalView::with_shell(opened, shell, window, cx)
        });
        let expected = moved.canonicalize().unwrap();
        let pid = view.read_with(&cx, |view, _| view.shell.unwrap());
        let deadline = Instant::now() + Duration::from_secs(10);
        while pi_rpc::process_cwd(pid).as_ref() != Some(&expected) {
            assert!(Instant::now() < deadline, "the shell never moved");
            std::thread::sleep(Duration::from_millis(20));
        }
        cx.run_until_parked();
        let before = view.read_with(&cx, |view, _| view.shell_cwd());
        cx.update(|window, cx| {
            window.activate_window();
            view.focus_handle(cx).focus(window, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
        cx.run_until_parked();
        let after = view.read_with(&cx, |view, _| view.shell_cwd());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(before, None, "read before it wrote or was focused");
        assert_eq!(after, Some(expected));
    }

    /// The process a PTY of this computer keeps for its shell is the shell
    /// that reads what is typed: a `cd` typed there moves it. A backend's
    /// shell keeps none (its folders are the backend's).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_local_ptys_process_is_the_shell_typed_into() {
        use std::borrow::Cow;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use rio_vt::event::Msg;
        use rio_vt::event::WindowSize;
        use rio_vt::event::sync::FairMutex;

        let dir = std::env::temp_dir().join(format!("gentle-pty-cwd-{}", std::process::id()));
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let size = WindowSize {
            rows: 4,
            cols: 20,
            width: 160,
            height: 64,
        };
        let spawn = |backend: Option<Vec<String>>| {
            let (events, _rx) = async_channel::unbounded();
            let listener = Listener {
                events,
                relay: false,
            };
            let term = Crosswords::new(
                CrosswordsSize::new(20, 4),
                CursorShape::Block,
                listener.clone(),
                WindowId::from(0),
                0,
                0,
            );
            let shell = || ("/bin/sh".to_string(), Vec::new());
            let term = Arc::new(FairMutex::new(term));
            let (sender, idle, pid, master) =
                super::spawn_pty(&dir, term, listener, size, backend, shell).unwrap();
            (sender, idle, pid, master)
        };
        let (local, _, pid, _) = spawn(None);
        let pid = pid.expect("the local shell's process");
        local
            .send(Msg::Input(Cow::Borrowed(b"cd moved\n")))
            .unwrap();
        let expected = moved.canonicalize().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut found = pi_rpc::process_cwd(pid);
        while found.as_ref() != Some(&expected) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            found = pi_rpc::process_cwd(pid);
        }
        let backend = vec!["/bin/sh".into(), "-c".into(), "exec sleep 30".into()];
        let (remote, _, none, no_master) = spawn(Some(backend));
        let _ = local.send(Msg::Shutdown);
        let _ = remote.send(Msg::Shutdown);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(expected));
        assert_eq!(none, None);
        assert!(
            no_master.is_none(),
            "a backend's shell has no master side kept"
        );
    }

    /// A terminal is the user's, even in an app that an agent started: what
    /// they type there doesn't pass for the agent's (`instance::run_by_agent`).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_terminals_commands_are_the_users() {
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use rio_vt::event::WindowSize;
        use rio_vt::event::sync::FairMutex;

        let dir = std::env::temp_dir().join(format!("gentle-pty-user-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (events, _rx) = async_channel::unbounded();
        let listener = Listener {
            events,
            relay: false,
        };
        let term = Crosswords::new(
            CrosswordsSize::new(20, 4),
            CursorShape::Block,
            listener.clone(),
            WindowId::from(0),
            0,
            0,
        );
        let size = WindowSize {
            rows: 4,
            cols: 20,
            width: 160,
            height: 64,
        };
        let shell = || {
            let marker = crate::platform::instance::AGENT_ENV;
            let script = format!("echo \"[${{{marker}-inherited}}]\" > part && mv part marker");
            ("/bin/sh".to_string(), vec!["-c".to_string(), script])
        };
        let term = Arc::new(FairMutex::new(term));
        let _pty = super::spawn_pty(&dir, term, listener, size, None, shell).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut marker = std::fs::read_to_string(dir.join("marker"));
        while marker.is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            marker = std::fs::read_to_string(dir.join("marker"));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(marker.unwrap(), "[]\n");
    }

    /// S14 (orca-hyperlinks T1): the program in the terminal's foreground,
    /// a job of an interactive shell, is told through the PTY's master side,
    /// and its folder is where a relative link is read first; the shell's
    /// own folder stays where it was.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_program_in_the_terminal_foreground_reports_its_folder() {
        use std::borrow::Cow;
        use std::os::fd::AsRawFd as _;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use rio_vt::event::Msg;
        use rio_vt::event::WindowSize;
        use rio_vt::event::sync::FairMutex;

        let dir = std::env::temp_dir().join(format!("gentle-pty-fg-{}", std::process::id()));
        let moved = dir.join("moved");
        std::fs::create_dir_all(&moved).unwrap();
        let size = WindowSize {
            rows: 4,
            cols: 20,
            width: 160,
            height: 64,
        };
        let (events, _rx) = async_channel::unbounded();
        let listener = Listener {
            events,
            relay: false,
        };
        let term = Crosswords::new(
            CrosswordsSize::new(20, 4),
            CursorShape::Block,
            listener.clone(),
            WindowId::from(0),
            0,
            0,
        );
        // An interactive shell gives its jobs a process group of their own.
        // S25 (PR #1310): no startup file of the developer's moves it.
        let term = Arc::new(FairMutex::new(term));
        let (local, _, pid, master) = super::spawn_pty(&dir, term, listener, size, None, || {
            (
                "/bin/bash".to_string(),
                vec![
                    "--noprofile".to_string(),
                    "--norc".to_string(),
                    "-i".to_string(),
                ],
            )
        })
        .unwrap();
        let pid = pid.expect("the local shell's process");
        let master = master.expect("the local PTY's master side");
        local
            .send(Msg::Input(Cow::Borrowed(b"(cd moved && exec sleep 30)\n")))
            .unwrap();
        let expected = moved.canonicalize().unwrap();
        let start = dir.canonicalize().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut foreground, mut shell) = (None, None);
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            foreground = pi_rpc::foreground_cwd(master.as_raw_fd(), pid);
            shell = pi_rpc::process_cwd(pid);
            if foreground.as_ref() == Some(&expected) && shell.as_ref() == Some(&start) {
                break;
            }
        }
        let _ = local.send(Msg::Shutdown);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(foreground, Some(expected), "the foreground job's folder");
        assert_eq!(shell, Some(start), "the shell's folder");
    }

    /// What a local shell prints goes through the APC filter too: a Kitty
    /// APC that names a file is dropped before the engine's I/O loop parses
    /// it, and the output around it still arrives.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_local_shell_cannot_make_the_engine_open_a_file() {
        use base64::Engine as _;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        use rio_vt::event::Msg;
        use rio_vt::event::WindowSize;
        use rio_vt::event::sync::FairMutex;

        let dir = std::env::temp_dir().join(format!("gentle-apc-pty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        // Kitty carries the path base64-encoded.
        let path = base64::engine::general_purpose::STANDARD
            .encode(dir.join("image").display().to_string());
        let (events, rx) = async_channel::unbounded();
        let listener = Listener {
            events,
            relay: false,
        };
        let term = Arc::new(FairMutex::new(Crosswords::new(
            CrosswordsSize::new(40, 4),
            CursorShape::Block,
            listener.clone(),
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        )));
        let backend = vec![
            "/bin/sh".into(),
            "-c".into(),
            format!("printf '\\033_Gi=1,a=t,t=f,f=32,s=1,v=1;{path}\\033\\\\after'; exec sleep 30"),
        ];
        let (sender, _, _, _) = super::spawn_pty(
            &dir,
            term.clone(),
            listener,
            WindowSize {
                rows: 4,
                cols: 40,
                width: 320,
                height: 64,
            },
            Some(backend),
            || ("/bin/sh".to_string(), Vec::new()),
        )
        .unwrap();

        // The engine answers the APC before it prints what follows, so the
        // marker being on screen means every answer was already sent.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut on_screen = false;
        while !(on_screen || Instant::now() > deadline) {
            std::thread::sleep(Duration::from_millis(20));
            on_screen = build_frame(
                &mut term.lock(),
                &mut ImageStore::default(),
                &mut Paths {
                    pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                    links: &mut Links::default(),
                },
                Pointer::default(),
                point(px(0.), px(0.)),
                cell(true),
                true,
            )
            .batches
            .iter()
            .any(|batch| batch.text.contains("after"));
        }
        let _ = sender.send(Msg::Shutdown);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(on_screen, "the output after the APC reached the screen");
        let replies: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                RioEvent::PtyWrite(_, text) => Some(text),
                _ => None,
            })
            .collect();
        assert!(
            !replies.iter().any(|reply| reply.contains("\x1b_G")),
            "the engine answered the APC: {replies:?}"
        );
    }

    /// Output another machine's shell sends through a relay goes through
    /// the APC filter too: a Kitty APC that names a file of this computer is
    /// dropped, the output after it reaches the screen, and the relay never
    /// receives the engine's answer about the file.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_relayed_shell_cannot_make_the_engine_open_a_file(cx: &mut gpui::TestAppContext) {
        use std::io::{Read as _, Write as _};
        use std::net::{TcpListener, TcpStream};
        use std::time::{Duration, Instant};

        use base64::Engine as _;
        use pi_rpc::remote::{Connection, Stream};

        let dir = std::env::temp_dir().join(format!("gentle-apc-relay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        let path = encode(dir.join("image").display().to_string().as_bytes());
        let output = format!("\x1b_Gi=1,a=t,t=f,f=32,s=1,v=1;{path}\x1b\\after");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let desktop = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut relay, _) = listener.accept().unwrap();
        let connection = Connection::plain(Stream::Tcp(desktop), "relay".into()).unwrap();
        let (view, mut cx, _, _subscription) = told_view(cx, |window, cx| {
            let terminal = crate::features::remote::RelayTerminal::for_test(connection, "shell");
            super::TerminalView::new_remote("box".into(), "box".into(), terminal, window, cx)
        });
        writeln!(
            relay,
            "{}",
            serde_json::json!({
                "type": "terminal_output", "terminal": "shell", "data": encode(output.as_bytes())
            })
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut on_screen = false;
        while !(on_screen || Instant::now() > deadline) {
            cx.run_until_parked();
            on_screen = view.update(&mut cx, |view, _| {
                build_frame(
                    &mut view.term.lock(),
                    &mut ImageStore::default(),
                    &mut Paths {
                        pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                        links: &mut Links::default(),
                    },
                    Pointer::default(),
                    point(px(0.), px(0.)),
                    cell(true),
                    true,
                )
                .batches
                .iter()
                .any(|batch| batch.text.contains("after"))
            });
            if !on_screen {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // What the pane sent back, after the engine had every chance to answer.
        relay
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut sent = String::new();
        let mut chunk = [0; 4096];
        while let Ok(read) = relay.read(&mut chunk) {
            sent.push_str(&String::from_utf8_lossy(&chunk[..read]));
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(on_screen, "the output after the APC reached the screen");
        let replies: Vec<String> = sent
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|message| {
                if message["type"].as_str() == Some("terminal_input") {
                    Some(message["data"].as_str()?.to_owned())
                } else {
                    None
                }
            })
            .filter_map(|data| base64::engine::general_purpose::STANDARD.decode(data).ok())
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .collect();
        assert!(
            !replies.iter().any(|reply| reply.contains("\x1b_G")),
            "the engine answered the APC: {replies:?}"
        );
    }

    fn term_with(bytes: &[u8]) -> Crosswords<Listener> {
        term_with_events(bytes).0
    }

    /// The terminal after `bytes` reached it, and the channel the events it
    /// raised still arrive on.
    fn term_with_events(bytes: &[u8]) -> (Crosswords<Listener>, async_channel::Receiver<RioEvent>) {
        let (mut term, events) = events_term();
        Processor::default().advance(&mut term, bytes);
        (term, events)
    }

    /// A terminal as a pane builds it, and the channel the events it
    /// raises arrive on.
    fn events_term() -> (Crosswords<Listener>, async_channel::Receiver<RioEvent>) {
        let (tx, rx) = async_channel::unbounded();
        let mut term = Crosswords::new(
            // Cells of 8 x 16 pixels, as `cell(true)` measures them: an
            // image the shell prints needs the cell's pixels to be placed.
            CrosswordsSize::new_with_dimensions(20, 4, 160, 64, 8, 16),
            DEFAULT_CURSOR,
            Listener {
                events: tx,
                relay: false,
            },
            WindowId::from(0),
            0,
            SCROLLBACK_LINES,
        );
        term.set_grapheme_clustering(false);
        (term, rx)
    }

    /// Hands the image store what the terminal reported, as the view's event
    /// loop does.
    fn receive(events: &async_channel::Receiver<RioEvent>, images: &mut ImageStore) {
        loop {
            match events.try_recv() {
                Ok(RioEvent::UpdateGraphics { queues, .. }) => {
                    // As the view's event loop does, once the conversion ran.
                    let raw = images.update(queues);
                    images.converted(convert(raw))
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    }

    #[test]
    fn relay_terminal_blocks_both_clipboard_events_but_keeps_emulator_replies() {
        for relay in [true, false] {
            let (events, rx) = async_channel::unbounded();
            let mut term = Crosswords::new(
                CrosswordsSize::new(20, 4),
                CursorShape::Block,
                Listener { events, relay },
                WindowId::from(0),
                0,
                0,
            );
            let mut parser = Processor::default();
            for record in [
                b"x\x1b]5".as_slice(),
                b"2;c;SGk=\x07\x1b]52;c;?",
                b"\x07\x1b[",
                b"6n",
            ] {
                parser.advance(&mut term, record);
            }
            let mut stored = Vec::new();
            let mut loaded = 0;
            let mut replies = Vec::new();
            while let Ok(event) = rx.try_recv() {
                match event {
                    RioEvent::ClipboardStore(_, text) => stored.push(text),
                    RioEvent::ClipboardLoad(..) => loaded += 1,
                    RioEvent::PtyWrite(_, text) => replies.push(text),
                    _ => {}
                }
            }
            if relay {
                assert!(stored.is_empty());
                assert_eq!(loaded, 0);
            } else {
                assert_eq!(stored, ["Hi"]);
                assert_eq!(loaded, 1);
            }
            assert_eq!(replies, ["\x1b[1;2R"]);
        }
    }

    /// A terminal fed `records` as a pane's output is (through the APC
    /// filter when `filtered`), then what it answered and the text of its
    /// first row.
    fn fed(records: &[&[u8]], filtered: bool) -> (Vec<String>, String) {
        let (events, rx) = async_channel::unbounded();
        let mut term = Crosswords::new(
            CrosswordsSize::new(20, 4),
            CursorShape::Block,
            Listener {
                events,
                relay: false,
            },
            WindowId::from(0),
            0,
            0,
        );
        let mut parser = Processor::default();
        let mut filter = super::apc::ApcFilter::new();
        for record in records {
            match filtered {
                true => parser.advance(&mut term, &filter.feed(record)),
                false => parser.advance(&mut term, record),
            }
        }
        let replies = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|event| match event {
                RioEvent::PtyWrite(_, text) => Some(text),
                _ => None,
            })
            .collect();
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let text: String = frame
            .batches
            .iter()
            .filter(|batch| batch.row == 0)
            .map(|batch| batch.text.as_str())
            .collect();
        (replies, text)
    }

    #[test]
    fn a_kitty_apc_that_names_a_file_never_reaches_the_engine() {
        let dir = std::env::temp_dir().join(format!("gentle-apc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        // Kitty carries a path base64-encoded.
        use base64::Engine as _;
        use std::path::Path;
        let path = |path: &Path| {
            base64::engine::general_purpose::STANDARD.encode(path.display().to_string())
        };
        let existing = format!(
            "\x1b_Gi=1,a=t,t=f,f=32,s=1,v=1;{}\x1b\\",
            path(&dir.join("image"))
        );
        let missing = format!(
            "\x1b_Gi=2,a=t,t=f,f=100;{}\x1b\\",
            path(&dir.join("missing"))
        );
        let shared = format!("\x1b_Gi=3,a=t,t=s,s=1,v=1;{}\x1b\\", path(&dir));
        for apc in [existing.as_str(), missing.as_str()] {
            // Without the filter the engine opens the path and says what it
            // found: that answer is what the filter must keep from it.
            let (unfiltered, _) = fed(&[apc.as_bytes()], false);
            assert!(!unfiltered.is_empty(), "{apc:?}");
        }
        for apc in [existing.as_str(), missing.as_str(), shared.as_str()] {
            let (replies, _) = fed(&[apc.as_bytes()], true);
            assert!(replies.is_empty(), "{apc:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_filter_keeps_the_rest_of_the_output_intact() {
        let inline = b"\x1b_Ga=t,t=d,i=31,f=1,s=1,v=1;QQ==\x1b\\";
        let records: &[&[u8]] = &[
            b"be",
            b"fore\x1b_Ga=t,t=f,f=1",
            b"00;x\x1b\\aft",
            inline,
            b"er\x1b[6n",
        ];
        let without: &[&[u8]] = &[b"be", b"fore", b"aft", inline, b"er\x1b[6n"];
        assert_eq!(fed(records, true), fed(without, false));
        let (_, line) = fed(records, true);
        assert_eq!(line, "beforeafter");
    }

    /// The engine drops the C0 bytes it ignores inside an APC before reading
    /// the keys, and the last `t=` wins: `t\x01=f` is `t=f` to it. An APC
    /// whose file-naming key hides behind such a byte is dropped like any
    /// other.
    #[test]
    fn a_file_key_hidden_behind_a_c0_byte_never_reaches_the_engine() {
        use base64::Engine as _;
        let dir = std::env::temp_dir().join(format!("gentle-apc-c0-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("image"), b"abcd").unwrap();
        let path = base64::engine::general_purpose::STANDARD
            .encode(dir.join("image").display().to_string());
        let mut alone = true;
        for control in [
            "a=t,t=d,t\x01=f,f=32,s=1,v=1",
            "a=t,t=d,\x1ft=f,f=32,s=1,v=1",
            "a=t,t=d,t\x02=t,f=32,s=1,v=1",
            "a=t,t=d,t\x1f=s,s=1,v=1",
            "a=t\x01,t=f,f=32,s=1,v=1",
        ] {
            let apc = format!("\x1b_Gi=1,{control};{path}\x1b\\");
            if alone {
                // Alone, the engine opens the file and answers.
                let (unfiltered, _) = fed(&[apc.as_bytes()], false);
                assert!(!unfiltered.is_empty(), "{control:?}");
                alone = false;
            }
            let (replies, _) = fed(&[apc.as_bytes()], true);
            assert!(replies.is_empty(), "{control:?}: {replies:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An inline APC is kept however its keys are written: `t=d` first,
    /// or left out (the Kitty protocol's default medium is inline).
    #[test]
    fn an_inline_apc_is_kept_however_its_keys_are_written() {
        for apc in [
            &b"\x1b_Gt=d,a=T,i=31,f=32,s=1,v=1;AAAA\x1b\\"[..],
            &b"\x1b_Ga=T,i=31,f=32,s=1,v=1;AAAA\x1b\\"[..],
        ] {
            let (unfiltered, _) = fed(&[apc], false);
            assert!(!unfiltered.is_empty());
            assert_eq!(fed(&[apc], true), fed(&[apc], false));
        }
    }

    fn cell(monospace: bool) -> CellMetrics {
        CellMetrics {
            size: size(px(8.), px(16.)),
            monospace,
        }
    }

    #[test]
    fn frame_batches_keep_glyphs_on_the_grid() {
        let mut term = term_with("\x1b[4mab\x1b[0m  cd 日x\r\n\x1b[41m  \x1b[0m".as_bytes());
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let batches: Vec<_> = frame
            .batches
            .iter()
            .map(|b| (b.row, b.col, b.text.as_str()))
            .collect();
        assert_eq!(batches, vec![(0, 0, "ab  cd"), (0, 7, "日"), (0, 9, "x")]);
        // Underline stops at the glyphs; the gap is a plain run.
        let first = &frame.batches[0].runs;
        assert_eq!(first.iter().map(|r| r.len).collect::<Vec<_>>(), vec![2, 4]);
        assert!(first[0].underline.is_some() && first[1].underline.is_none());
        // One merged red background quad on row 1, two cells wide.
        assert_eq!(frame.backgrounds.len(), 1);
        let (bounds, _) = frame.backgrounds[0];
        assert_eq!((bounds.origin.y, bounds.size.width), (px(16.), px(16.)));
        // Cursor sits after the background on row 1.
        let cursor = frame.cursor.expect("cursor");
        assert_eq!(cursor.bounds.origin, point(px(16.), px(16.)));
    }

    #[test]
    fn proportional_font_paints_each_glyph_on_its_cell() {
        let mut term = term_with("\x1b[4mab\x1b[0m  cd 日x\r\n\x1b[41m  \x1b[0m".as_bytes());
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(false),
            true,
        );
        let batches: Vec<_> = frame
            .batches
            .iter()
            .map(|b| (b.row, b.col, b.text.as_str(), frame.batch_origin(b).x))
            .collect();
        assert_eq!(
            batches,
            vec![
                (0, 0, "a", px(0.)),
                (0, 1, "b", px(8.)),
                (0, 4, "c", px(32.)),
                (0, 5, "d", px(40.)),
                (0, 7, "日", px(56.)),
                (0, 9, "x", px(72.)),
            ]
        );
        // The gaps between glyphs aren't painted as text, so never underlined.
        assert!(
            frame.batches[..2]
                .iter()
                .all(|b| b.runs.len() == 1 && b.runs[0].len == 1 && b.runs[0].underline.is_some())
        );
        // Backgrounds and the cursor stay on the grid as with a monospace font.
        assert_eq!(frame.backgrounds.len(), 1);
        let cursor = frame.cursor.expect("cursor");
        assert_eq!(cursor.bounds.origin, point(px(16.), px(16.)));
    }

    #[test]
    fn box_drawing_is_painted_by_the_terminal_and_text_stays_on_the_grid() {
        let mut term = term_with("╭─╮\r\n│a│\r\n\x1b[4m─\x1b[0m═".as_bytes());
        let frame = build_frame(
            &mut term,
            &mut ImageStore::default(),
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let boxes: Vec<_> = frame.boxes.iter().map(|b| (b.0, b.1, b.2)).collect();
        assert_eq!(
            boxes,
            vec![
                (0, 0, '╭'),
                (0, 1, '─'),
                (0, 2, '╮'),
                (1, 0, '│'),
                (1, 2, '│'),
            ]
        );
        // An underlined line keeps the font; the double line is a shape here.
        let batches: Vec<_> = frame
            .batches
            .iter()
            .map(|b| (b.row, b.col, b.text.as_str()))
            .collect();
        assert_eq!(batches, vec![(1, 1, "a"), (2, 0, "─")]);
        assert_eq!(frame.shapes.len(), 1);
    }

    #[test]
    fn monospace_needs_every_probe_to_match_the_cell() {
        assert!(same_advance(px(8.4), &[px(8.4), px(8.4), px(8.4)]));
        assert!(same_advance(px(8.4), &[px(8.401), px(8.399), px(8.4)]));
        assert!(!same_advance(px(9.), &[px(3.), px(11.), px(3.5)]));
        assert!(!same_advance(px(8.4), &[px(8.4), px(9.), px(8.4)]));
    }

    #[test]
    fn windows_argv_quotes_like_the_c_runtime() {
        // <q> is a quote and <bs> a backslash.
        let (q, bs) = ('"', BACKSLASH);
        let inputs = [
            "wsl.exe".to_string(),
            "cd ~/my dir".to_string(),
            format!("a{q}b"),
            format!("C:{bs}dir with space{bs}"),
            String::new(),
        ];
        let show = |args: &[String]| -> Vec<String> {
            windows_argv(args)
                .into_iter()
                .map(|arg| arg.replace(bs, "<bs>").replace(q, "<q>"))
                .collect()
        };
        assert_eq!(
            show(&inputs),
            [
                "wsl.exe".to_string(),
                "<q>cd ~/my dir<q>".to_string(),
                "a<bs><q>b".to_string(),
                "<q>C:<bs>dir with space<bs><bs><q>".to_string(),
                "<q><q>".to_string(),
            ]
        );
    }

    /// A Kitty graphics command carrying a `width` x `height` red RGBA image
    /// placed at the cursor (`a=T`), built without escape literals.
    fn kitty_image(image_id: u32, width: usize, height: usize) -> Vec<u8> {
        use base64::Engine as _;
        let (escape, backslash) = (char::from(27), char::from(92));
        let mut pixels = Vec::new();
        for _ in 0..width * height {
            pixels.extend([255, 0, 0, 255]);
        }
        let data = base64::engine::general_purpose::STANDARD.encode(pixels);
        format!("{escape}_Gf=32,s={width},v={height},a=T,i={image_id};{data}{escape}{backslash}")
            .into_bytes()
    }

    /// A transparent `size` x `size` PNG.
    pub(super) fn png_bytes(size: usize) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(size as u32, size as u32, vec![0; 4 * size * size])
            .unwrap()
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner()
    }

    /// An iTerm2 inline image (`OSC 1337 File=inline=1`) carrying a
    /// `size` x `size` transparent PNG.
    fn iterm_image(size: usize) -> Vec<u8> {
        use base64::Engine as _;
        let (escape, bell) = (char::from(27), char::from(7));
        let data = base64::engine::general_purpose::STANDARD.encode(png_bytes(size));
        format!("{escape}]1337;File=inline=1:{data}{bell}").into_bytes()
    }

    /// A Kitty Unicode-placeholder image: the image transmitted with `a=t`,
    /// placed with `a=p,U=1`, then two placeholder cells whose foreground
    /// color encodes the image id.
    fn kitty_placeholder_image(image_id: u32, width: usize, height: usize) -> Vec<u8> {
        use base64::Engine as _;
        let rgb = id_to_rgb(image_id);
        let (escape, backslash) = (char::from(27), char::from(92));
        let mut pixels = Vec::new();
        for _ in 0..width * height {
            pixels.extend([255, 0, 0, 255]);
        }
        let data = base64::engine::general_purpose::STANDARD.encode(pixels);
        let transmit = format!(
            "{escape}_Gf=32,s={width},v={height},a=t,i={image_id};{data}{escape}{backslash}"
        );
        let place = format!("{escape}_Ga=p,U=1,i={image_id}{escape}{backslash}");
        let cells = format!(
            "{escape}[38;2;{};{};{}m{}{}{escape}[0m",
            rgb.r,
            rgb.g,
            rgb.b,
            encode_placeholder(0, 0, None),
            encode_placeholder(0, 1, None),
        );
        format!("{transmit}{place}{cells}").into_bytes()
    }

    #[test]
    fn placeholder_cells_paint_their_image_and_no_glyph() {
        let (mut term, events) = term_with_events(&kitty_placeholder_image(7, 2, 2));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].layer, ImageLayer::BelowText);
        // A 2 x 2 image in a one-cell box (8 x 16): scaled to 8 x 8 and
        // centered in the box.
        assert_eq!(
            frame.images[0].visible,
            Bounds::new(point(px(0.), px(4.)), size(px(8.), px(8.)))
        );
        assert!(
            frame
                .batches
                .iter()
                .all(|batch| !batch.text.contains(KITTY_PLACEHOLDER))
        );
    }

    #[test]
    fn decoded_images_reach_the_frame_by_their_keys() {
        let (mut term, events) = term_with_events(&kitty_image(7, 2, 2));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.images.len(), 1);
        assert_eq!(
            frame.images[0].visible,
            Bounds::new(point(px(0.), px(0.)), size(px(2.), px(2.)))
        );
        assert_eq!(frame.images[0].layer, ImageLayer::AboveText);
        assert!(frame.freed.is_empty());
        // A removed image isn't painted, and its texture is freed.
        images.update(UpdateQueues {
            pending: Vec::new(),
            pending_images: Vec::new(),
            remove_queue: vec![7],
        });
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert!(frame.images.is_empty());
        assert_eq!(frame.freed.len(), 1);
    }

    /// The APC filter sits before the parser on both of a pane's output
    /// paths: an inline Kitty image still reaches the frame through it,
    /// whatever size the output records have.
    #[test]
    fn an_inline_image_reaches_the_frame_through_the_apc_filter() {
        // Where each image lands and in which layer, as a frame paints it.
        let painted = |term: &mut Crosswords<Listener>, images: &mut ImageStore| {
            build_frame(
                term,
                images,
                &mut Paths {
                    pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                    links: &mut Links::default(),
                },
                Pointer::default(),
                point(px(0.), px(0.)),
                cell(true),
                true,
            )
            .images
            .iter()
            .map(|image| (image.visible, image.layer))
            .collect::<Vec<_>>()
        };
        let bytes = kitty_placeholder_image(7, 2, 2);
        let (mut plain, plain_events) = term_with_events(&bytes);
        let mut plain_images = ImageStore::default();
        receive(&plain_events, &mut plain_images);
        let expected = painted(&mut plain, &mut plain_images);
        assert_eq!(expected.len(), 1);

        // The same output in small records, through the filter.
        let (mut term, events) = events_term();
        let mut parser = Processor::default();
        let mut filter = super::apc::ApcFilter::new();
        for record in bytes.chunks(7) {
            parser.advance(&mut term, &filter.feed(record));
        }
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        assert_eq!(painted(&mut term, &mut images), expected);
    }

    /// The engine takes images up to 10000 x 10000, and the pane converts
    /// only those under the cap: one over it is left unconverted, from the
    /// engine or from the clipboard.
    #[test]
    fn an_image_over_the_cap_is_not_converted() {
        assert!(within_image_cap(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE));
        assert!(!within_image_cap(MAX_IMAGE_SIDE + 1, 1));
        assert!(!within_image_cap(1, MAX_IMAGE_SIDE + 1));

        let (_term, events) = term_with_events(&kitty_image(9, MAX_IMAGE_SIDE + 1, 1));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        assert!(images.images.is_empty(), "converted from the engine");

        let mut wide = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(
            u32::try_from(MAX_IMAGE_SIDE + 1).unwrap(),
            1,
            vec![0; 4 * (MAX_IMAGE_SIDE + 1)],
        )
        .unwrap()
        .write_to(&mut wide, image::ImageFormat::Png)
        .unwrap();
        assert!(as_png(wide.get_ref()).is_none(), "saved from the clipboard");
    }

    #[test]
    fn iterm2_images_paint_under_the_text() {
        let (mut term, events) = term_with_events(&iterm_image(2));
        let mut images = ImageStore::default();
        receive(&events, &mut images);
        assert_eq!(images.images.len(), 1);
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.images.len(), 1);
        assert_eq!(frame.images[0].layer, ImageLayer::BelowText);
        assert_eq!(
            frame.images[0].visible,
            Bounds::new(point(px(0.), px(0.)), size(px(2.), px(2.)))
        );
    }

    /// The replies the terminal sent for `bytes`, as the view writes them
    /// to the shell.
    fn replies_to(bytes: &[u8]) -> Vec<String> {
        let (_term, events) = term_with_events(bytes);
        let mut replies = Vec::new();
        loop {
            match events.try_recv() {
                Ok(RioEvent::PtyWrite(_, text)) => replies.push(text),
                Ok(_) => continue,
                Err(_) => break,
            }
        }
        replies
    }

    /// Image tools ask before they send pictures (chafa, timg and img2sixel
    /// need sixel; `kitten icat`, viu and yazi ask the Kitty protocol): the
    /// engine answers them itself, which is why the pane keeps its usual
    /// `TERM` and `TERM_PROGRAM`.
    #[test]
    fn image_tools_are_answered_as_a_graphics_terminal() {
        let (escape, backslash) = (char::from(27), char::from(92));
        // Primary device attributes: sixel is attribute 4.
        assert_eq!(
            replies_to(format!("{escape}[c").as_bytes()),
            [format!("{escape}[?62;4;6;22;52c")]
        );
        // The Kitty graphics query, asked by `kitten icat` and viu.
        assert_eq!(
            replies_to(
                format!("{escape}_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA{escape}{backslash}").as_bytes()
            ),
            [format!("{escape}_Gi=31;OK{escape}{backslash}")]
        );
        // The terminal's capabilities, as timg asks for them: kitty's.
        assert_eq!(
            replies_to(format!("{escape}P+q544b{escape}{backslash}").as_bytes()),
            [format!("{escape}P1+r544B=796573{escape}{backslash}")]
        );
        // The version names Rio, which yazi reads to pick its protocol; the
        // number is the engine's, so only the shape is pinned.
        let version = replies_to(format!("{escape}[>q").as_bytes());
        assert_eq!(version.len(), 1, "{version:?}");
        assert!(
            version[0].starts_with(&format!("{escape}P>|Rio "))
                && version[0].ends_with(&format!("{escape}{backslash}")),
            "{}",
            version[0]
        );
    }

    /// A pasted image whose file is `path`, with a 2 x 2 picture.
    fn pasted(path: &str) -> PastedImage {
        PastedImage {
            path: path.to_string(),
            image: DecodedImage {
                image: render_image(2, 2, &[0; 16]).unwrap(),
                width: 2,
                height: 2,
            },
        }
    }

    /// A pasted image's path as the visible rows show it: every place it
    /// occurs, with the cells each run of it takes, across a soft wrap too.
    #[test]
    fn a_pasted_path_is_found_in_the_cells_it_runs_through() {
        // 29 characters.
        let path = "/tmp/gentle-shell-image-1.png";
        let wide = term_with(format!("日{path}").as_bytes());
        // After the two-cell glyph, 18 cells fit on the first row, 11 wrap.
        assert_eq!(
            path_spans(&wide.visible_rows(), &[pasted(path)]),
            [PathSpan {
                image: 0,
                parts: vec![(0, 2, 18), (1, 0, 11)],
            }]
        );
        // On the 20-wide terminal: 16 cells on the first row, then 13.
        let wrapped = term_with(format!("abcd{path}").as_bytes());
        assert_eq!(
            path_spans(&wrapped.visible_rows(), &[pasted(path)]),
            [PathSpan {
                image: 0,
                parts: vec![(0, 4, 16), (1, 0, 13)],
            }]
        );
        // A longer name the path starts is still the path, as when the shell
        // echoes it before more of the command; a path the rows only partly
        // show is not a hit.
        assert_eq!(
            path_spans(
                &term_with(b"cat /tmp/gentle-shell-image-1.png | x").visible_rows(),
                &[pasted(path)]
            )
            .len(),
            1
        );
        assert!(
            path_spans(
                &term_with(b"/tmp/gentle-shell-image-1.pn").visible_rows(),
                &[pasted(path)]
            )
            .is_empty()
        );
    }

    /// A pasted path stays plain text — the frame built with the pasted image
    /// has the text, backgrounds and engine images of the frame built without
    /// it — and is hovered over the run of its cells, from the pane's origin.
    #[test]
    fn a_pasted_path_stays_plain_text_and_is_hovered_over_its_cells() {
        let path = "/tmp/gentle-shell-image-1.png";
        let frame_of = |pasted: &[PastedImage]| {
            build_frame(
                &mut term_with(format!("cat {path} | x").as_bytes()),
                &mut ImageStore::default(),
                &mut Paths {
                    pasted: PastedPaths::new(pasted, &mut PathSpans::default()),
                    links: &mut Links::default(),
                },
                Pointer::default(),
                point(px(10.), px(20.)),
                cell(true),
                true,
            )
        };
        let text = |frame: &Frame| {
            frame
                .batches
                .iter()
                .map(|batch| (batch.row, batch.col, batch.text.to_string()))
                .collect::<Vec<_>>()
        };
        let plain = frame_of(&[]);
        let frame = frame_of(&[pasted(path)]);
        assert_eq!(text(&frame), text(&plain));
        let rows: String = text(&plain)
            .iter()
            .map(|(_, _, text)| text.as_str())
            .collect();
        assert_eq!(rows, format!("cat {path} | x"));
        assert!(frame.backgrounds.is_empty() && frame.images.is_empty());
        assert!(plain.paths.is_empty() && plain.path_bounds.is_empty());
        assert_eq!(frame.paths.len(), 1);
        assert_eq!(frame.paths[0].index, 0);
        // The 20-wide test terminal: `cat ` then 16 cells of the path on row 0,
        // the path's last 13 cells wrapped onto row 1.
        assert_eq!(
            frame.path_bounds,
            vec![
                (
                    Bounds::new(point(px(42.), px(20.)), size(px(128.), px(16.))),
                    0,
                ),
                (
                    Bounds::new(point(px(10.), px(36.)), size(px(104.), px(16.))),
                    0,
                ),
            ]
        );
    }

    /// A path that soft-wraps is hovered on each of its rows: the pointer
    /// rests on the second line of a path as on its first.
    #[test]
    fn the_wrapped_rest_of_a_pasted_path_is_hovered_too() {
        let path = "/tmp/gentle-shell-image-1.png";
        let frame = build_frame(
            &mut term_with(format!("abcd{path}").as_bytes()),
            &mut ImageStore::default(),
            &mut Paths {
                pasted: PastedPaths::new(&[pasted(path)], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(
            frame.path_bounds,
            vec![
                (
                    Bounds::new(point(px(32.), px(0.)), size(px(128.), px(16.))),
                    0,
                ),
                (
                    Bounds::new(point(px(0.), px(16.)), size(px(104.), px(16.))),
                    0,
                ),
            ]
        );
    }

    /// A wide character in a pasted path takes both its cells: the hitbox
    /// runs over the second one too.
    #[test]
    fn a_wide_character_in_a_pasted_path_takes_both_its_cells() {
        let path = "/tmp/日.png";
        // 10 characters in 11 cells.
        assert_eq!(
            path_spans(&term_with(path.as_bytes()).visible_rows(), &[pasted(path)]),
            [PathSpan {
                image: 0,
                parts: vec![(0, 0, 11)],
            }]
        );
    }

    /// The pasted paths are looked for in the rows once per change of the
    /// rows or of the paths, not on every frame: the spans found are the
    /// same until then.
    #[test]
    fn the_spans_of_the_pasted_paths_are_looked_for_again_only_when_the_rows_change() {
        let mut spans = PathSpans::default();
        let path = "/tmp/a.png";
        let images = [pasted(path)];
        let rows = term_with(b"cat /tmp/a.png").visible_rows();
        let first = spans.get(&rows, &images);
        assert_eq!(
            first,
            [PathSpan {
                image: 0,
                parts: vec![(0, 4, 10)],
            }]
        );
        let same_rows = term_with(b"cat /tmp/a.png").visible_rows();
        assert!(
            std::ptr::eq(first, spans.get(&same_rows, &images)),
            "the same rows and paths are not looked for again"
        );
        let scrolled = term_with(b"\n\ncat /tmp/a.png").visible_rows();
        assert_eq!(
            spans.get(&scrolled, &images),
            [PathSpan {
                image: 0,
                parts: vec![(2, 4, 10)],
            }],
            "the path moved down two rows"
        );
        assert!(
            spans.get(&scrolled, &[pasted("/tmp/b.png")]).is_empty(),
            "another pasted path is looked for"
        );
    }

    /// The wheel scrolls back through history and input returns to the
    /// prompt, as the pane always did with its 10 000 lines of scrollback.
    #[test]
    fn the_wheel_scrolls_back_through_history() {
        let (cr, lf) = (char::from(13), char::from(10));
        let mut lines = String::new();
        for n in 0..10 {
            lines.push_str(&n.to_string());
            lines.push(cr);
            lines.push(lf);
        }
        let mut term = term_with(lines.as_bytes());
        assert_eq!(term.display_offset(), 0);
        assert_eq!(
            term.history_size(),
            7,
            "the ten lines and the blank one after them leave seven above the screen"
        );
        // Three rows up: the last three lines of history come into view, so
        // the first row shows the line before the screen's.
        term.scroll_display(Scroll::Delta(3));
        assert_eq!(term.display_offset(), 3);
        let mut images = ImageStore::default();
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        let first = frame
            .batches
            .iter()
            .find(|batch| batch.row == 0)
            .expect("the first row has text");
        assert_eq!(first.text, "4");
        // Input jumps back to the prompt; below the screen it stays put.
        term.scroll_display(Scroll::Bottom);
        assert_eq!(term.display_offset(), 0);
        term.scroll_display(Scroll::Delta(-2));
        assert_eq!(term.display_offset(), 0);
    }

    /// The pane's cursor is a thin line by default, as the user asked; a
    /// program's own choice still applies.
    #[test]
    fn the_default_cursor_is_a_thin_line() {
        assert_eq!(term_with(b"").cursor().content, CursorShape::Beam);
        assert_eq!(
            term_with(&[char::from(27) as u8, b'[', b'2', b' ', b'q'])
                .cursor()
                .content,
            CursorShape::Block
        );
    }

    /// The box-drawing lines #680 leaves to the font (dashed, double and
    /// diagonal) and the Block Elements are drawn as shapes too, never as
    /// the font's short glyphs: a TUI's quote bar (`▎`) joins like its borders.
    #[test]
    fn the_lines_left_to_the_font_and_block_elements_are_drawn_as_shapes() {
        let mut term = term_with("┄═╱▎x".as_bytes());
        let mut images = ImageStore::default();
        let frame = build_frame(
            &mut term,
            &mut images,
            &mut Paths {
                pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                links: &mut Links::default(),
            },
            Pointer::default(),
            point(px(0.), px(0.)),
            cell(true),
            true,
        );
        assert_eq!(frame.shapes.len(), 4);
        assert!(frame.boxes.is_empty(), "none of these is #680's");
        assert!(
            frame.batches.iter().all(|batch| batch.text == "x"),
            "only the letter is text"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn utf8_locale_fallback_only_when_no_locale_is_set() {
        let empty = Some(std::ffi::OsStr::new(""));
        let utf8 = Some(std::ffi::OsStr::new("es_ES.UTF-8"));
        assert!(super::needs_utf8_locale(None, None, None));
        assert!(super::needs_utf8_locale(empty, None, empty));
        assert!(!super::needs_utf8_locale(utf8, None, None));
        assert!(!super::needs_utf8_locale(None, utf8, None));
        assert!(!super::needs_utf8_locale(None, None, utf8));
    }

    #[test]
    fn mouse_positions_map_to_clamped_cells() {
        let geometry = Geometry {
            origin: point(px(10.), px(10.)),
            cell: size(px(8.), px(17.)),
            columns: 80,
            lines: 24,
            engine_size: None,
        };
        assert!(matches!(
            geometry.cell_at(point(px(10.), px(10.))),
            (0, 0, Side::Left)
        ));
        assert!(matches!(
            geometry.cell_at(point(px(10. + 8. * 3. + 6.), px(10. + 17. * 2.))),
            (2, 3, Side::Right)
        ));
        assert!(matches!(
            geometry.cell_at(point(px(5000.), px(5000.))),
            (23, 79, Side::Right)
        ));
        assert!(matches!(
            geometry.cell_at(point(px(0.), px(0.))),
            (0, 0, Side::Left)
        ));
    }

    /// A font or zoom change that keeps the counts of columns and lines
    /// still reaches the engine: it sizes images with the cell's pixels.
    #[test]
    fn a_cell_size_change_with_the_same_counts_reaches_the_engine() {
        let (mut term, _events) = events_term();
        let mut geometry = Geometry {
            origin: point(px(0.), px(0.)),
            cell: size(px(8.), px(16.)),
            columns: 20,
            lines: 4,
            engine_size: None,
        };
        assert!(!geometry.sync(20, 4, &mut term), "nothing changed");
        geometry.cell = size(px(10.), px(20.));
        assert!(!geometry.sync(20, 4, &mut term), "the PTY keeps its counts");
        assert_eq!(term.graphics.cell_width, 10.);
        assert_eq!(term.graphics.cell_height, 20.);
        assert_eq!(term.columns(), 20);
        assert_eq!(term.screen_lines(), 4);
        assert!(geometry.sync(40, 8, &mut term), "new counts");
    }

    /// Output a relayed shell sends while mode 2026 holds the frame is
    /// parsed but not presented, as on the PTY path, until the update ends
    /// or its deadline passes.
    #[test]
    fn relay_output_is_held_while_a_sync_update_is_pending() {
        let (mut term, _events) = events_term();
        let (mut parser, mut filter) = (Processor::default(), apc::ApcFilter::new());
        assert!(relay_output(&mut term, &mut parser, &mut filter, b"before"));
        assert!(
            !relay_output(&mut term, &mut parser, &mut filter, b"\x1b[?2026hhalf"),
            "held while the update is pending"
        );
        assert!(term.synchronized_output(), "the output was parsed");
        assert!(!relay_output(&mut term, &mut parser, &mut filter, b" way"));
        assert!(relay_output(
            &mut term,
            &mut parser,
            &mut filter,
            b" done\x1b[?2026l"
        ));
        assert!(!term.synchronized_output());
        // The terminal's deadline ends the hold as the update's end does.
        assert!(!relay_output(
            &mut term,
            &mut parser,
            &mut filter,
            b"\x1b[?2026hmore"
        ));
        term.end_sync_update();
        assert!(relay_output(&mut term, &mut parser, &mut filter, b" late"));
    }

    /// The folder a pane was opened in reaches its title natively on Unix:
    /// one whose name is not UTF-8 is shown lossily, the only conversion,
    /// at the display.
    #[cfg(unix)]
    #[gpui::test]
    fn a_working_directory_that_is_not_utf8_titles_lossily(cx: &mut gpui::TestAppContext) {
        use std::os::unix::ffi::OsStrExt as _;

        let cwd = std::env::temp_dir().join(std::ffi::OsStr::from_bytes(&[0xff]));
        let (view, _cx) = cx.add_window_view(|window, cx| {
            super::TerminalView::with_shell(cwd.clone(), waiting_shell, window, cx)
        });
        let title = cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.cwd.as_deref(), Some(cwd.as_path()));
            view.title()
        });
        let leaf = char::REPLACEMENT_CHARACTER.to_string();
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_default();
        let expected = if user.is_empty() {
            leaf
        } else {
            format!("{user}@{leaf}")
        };
        assert_eq!(title, gpui_kit::SharedString::from(expected));
    }
    /// S8 (PR #1310): a read that finds the shell where it was and the
    /// foreground program gone is a change: the foreground folder is
    /// cleared, so the shell's folder is the first a relative link is read
    /// in. A read that fails changes nothing: the folders kept stand.
    #[test]
    fn a_foreground_folder_that_can_no_longer_be_told_is_cleared() {
        let some = |name: &str| Some(std::path::PathBuf::from(name));
        let changed = super::folders_changed;
        assert!(
            changed(&some("b"), &None, &some("b"), &some("a")),
            "the foreground folder went from a folder to none"
        );
        assert!(
            changed(&some("b"), &some("c"), &some("b"), &some("a")),
            "the foreground program moved"
        );
        assert!(
            changed(&some("b"), &some("b"), &some("a"), &some("a")),
            "the shell moved"
        );
        assert!(
            !changed(&some("b"), &some("a"), &some("b"), &some("a")),
            "nothing moved"
        );
        assert!(
            !changed(&None, &None, &some("b"), &some("a")),
            "a read that failed keeps the shell's folder and the foreground's"
        );
    }

    /// S9 (PR #1310): the shell's folder read a second after it wrote can
    /// move the pane's folders; the pane is told to repaint then, so its
    /// links resolve again (a floating terminal's host ignores `ShellWrote`,
    /// which is still told).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_delayed_folder_read_that_moved_the_shell_repaints_the_pane(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir();
        let (view, mut cx, told, _subscription) = told_view(cx, |window, cx| {
            super::TerminalView::with_shell(dir.clone(), silent_shell, window, cx)
        });
        // The pane's own start (a title, a first write) repaints it too: let
        // that settle before counting, so only the read's repaint is.
        cx.run_until_parked();
        let notified = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = notified.clone();
        let _observer =
            cx.update(|_, cx| cx.observe(&view, move |_, _| count.set(count.get() + 1)));
        // What was kept for the shell is another folder: the read is a change.
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.shell_folder = Some(dir.join("elsewhere"));
                view.shell_told = None;
                view.tell_shell_wrote(cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(told.get(), 1, "the host is told the shell wrote");
        assert!(
            notified.get() >= 1,
            "and the pane repaints: its links resolve in the folder read"
        );
        // The folder as the system tells it: macOS names the temporary
        // folder's real path (`/private/var/…`), not the alias it was given.
        assert_eq!(
            view.read_with(&cx, |view, _| view.shell_cwd()),
            dir.canonicalize().ok()
        );
    }
}

#[cfg(all(test, unix))]
mod pane_tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use gpui_kit::AppContext as _;
    #[cfg(target_os = "macos")]
    use gpui_kit::ClipboardItem;
    use gpui_kit::{
        Entity, Focusable as _, IntoElement, Modifiers, MouseButton, ParentElement as _, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, component::h_flex, div, point, px,
    };

    use super::TerminalView;
    use super::link_menu::System;
    use super::{Links, Paths, Pointer};
    use crate::features::files::FileTreeView;

    /// Where the shell says the helper is ready, and what the helper got.
    const READY: &str = "dropped-ready";
    const DROPPED: &str = "dropped-path";

    /// A scratch folder holding `my report.pdf` and a `notes` folder: the
    /// tree's root and the pane's, as in a workspace.
    fn folder() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("gs-terminal-drop-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(dir.join("my report.pdf"), b"%PDF-1.7").unwrap();
        dir
    }

    /// The pane beside the tree its rows are dragged from.
    struct Host {
        tree: Entity<FileTreeView>,
        terminal: Entity<TerminalView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut gpui_kit::Context<Self>) -> impl IntoElement {
            h_flex()
                .size_full()
                .child(div().w(px(240.)).h_full().child(self.tree.clone()))
                .child(div().flex_1().h_full().child(self.terminal.clone()))
        }
    }

    fn host(cx: &mut TestAppContext, root: PathBuf) -> (Entity<Host>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::features::files::init(cx);
        });
        cx.add_window_view(|window, cx| {
            let tree = cx.new(|cx| FileTreeView::new(root.clone(), window, cx));
            let terminal = cx.new(|cx| TerminalView::new(root, window, cx));
            Host { tree, terminal }
        })
    }

    fn bounds(
        cx: &mut VisualTestContext,
        selector: &'static str,
    ) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        cx.run_until_parked();
        cx.debug_bounds(selector)
            .unwrap_or_else(|| panic!("nothing drawn as {selector}"))
    }

    /// Drag the row drawn as `from` onto the pane, in steps, and let go there.
    fn drag(cx: &mut VisualTestContext, from: &'static str) {
        let start = bounds(cx, from).center();
        let to = bounds(cx, "terminal-input").center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        for step in 1..=6 {
            let t = step as f32 / 6.;
            let at = point(
                start.x + (to.x - start.x) * t,
                start.y + (to.y - start.y) * t,
            );
            cx.simulate_mouse_move(at, Some(MouseButton::Left), Modifiers::none());
            cx.run_until_parked();
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
    }

    /// Waits for the shell to write `expected` into the marker file of the
    /// scratch folder, `$TMPDIR` for the shell too.
    fn wait_for(marker: &str, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let actual = std::fs::read_to_string(std::env::temp_dir().join(marker));
            if actual.as_deref().ok() == Some(expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{marker}: expected {expected:?}, got {actual:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A row dragged from the Files panel onto the pane types its path at
    /// the prompt, quoted so the shell reads it as one word (the name has a
    /// space), a folder's like a file's, and gives the pane the focus. In
    /// its own process with a plain bash, since the pane spawns the login
    /// shell.
    #[gpui::test]
    fn a_row_dropped_on_the_pane_types_its_path(cx: &mut TestAppContext) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::a_row_dropped_on_the_pane_types_its_path",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        // `record` writes how many words it got and the first one; it says
        // when it is defined.
        std::fs::write(
            std::env::temp_dir().join("record.sh"),
            r#"record() { printf '%s|%s' "$#" "$1" > "$TMPDIR/dropped-path"; }
printf ok > "$TMPDIR/dropped-ready"
"#,
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("source $TMPDIR/record.sh");
        cx.simulate_keystrokes("enter");
        wait_for(READY, "ok");

        cx.simulate_input("record ");
        drag(cx, "file-tree-row-my report.pdf");
        let focus = host.read_with(cx, |host, cx| host.terminal.read(cx).focus_handle(cx));
        assert!(
            cx.update(|window, _| focus.is_focused(window)),
            "the drop gives the pane the focus"
        );
        cx.simulate_keystrokes("enter");
        wait_for(
            DROPPED,
            &format!("1|{}", dir.join("my report.pdf").display()),
        );

        cx.simulate_input("record ");
        drag(cx, "file-tree-row-notes");
        cx.simulate_keystrokes("enter");
        wait_for(DROPPED, &format!("1|{}", dir.join("notes").display()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// ⌘V is the program’s own Ctrl+V while a full-screen program runs (the
    /// alternate screen) and didn’t ask to take pastes itself; one that
    /// asked (bracketed paste), and a plain prompt, get the pane’s paste.
    #[cfg(target_os = "macos")]
    #[test]
    fn cmd_v_is_ctrl_v_only_in_a_full_screen_program() {
        use super::paste_sends_ctrl_v;

        assert!(paste_sends_ctrl_v(true, false));
        assert!(!paste_sends_ctrl_v(true, true));
        assert!(!paste_sends_ctrl_v(false, false));
    }

    /// A program on the alternate screen gets ^V from ⌘V: the scratch shell
    /// binds it to write a marker, so only a forwarded Ctrl+V reaches it.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_v_reaches_a_full_screen_program_as_ctrl_v(cx: &mut TestAppContext) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::cmd_v_reaches_a_full_screen_program_as_ctrl_v",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        std::fs::write(
            std::env::temp_dir().join("cmd-v.sh"),
            r#"handed() { printf ok > "$TMPDIR/cmd-v-handed"; }
bind '"\C-v": "handed\n"'
"#,
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        // A full-screen program: the alternate screen tells the pane so.
        cx.simulate_input(
            r#"source $TMPDIR/cmd-v.sh && printf '\033[?1049h' && printf ready > "$TMPDIR/cmd-v-ready""#,
        );
        cx.simulate_keystrokes("enter");
        wait_for("cmd-v-ready", "ready");
        // The pane reads the program's screen from the PTY, a loop turn later.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if host.read_with(cx, |host, cx| {
                host.terminal
                    .read(cx)
                    .modes()
                    .contains(super::Mode::ALT_SCREEN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        // ⌘V is the pane's Paste action; with an image (and no text) on the
        // clipboard, a full-screen program without bracketed paste gets Ctrl+V.
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem {
                entries: vec![gpui_kit::ClipboardEntry::Image(
                    gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, vec![1, 2, 3]),
                )],
            });
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        wait_for("cmd-v-handed", "ok");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A full-screen program that asked for bracketed paste gets the paste
    /// itself from ⌘V, not a Ctrl+V: the scratch shell reads what arrives
    /// and writes it to a marker.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_v_pastes_into_a_full_screen_program_that_asked_for_paste(cx: &mut TestAppContext) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::cmd_v_pastes_into_a_full_screen_program_that_asked_for_paste",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        std::fs::write(
            std::env::temp_dir().join("cmd-v-paste.sh"),
            "printf '\\033[?1049h\\033[?2004h'\nprintf ready > \"$TMPDIR/cmd-v-paste-ready\"\nIFS= read -r line\nprintf '%s' \"$line\" > \"$TMPDIR/cmd-v-pasted\"\n",
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("source $TMPDIR/cmd-v-paste.sh");
        cx.simulate_keystrokes("enter");
        wait_for("cmd-v-paste-ready", "ready");
        // The pane reads the program's screen from the PTY, a loop turn later.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if host.read_with(cx, |host, cx| {
                host.terminal
                    .read(cx)
                    .modes()
                    .contains(super::Mode::ALT_SCREEN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("pasted words\n".to_string()));
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        // Between the brackets of a bracketed paste, as the program asked.
        wait_for(
            "cmd-v-pasted",
            &format!("{}[200~pasted words", char::from(27)),
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Plain text on the clipboard still pastes as text in a full-screen
    /// program without bracketed paste (e.g. nano, less, htop) instead of
    /// sending Ctrl+V.
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cmd_v_pastes_text_into_a_full_screen_program_without_bracketed_paste(
        cx: &mut TestAppContext,
    ) {
        use crate::features::workspace::isolated_with_shell;
        if isolated_with_shell(
            "features::terminal::pane_tests::cmd_v_pastes_text_into_a_full_screen_program_without_bracketed_paste",
            true,
        ) {
            return;
        }
        cx.executor().allow_parking();
        let dir = folder();
        let (host, cx) = host(cx, dir.clone());
        std::fs::write(
            std::env::temp_dir().join("cmd-v-text.sh"),
            "printf '\\033[?1049h'\nprintf ready > \"$TMPDIR/cmd-v-text-ready\"\nIFS= read -r line\nprintf '%s' \"$line\" > \"$TMPDIR/cmd-v-text-pasted\"\n",
        )
        .unwrap();
        let at = bounds(cx, "terminal-input").center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_input("source $TMPDIR/cmd-v-text.sh");
        cx.simulate_keystrokes("enter");
        wait_for("cmd-v-text-ready", "ready");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cx.run_until_parked();
            if host.read_with(cx, |host, cx| {
                host.terminal
                    .read(cx)
                    .modes()
                    .contains(super::Mode::ALT_SCREEN)
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the program never took the alternate screen"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("plain words\n".to_string()));
            window.dispatch_action(Box::new(super::keys::Paste), cx);
        });
        wait_for("cmd-v-text-pasted", "plain words");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A pane whose PTY is a channel the test reads: the exact bytes of the
    /// mouse reports. Every cell is 2 x 16 px, so the grid reaches past
    /// column 95, where the UTF-8 encoding differs from the normal one.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn reporting_pane(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui_kit::Entity<super::TerminalView>,
        gpui_kit::VisualTestContext,
        rio_vt::corcovado::channel::Receiver<rio_vt::event::Msg>,
    ) {
        cx.executor().allow_parking();
        cx.update(gpui_kit::init);
        // A shell that only waits: the test reads the bytes the pane hands
        // its PTY instead.
        let (tx, rx) = rio_vt::corcovado::channel::channel();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = super::TerminalView::with_shell(
                std::env::temp_dir(),
                || {
                    (
                        "/bin/sh".to_string(),
                        vec!["-c".to_string(), "exec sleep 30".to_string()],
                    )
                },
                window,
                cx,
            );
            if let Some(real) = view.pty.take() {
                let _ = real.send(rio_vt::event::Msg::Shutdown);
            }
            view.pty = Some(tx);
            let cell = gpui_kit::size(px(2.), px(16.));
            view.cell = Some((
                super::font_size(window),
                crate::shared::ui::terminal_mono(),
                super::CellMetrics {
                    size: cell,
                    monospace: true,
                },
            ));
            *view.geometry.borrow_mut() = super::Geometry {
                origin: point(px(0.), px(0.)),
                cell,
                columns: 200,
                lines: 24,
                engine_size: None,
            };
            view
        });
        cx.run_until_parked();
        (view, cx.clone(), rx)
    }

    /// Each write the pane handed its PTY since the last read, as text.
    fn reports(rx: &rio_vt::corcovado::channel::Receiver<rio_vt::event::Msg>) -> Vec<String> {
        let mut reports = Vec::new();
        while let Ok(msg) = rx.try_recv() {
            if let rio_vt::event::Msg::Input(bytes) = msg {
                reports.push(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
        reports
    }

    /// The middle of cell (`row`, `column`) of the pane's grid.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn cell_point(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui::VisualTestContext,
        row: usize,
        column: usize,
    ) -> gpui::Point<gpui::Pixels> {
        view.read_with(cx, |view, _| {
            let geometry = view.geometry.borrow();
            let cell = geometry.cell;
            geometry.origin
                + gpui_kit::point(
                    cell.width * column as f32 + cell.width / 2.,
                    cell.height * row as f32 + cell.height / 2.,
                )
        })
    }

    /// What the program in the pane wrote: its modes follow.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn program_wrote(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &mut gpui::VisualTestContext,
        bytes: &[u8],
    ) {
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                rio_vt::performer::handler::Processor::default()
                    .advance(&mut *view.term.lock(), bytes)
            })
        });
    }

    /// The wheel at `at`, by `lines` rows: up when positive.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn wheel(cx: &mut gpui::VisualTestContext, at: gpui::Point<gpui::Pixels>, lines: f32) {
        cx.simulate_event(gpui::ScrollEvent {
            position: at,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(lines * 16.))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::default(),
            source: gpui::ScrollSource::default(),
        });
    }

    /// Whether the pane's selection is missing or empty, and whether a
    /// drag is in progress.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn selection(
        view: &gpui_kit::Entity<super::TerminalView>,
        cx: &gpui::VisualTestContext,
    ) -> (Option<bool>, bool) {
        view.read_with(cx, |view, _| {
            let term = view.term.lock();
            (
                term.selection.as_ref().map(|s| s.is_empty()),
                view.selecting,
            )
        })
    }

    /// S1: with SGR reports on, a press, a drag and a release of each
    /// button reach the program with its button, the drag with the motion
    /// bit; Ctrl and Alt add their bits; none of it selects.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_press_drag_and_release_of_every_button_reaches_the_program_as_sgr(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let buttons = [
            (MouseButton::Left, 0u8),
            (MouseButton::Middle, 1),
            (MouseButton::Right, 2),
        ];
        let mut expected = Vec::new();
        for (button, code) in buttons {
            let from = cell_point(&view, &cx, 2, 4);
            let to = cell_point(&view, &cx, 2, 6);
            cx.simulate_mouse_down(from, button, Modifiers::none());
            assert_eq!(selection(&view, &cx), (None, false), "a press selects");
            cx.simulate_mouse_move(to, Some(button), Modifiers::none());
            assert_eq!(selection(&view, &cx), (None, false), "a drag selects");
            cx.simulate_mouse_up(to, button, Modifiers::none());
            expected.push(format!("\x1b[<{code};5;3M"));
            expected.push(format!("\x1b[<{};7;3M", code + 32));
            expected.push(format!("\x1b[<{};7;3m", code));
        }
        let at = cell_point(&view, &cx, 3, 9);
        let modifiers = Modifiers {
            control: true,
            alt: true,
            ..Modifiers::none()
        };
        cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
        expected.push("\x1b[<24;10;4M".to_string());
        expected.push("\x1b[<24;10;4m".to_string());
        cx.run_until_parked();
        assert_eq!(reports(&rx), expected);
        assert_eq!(selection(&view, &cx), (None, false));
    }

    /// S1: with the pointer moving reported and no button held, each move
    /// reaches the program with the no-button motion code.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_move_with_no_button_reaches_the_program_when_asked(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1003h\x1b[?1006h");
        let at = cell_point(&view, &cx, 5, 7);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[<35;8;6M");
        // Only drags asked: a move with no button is the pane's own.
        program_wrote(&view, &mut cx, b"\x1b[?1002h");
        cx.simulate_mouse_move(cell_point(&view, &cx, 5, 8), None, Modifiers::none());
        cx.run_until_parked();
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "a move with no button reported"
        );
    }

    /// S1: a drag is reported once per cell it enters, not once per move
    /// event: the program is not flooded while the pointer crosses a cell.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_drag_is_reported_once_per_cell(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1002h\x1b[?1006h");
        let cell = cell_point(&view, &cx, 2, 6);
        let next = cell_point(&view, &cx, 2, 7);
        cx.simulate_mouse_down(
            cell_point(&view, &cx, 2, 4),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(cell, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_move(cell, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_move(next, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_move(cell, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(next, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            reports(&rx),
            [
                "\x1b[<0;5;3M",
                "\x1b[<32;7;3M",
                "\x1b[<32;8;3M",
                "\x1b[<32;7;3M",
                "\x1b[<0;8;3m",
            ]
        );
    }

    /// S1: with UTF-8 reports on, a press, a drag and a release are three
    /// values after `ESC [ M`, each 32 past its 1-based place, and a value
    /// from 128 up is its code point in UTF-8.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_click_reaches_the_program_as_utf8(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1002h\x1b[?1005h");
        assert!(view.read_with(&cx, |view, _| {
            view.modes().contains(super::Mode::UTF8_MOUSE)
        }));
        let from = cell_point(&view, &cx, 2, 100);
        let to = cell_point(&view, &cx, 2, 102);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        // Left is 32, column 101 is U+0085, row 3 is 35; the drag adds 32,
        // the release is button 3 whatever the button, column 103 is U+0087.
        let expected: &[&[u8]] = &[
            b"\x1b[M \xc2\x85#",
            b"\x1b[M@\xc2\x87#",
            b"\x1b[M#\xc2\x87#",
        ];
        assert_eq!(super::tests::typed_bytes(&rx), expected.concat());
        assert_eq!(selection(&view, &cx), (None, false));
    }

    /// S1: with the normal encoding, a press and a release are three bytes
    /// after `ESC [ M`, each 32 past its place, the release as button 3; a
    /// drag is not reported when only clicks were asked.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_click_reaches_the_program_in_the_normal_encoding(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h");
        cx.simulate_mouse_down(
            cell_point(&view, &cx, 2, 4),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            cell_point(&view, &cx, 2, 6),
            Some(MouseButton::Middle),
            Modifiers::none(),
        );
        assert_eq!(
            super::tests::typed_bytes(&rx),
            b"\x1b[M!%#".to_vec(),
            "the press, and no drag"
        );
        cx.simulate_mouse_up(
            cell_point(&view, &cx, 2, 6),
            MouseButton::Middle,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[M#'#".to_vec());
        assert_eq!(selection(&view, &cx), (None, false));
    }

    /// S1: under X10 (`?9h`) the press reaches the program in the normal
    /// encoding and the release does not.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn an_x10_program_hears_the_press_and_not_the_release(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?9h");
        let at = cell_point(&view, &cx, 1, 3);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[M $\"");
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "the release was reported"
        );
        assert_eq!(selection(&view, &cx), (None, false));
    }

    /// S2: the wheel reaches the program for every mouse-reporting mode, in
    /// the mode's encoding: once per row, up before down.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_wheel_reaches_the_program_in_every_mouse_mode(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        let at = cell_point(&view, &cx, 3, 4);
        for (asked, up, down) in [
            (
                &b"\x1b[?1000h\x1b[?1006h"[..],
                &b"\x1b[<64;5;4M"[..],
                &b"\x1b[<65;5;4M"[..],
            ),
            (
                &b"\x1b[?1000h\x1b[?1005h"[..],
                &b"\x1b[M`%$"[..],
                &b"\x1b[Ma%$"[..],
            ),
            (&b"\x1b[?1000h"[..], &b"\x1b[M`%$"[..], &b"\x1b[Ma%$"[..]),
            (&b"\x1b[?9h"[..], &b"\x1b[M`%$"[..], &b"\x1b[Ma%$"[..]),
        ] {
            program_wrote(
                &view,
                &mut cx,
                b"\x1b[?1000l\x1b[?1002l\x1b[?1005l\x1b[?1006l\x1b[?9l",
            );
            program_wrote(&view, &mut cx, asked);
            assert!(super::tests::typed_bytes(&rx).is_empty());
            wheel(&mut cx, at, 2.);
            assert_eq!(
                super::tests::typed_bytes(&rx),
                [up, up].concat(),
                "{asked:?}"
            );
            wheel(&mut cx, at, -1.);
            assert_eq!(super::tests::typed_bytes(&rx), down, "{asked:?}");
        }
    }

    /// S3: with reports on, a plain press goes to the program and starts no
    /// selection; Shift keeps the selection and sends nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn shift_keeps_the_selection_and_sends_nothing(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(
            &view,
            &mut cx,
            b"\x1b[?1000h\x1b[?1002h\x1b[?1006hhello world",
        );
        let from = cell_point(&view, &cx, 0, 0);
        let to = cell_point(&view, &cx, 0, 5);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        assert_eq!(selection(&view, &cx), (None, false), "the press selected");
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        assert_eq!(selection(&view, &cx), (None, false), "the drag selected");
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            super::tests::typed_bytes(&rx),
            [
                b"\x1b[<0;1;1M".as_slice(),
                b"\x1b[<32;6;1M",
                b"\x1b[<0;6;1m"
            ]
            .concat()
        );
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        cx.simulate_mouse_down(from, MouseButton::Left, shift);
        assert!(selection(&view, &cx).0.is_some(), "Shift selects");
        assert!(selection(&view, &cx).1, "the Shift drag is on");
        cx.simulate_mouse_move(to, Some(MouseButton::Left), shift);
        cx.simulate_mouse_up(to, MouseButton::Left, shift);
        cx.run_until_parked();
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "the Shift drag was reported"
        );
        assert_eq!(
            selection(&view, &cx),
            (Some(false), false),
            "the Shift selection stays"
        );
        // A Shift press of another button neither reports nor selects.
        cx.simulate_mouse_down(from, MouseButton::Right, shift);
        cx.simulate_mouse_up(from, MouseButton::Right, shift);
        cx.run_until_parked();
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "Shift and another button reported"
        );
        assert_eq!(selection(&view, &cx), (Some(false), false));
    }

    /// S11: a second press does not take the first one's release from it,
    /// and each release reaches the program for its own button.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_second_press_does_not_take_the_first_release(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let at = cell_point(&view, &cx, 2, 4);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            reports(&rx),
            [
                "\x1b[<0;5;3M",
                "\x1b[<2;5;3M",
                "\x1b[<0;5;3m",
                "\x1b[<2;5;3m",
            ]
        );
    }

    /// S11: a press the program did not hear, as with Shift, drags nothing:
    /// a drag is reported only for a button whose press was reported.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn an_unreported_press_sends_no_drag(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        cx.simulate_mouse_down(cell_point(&view, &cx, 2, 4), MouseButton::Right, shift);
        cx.simulate_mouse_move(
            cell_point(&view, &cx, 2, 6),
            Some(MouseButton::Right),
            shift,
        );
        cx.run_until_parked();
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "a drag of an unreported button"
        );
    }

    /// S11: only the left button's release ends a local selection: another
    /// button released over a drag in progress leaves it going.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn only_the_left_release_ends_a_selection(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"hello world");
        let from = cell_point(&view, &cx, 0, 0);
        let to = cell_point(&view, &cx, 0, 5);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Right, Modifiers::none());
        assert_eq!(
            selection(&view, &cx),
            (Some(false), true),
            "another button's release ended the drag"
        );
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        assert_eq!(selection(&view, &cx), (Some(false), false));
        assert!(super::tests::typed_bytes(&rx).is_empty());
    }

    /// S5: a press of another button while a Shift drag selects is the
    /// program's alone: the selection goes on with the left button.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn another_press_keeps_a_selection_going(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(
            &view,
            &mut cx,
            b"\x1b[?1000h\x1b[?1002h\x1b[?1006hhello world",
        );
        let shift = Modifiers {
            shift: true,
            ..Modifiers::none()
        };
        let text = |cx: &gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.term.lock().selection_to_string())
        };
        cx.simulate_mouse_down(cell_point(&view, &cx, 0, 0), MouseButton::Left, shift);
        cx.simulate_mouse_move(cell_point(&view, &cx, 0, 2), Some(MouseButton::Left), shift);
        let before = text(&cx);
        assert_eq!(before.as_deref(), Some("he"));
        let at = cell_point(&view, &cx, 2, 4);
        cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        assert_eq!(
            selection(&view, &cx),
            (Some(false), true),
            "another button's press ended the drag"
        );
        cx.simulate_mouse_move(cell_point(&view, &cx, 0, 6), Some(MouseButton::Left), shift);
        assert_ne!(
            text(&cx),
            before,
            "the drag no longer extends the selection"
        );
        cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        assert_eq!(
            selection(&view, &cx),
            (Some(false), true),
            "another button's release ended the drag"
        );
        cx.simulate_mouse_up(cell_point(&view, &cx, 0, 6), MouseButton::Left, shift);
        cx.run_until_parked();
        assert_eq!(selection(&view, &cx), (Some(false), false));
        // The left press was local: only the right button reached the program.
        assert_eq!(reports(&rx), ["\x1b[<2;5;3M", "\x1b[<2;5;3m"]);
    }

    /// S6: the program off the mouse between a press and its release, the
    /// release is not sent: no report is owed where no mode asks for one.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn no_release_reaches_the_program_once_reporting_is_off(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let at = cell_point(&view, &cx, 2, 4);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[<0;5;3M");
        program_wrote(&view, &mut cx, b"\x1b[?1000l\x1b[?1002l\x1b[?1006l");
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "a release was reported with the mouse off"
        );
        assert_eq!(selection(&view, &cx), (None, false));
    }

    /// S12: in all-motion mode (1003), where the engine sets no drag flag, a
    /// held button still drags.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_drag_reaches_the_program_in_all_motion_mode(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1003h\x1b[?1006h");
        cx.simulate_mouse_down(
            cell_point(&view, &cx, 2, 4),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_move(
            cell_point(&view, &cx, 2, 6),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            cell_point(&view, &cx, 2, 6),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(
            reports(&rx),
            ["\x1b[<0;5;3M", "\x1b[<32;7;3M", "\x1b[<0;7;3m"]
        );
    }

    /// S13: a drag is reported once per cell within a gesture, and a new
    /// gesture reports its first move even where the last one ended.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_new_drag_reports_its_first_move(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1002h\x1b[?1006h");
        let from = cell_point(&view, &cx, 2, 4);
        let to = cell_point(&view, &cx, 2, 6);
        for _ in 0..2 {
            cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
            cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        }
        cx.run_until_parked();
        assert_eq!(
            reports(&rx),
            [
                "\x1b[<0;5;3M",
                "\x1b[<32;7;3M",
                "\x1b[<0;7;3m",
                "\x1b[<0;5;3M",
                "\x1b[<32;7;3M",
                "\x1b[<0;7;3m",
            ]
        );
    }

    /// S14: a release where the normal encoding has nothing to say goes at
    /// the cell the program last heard for the button, so no press is left
    /// without its release.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_release_past_the_encoding_goes_to_the_last_reported_cell(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"\x1b[?1000h");
        let from = cell_point(&view, &cx, 2, 222);
        let to = cell_point(&view, &cx, 2, 223);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[M \xff#");
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[M#\xff#");
    }

    /// S19: a wheel tick the encoding cannot hold is the pane's own: on the
    /// main screen it scrolls the scrollback instead of being dropped.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_wheel_tick_past_the_encoding_scrolls_the_scrollback(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        // More rows than the screen holds, so there is a scrollback.
        let mut rows = String::new();
        for n in 0..200 {
            rows.push_str(&format!("row {n}\r\n"));
        }
        program_wrote(&view, &mut cx, rows.as_bytes());
        program_wrote(&view, &mut cx, b"\x1b[?1000h");
        let offset = |cx: &gpui::VisualTestContext| {
            view.read_with(cx, |view, _| view.term.lock().display_offset())
        };
        assert_eq!(offset(&cx), 0);
        assert!(
            view.read_with(&cx, |view, _| view.term.lock().history_size()) > 0,
            "no scrollback to scroll"
        );
        let past = cell_point(&view, &cx, 2, 223);
        let within = cell_point(&view, &cx, 2, 222);
        wheel(&mut cx, past, 1.);
        assert!(super::tests::typed_bytes(&rx).is_empty());
        assert_eq!(offset(&cx), 1, "the wheel tick was dropped");
        // Within the encoding, the tick is the program's, and the pane stays.
        wheel(&mut cx, within, 1.);
        assert_eq!(offset(&cx), 1);
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[M\x60\xff#");
    }

    /// S3: with no mouse reporting, a press selects as it always did and
    /// nothing is sent.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn without_reports_a_press_selects_and_sends_nothing(cx: &mut gpui::TestAppContext) {
        let (view, mut cx, rx) = reporting_pane(cx);
        program_wrote(&view, &mut cx, b"hello world");
        let from = cell_point(&view, &cx, 0, 0);
        let to = cell_point(&view, &cx, 0, 5);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        assert_eq!(selection(&view, &cx), (Some(false), true));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(selection(&view, &cx), (Some(false), false));
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "a selection was sent"
        );
    }

    /// S4: on the alternate screen with no mouse reporting, the wheel sends
    /// the arrow keys without `?1007h`, honoring the application cursor
    /// mode; with reports on the wheel is the program's (S2), and on the
    /// main screen nothing is sent.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_wheel_sends_arrows_on_the_alternate_screen_without_alternate_scroll(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, mut cx, rx) = reporting_pane(cx);
        let origin = cell_point(&view, &cx, 0, 0);
        wheel(&mut cx, origin, 2.);
        assert!(
            super::tests::typed_bytes(&rx).is_empty(),
            "the main screen sent keys"
        );
        // The engine sets it on entering the alternate screen: off again.
        program_wrote(&view, &mut cx, b"\x1b[?1049h\x1b[?1007l");
        let modes = view.read_with(&cx, |view, _| view.modes());
        assert!(modes.contains(super::Mode::ALT_SCREEN));
        assert!(!modes.contains(super::Mode::ALTERNATE_SCROLL));
        let at = cell_point(&view, &cx, 2, 4);
        wheel(&mut cx, at, 2.);
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[A\x1b[A");
        wheel(&mut cx, at, -1.);
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1b[B");
        program_wrote(&view, &mut cx, b"\x1b[?1h");
        wheel(&mut cx, at, 1.);
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1bOA");
        wheel(&mut cx, at, -1.);
        assert_eq!(super::tests::typed_bytes(&rx), b"\x1bOB");
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1006h");
        wheel(&mut cx, at, 1.);
        assert_eq!(
            super::tests::typed_bytes(&rx),
            b"\x1b[<64;5;3M",
            "with reports the wheel is a report"
        );
    }

    /// A scratch folder with the files a line names: `src/main.rs`, a
    /// `notes` folder and `page.html`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn linked_folder() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("gs-terminal-click-{}-{n}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("notes")).unwrap();
        std::fs::write(dir.join("src/main.rs"), b"fn main() {}\n").unwrap();
        std::fs::write(dir.join("page.html"), b"<p>page</p>").unwrap();
        dir
    }

    /// The row the link tests write: the paths in it, and one that is not.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    const LINKED_ROW: &str = "see src/main.rs:12, notes/, page.html and nope/missing.rs here";

    type Told = std::rc::Rc<std::cell::RefCell<Vec<super::TerminalEvent>>>;

    /// A pane whose shell's folder is `dir`, showing the row, with what it
    /// tells its host.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn linked_pane(
        cx: &mut gpui::TestAppContext,
        dir: &std::path::Path,
    ) -> (
        Entity<super::TerminalView>,
        VisualTestContext,
        rio_vt::corcovado::channel::Receiver<rio_vt::event::Msg>,
        Told,
    ) {
        let (view, mut cx, rx) = reporting_pane(cx);
        let events: Told = Default::default();
        let told = events.clone();
        // The host's ear on the pane: kept for the test.
        std::mem::forget(cx.update(|_, cx| {
            cx.subscribe(&view, move |_, event: &super::TerminalEvent, _| {
                told.borrow_mut().push(event.clone())
            })
        }));
        program_wrote(&view, &mut cx, LINKED_ROW.as_bytes());
        cx.run_until_parked();
        in_folder(&view, &mut cx, dir);
        (view, cx, rx, events)
    }

    /// The shell's folder as `dir`, and a frame drawn with it: a write made
    /// the pane read the shell's real folder, which the test's shell has
    /// elsewhere.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn in_folder(
        view: &Entity<super::TerminalView>,
        cx: &mut VisualTestContext,
        dir: &std::path::Path,
    ) {
        view.update(cx, |view, cx| {
            view.shell_folder = Some(dir.to_path_buf());
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// The point at the middle of `text` on row 0.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn on(
        text: &str,
        cx: &VisualTestContext,
        view: &Entity<super::TerminalView>,
    ) -> gpui::Point<gpui::Pixels> {
        let column = LINKED_ROW.find(text).unwrap() + text.len() / 2;
        cell_point(view, cx, 0, column)
    }

    /// The labels of the link menu's entries as the pane draws them on this
    /// system: a file's, or a folder's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn link_menu_labels(dir: bool, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| super::link_menu::labels(dir, System::here(), cx))
    }

    /// Whether the pane's link menu has the keyboard focus.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn link_menu_focused(view: &Entity<super::TerminalView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            view.read_with(cx, |view, cx| {
                view.link_menu
                    .as_ref()
                    .is_some_and(|open| open.menu.focus_handle(cx).is_focused(window))
            })
        })
    }

    /// S12: the pointer on a link shows its menu: three entries for a file,
    /// the last named for this system; it opens under the link without the
    /// keyboard (PR #1310, round 4), which the pointer entering it gives
    /// it, stays while the pointer is on it, follows the pointer to
    /// another link, and closes off the links and with the pane.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_link_under_the_pointer_shows_its_menu(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let reveal = match System::here() {
            System::Macos => "Reveal in Finder",
            System::Windows => "Reveal in File Explorer",
            System::Linux => "Reveal in File Manager",
        };
        assert_eq!(
            link_menu_labels(false, &mut cx),
            ["Open file", "Open with default app", reveal],
            "a file's three entries"
        );
        let open = |cx: &VisualTestContext| {
            view.read_with(cx, |view, _| view.link_menu.as_ref().map(|open| open.link))
        };
        assert_eq!(open(&cx), None, "no menu without the pointer on a link");

        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(0), "the menu is open for the link");
        let menu = cx
            .debug_bounds("terminal-link-menu")
            .expect("the menu is drawn");
        // Under the link, from its left edge, holding the focus.
        view.read_with(&cx, |view, _| {
            let (link, bounds) = super::hovered_path(&view.link_bounds.borrow(), at).unwrap();
            assert_eq!(link, 0);
            assert_eq!(
                view.link_menu.as_ref().unwrap().position,
                point(bounds.left(), bounds.bottom())
            );
            assert_eq!(menu.origin, point(bounds.left(), bounds.bottom()));
        });
        assert!(
            !link_menu_focused(&view, &mut cx),
            "the pointer resting on the link takes the keyboard from nobody"
        );
        enter_link_menu(&mut cx);
        assert!(
            link_menu_focused(&view, &mut cx),
            "the pointer on it gives it"
        );
        cx.simulate_mouse_move(menu.center(), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(0), "the pointer on the menu keeps it open");

        // Further than a row from the menu: within that, it stays.
        let nowhere = cell_point(&view, &cx, 6, 40);
        cx.simulate_mouse_move(nowhere, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), None, "it closes off the links and the menu");

        let other = on("page.html", &cx, &view);
        cx.simulate_mouse_move(other, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(2), "it follows the pointer to another link");
        cx.simulate_mouse_move(point(px(-200.), px(-200.)), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            open(&cx),
            None,
            "it closes with the pointer leaving the pane"
        );
        assert!(
            !link_menu_focused(&view, &mut cx),
            "nothing stays focused on it"
        );
        assert!(events.borrow().is_empty(), "hovering opens nothing");
        assert!(reports(&rx).is_empty(), "nothing went to the program");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S12: a folder's menu has no "Open file": the system's opener and the
    /// file manager, in that order, and it opens under the folder's link.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_folder_links_menu_has_no_open_file_entry(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, _rx, events) = linked_pane(cx, &dir);
        let reveal = match System::here() {
            System::Macos => "Reveal in Finder",
            System::Windows => "Reveal in File Explorer",
            System::Linux => "Reveal in File Manager",
        };
        assert_eq!(
            link_menu_labels(true, &mut cx),
            ["Open with default app", reveal],
            "a folder's two entries"
        );
        let at = on("notes/", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            let open = view.link_menu.as_ref().expect("the folder has a menu");
            assert_eq!(open.link, 1);
            assert!(
                view.links
                    .borrow()
                    .span(open.link)
                    .is_some_and(|span| span.dir)
            );
        });
        assert!(
            cx.debug_bounds("terminal-link-menu").is_some(),
            "it is drawn"
        );
        assert!(events.borrow().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S12: the menu's keys choose: the arrows move the highlight, wrapping
    /// around, Enter chooses "Open file" and tells the host to open the file
    /// at its line; Escape closes without choosing; none of it reaches the
    /// program, and the focus returns to the pane.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_link_menus_keys_choose_and_send_nothing_to_the_program(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let at = on("src/main.rs", &cx, &view);
        let closed =
            |cx: &VisualTestContext| view.read_with(cx, |view, _| view.link_menu.is_none());
        // S13: the current entry is drawn in the brand rose.
        let rose_on = |cx: &VisualTestContext| {
            view.read_with(cx, |view, cx| {
                view.link_menu
                    .as_ref()
                    .and_then(|open| open.menu.read(cx).highlighted())
                    .is_some_and(|_| {
                        super::link_menu::entry_background(true) == Some(crate::shared::ui::petal())
                    })
            })
        };
        // From nothing highlighted, Down goes through the entries: two for a
        // source file, whose menu has no entry for the system's opener (S16
        // of PR #1310), and back to the first, which Enter chooses.
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx));
        // Back onto the link, off the entries: the keyboard returns to the
        // pane (PR #1310, review round 5); entering the menu again gives it
        // the keyboard.
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert!(
            !link_menu_focused(&view, &mut cx),
            "the menu gave the keyboard back"
        );
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx), "entering takes it again");
        // From nothing highlighted, Down goes to the first entry.
        if !rose_on(&cx) {
            cx.simulate_keystrokes("down");
            cx.run_until_parked();
        }
        assert!(
            rose_on(&cx),
            "the first entry's highlight is drawn in the brand rose"
        );
        // Down from the first goes through the two and wraps back to it,
        // which Enter chooses.
        cx.simulate_keystrokes("down down enter");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: dir.join("src/main.rs"),
                line: Some(12),
            }],
            "Down went round the two entries to the first, and Enter chose it"
        );
        assert!(closed(&cx), "choosing closes the menu");
        assert!(
            !link_menu_focused(&view, &mut cx),
            "the focus left the menu"
        );
        assert!(
            reports(&rx).is_empty(),
            "the arrows and Enter reached no program"
        );

        // From nothing highlighted, Up starts at the last entry.
        events.borrow_mut().clear();
        cx.simulate_mouse_move(on("page.html", &cx, &view), None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx));
        cx.simulate_keystrokes("up up up enter");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: dir.join("page.html"),
                line: None,
            }],
            "Up started at the last entry and wrapped round to the first"
        );
        assert!(closed(&cx));
        assert!(
            reports(&rx).is_empty(),
            "the arrows and Enter reached no program"
        );

        // Escape closes without choosing.
        events.borrow_mut().clear();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(closed(&cx), "Escape closes the menu");
        assert!(events.borrow().is_empty(), "and chooses nothing");
        assert!(reports(&rx).is_empty(), "the Escape reached no program");
        // The pane has the keyboard back: a key goes to the program again.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(reports(&rx), ["\x1b"], "the pane has its keys back");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S12: the pointer travels from the link to the menu, off the link's
    /// bounds on the way, and the menu stays open; a click on its first
    /// entry chooses it: "Open file" tells the host to open the file
    /// at its line, and the click is neither a selection in the pane nor the
    /// program's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_click_on_the_link_menus_first_entry_opens_the_file(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1006h");
        in_folder(&view, &mut cx, &dir);
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        let menu = cx.debug_bounds("terminal-link-menu").unwrap();
        // The first entry: one item height below the menu's top.
        let entry = point(menu.left() + px(24.), menu.top() + px(17.));
        assert!(menu.contains(&entry), "the entry is on the menu");
        // The pointer travels from the link to the entry, leaving the link's
        // bounds on the way: the menu stays open for the click.
        for part in [0.25, 0.5, 0.75] {
            cx.simulate_mouse_move(at + (entry - at) * part, None, Modifiers::none());
            cx.run_until_parked();
            assert!(
                view.read_with(&cx, |view, _| view.link_menu.is_some()),
                "the menu stays open on the way to it, at {part}"
            );
        }
        assert!(
            !view.read_with(&cx, |view, _| {
                super::hovered_path(&view.link_bounds.borrow(), entry).is_some()
            }),
            "the entry is off the link"
        );
        cx.simulate_mouse_move(entry, None, Modifiers::none());
        cx.simulate_mouse_down(entry, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(entry, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: dir.join("src/main.rs"),
                line: Some(12),
            }],
            "the click on \"Open file\" opened the file"
        );
        assert!(reports(&rx).is_empty(), "the click was not the program's");
        assert_eq!(selection(&view, &cx), (None, false), "nor a selection");
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_none()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The menu of a long link opens by the pointer, follows it along the
    /// link, stays on the way down to its entry, closes far from it and
    /// stays inside the window.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_long_links_menu_opens_by_the_pointer_and_can_be_reached(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let url = format!("https://e.com/{}", "a".repeat(136));
        let (view, mut cx, _rx, _events) = linked_pane(cx, &dir);
        program_wrote(&view, &mut cx, format!("\r\nsee {url} now").as_bytes());
        in_folder(&view, &mut cx, &dir);
        cx.simulate_resize(gpui::size(px(330.), px(400.)));
        in_folder(&view, &mut cx, &dir);
        let open = |cx: &VisualTestContext| view.read_with(cx, |view, _| view.link_menu.is_some());
        let menu = |cx: &mut VisualTestContext| {
            cx.debug_bounds("terminal-link-menu")
                .expect("the menu is drawn")
        };
        let hover = |cx: &mut VisualTestContext, at| {
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
        };
        let width = cx.update(|window, _| window.viewport_size().width);
        // The link's own box: the narrower window moved its row.
        let link = view.read_with(&cx, |view, _| view.link_bounds.borrow()[0].0);
        let on_column =
            |column: usize| point(link.left() + px(2. * (column - 4) as f32), link.center().y);

        // Near the right end: by the pointer, inside the window.
        let right = on_column(150);
        hover(&mut cx, right);
        let drawn = menu(&mut cx);
        assert!(
            drawn.left() <= right.x && right.x <= drawn.right(),
            "{drawn:?} {right:?}"
        );
        assert!(drawn.right() <= width, "{drawn:?} {width:?}");

        // Along the link it moves with the pointer.
        let left = on_column(20);
        hover(&mut cx, left);
        let drawn = menu(&mut cx);
        assert!(
            drawn.left() <= left.x && left.x <= drawn.right(),
            "{drawn:?} {left:?}"
        );
        let middle = on_column(90);
        hover(&mut cx, middle);
        let drawn = menu(&mut cx);
        assert!(
            drawn.left() < middle.x && middle.x < drawn.right(),
            "{drawn:?} {middle:?}"
        );

        // Straight down, a few pixels at a time, to the entry.
        let mut at = middle;
        while at.y < drawn.top() + px(17.) {
            at.y += px(3.);
            hover(&mut cx, at);
            assert!(open(&cx), "open at {at:?}");
        }
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), Some(url));

        // Beside the menu, within a row of it, it stays; far away it closes.
        hover(&mut cx, middle);
        let drawn = menu(&mut cx);
        hover(&mut cx, point(drawn.left() - px(6.), drawn.top() + px(6.)));
        assert!(open(&cx), "within a row of the menu");
        let far = on_column(20) + point(px(0.), px(192.));
        hover(&mut cx, far);
        assert!(!open(&cx), "far from it");

        // A link that is no longer there takes its menu with it.
        hover(&mut cx, middle);
        assert!(open(&cx));
        program_wrote(&view, &mut cx, b"\x1b[2J");
        in_folder(&view, &mut cx, &dir);
        assert!(!open(&cx), "its link is gone");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A pane with a web link on row 1, its menu open under the pointer.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn open_web_menu(
        cx: &mut gpui::TestAppContext,
        dir: &std::path::Path,
    ) -> (Entity<super::TerminalView>, VisualTestContext) {
        let (view, mut cx, _rx, _events) = linked_pane(cx, dir);
        program_wrote(&view, &mut cx, b"\r\nsee https://e.com/a now");
        in_folder(&view, &mut cx, dir);
        let at = cell_point(&view, &cx, 1, 10);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_some()));
        (view, cx)
    }

    /// With the pointer resting off the link, beside its menu or on it, a
    /// link the program cleared takes its menu with it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_cleared_link_closes_the_menu_the_pointer_rests_by(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        for on_menu in [false, true] {
            let (view, mut cx) = open_web_menu(cx, &dir);
            let drawn = cx
                .debug_bounds("terminal-link-menu")
                .expect("the menu is drawn");
            let at = if on_menu {
                drawn.center()
            } else {
                point(drawn.center().x, drawn.bottom() + px(6.))
            };
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
            let open =
                |cx: &VisualTestContext| view.read_with(cx, |view, _| view.link_menu.is_some());
            // Redrawn as it was, the menu stays.
            in_folder(&view, &mut cx, &dir);
            assert!(open(&cx), "on the menu: {on_menu}");
            program_wrote(&view, &mut cx, b"\x1b[2J");
            in_folder(&view, &mut cx, &dir);
            assert!(!open(&cx), "on the menu: {on_menu}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A link redrawn concealed (SGR 8) has nothing to see or point at: its
    /// menu closes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_concealed_link_closes_its_menu(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx) = open_web_menu(cx, &dir);
        program_wrote(
            &view,
            &mut cx,
            b"\x1b[2;1H\x1b[8msee https://e.com/a now\x1b[0m",
        );
        in_folder(&view, &mut cx, &dir);
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_none()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The labels of the open link menu's entries, as the pane built them.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn open_link_menu_labels(
        view: &Entity<super::TerminalView>,
        cx: &VisualTestContext,
    ) -> Vec<String> {
        view.read_with(cx, |view, cx| {
            view.link_menu.as_ref().map_or_else(Vec::new, |open| {
                open.menu
                    .read(cx)
                    .labels()
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            })
        })
    }

    /// PR #1310, round 5 (S2, S3, S5): a bare web address on the row is a
    /// web link: under the pointer it shows a menu of one entry, "Open
    /// link", and a plain click opens the address through the app's URL
    /// opener, telling the host nothing and the program nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_web_address_shows_a_menu_of_open_link_and_a_click_opens_it(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let url = "https://e.com/a";
        program_wrote(&view, &mut cx, format!("\r\nsee {url} now").as_bytes());
        in_folder(&view, &mut cx, &dir);
        view.read_with(&cx, |view, _| {
            let links = view.links.borrow();
            let web = (0..8).find_map(|link| {
                links
                    .span(link)
                    .filter(|span| span.target() == super::links::Target::Web(url.to_string()))
                    .map(|span| (link, span))
            });
            let (_, span) = web.expect("the address is a web link");
            assert_eq!(span.parts, [(1, 4, url.chars().count())], "on its cells");
        });
        let at = cell_point(&view, &cx, 1, 4 + url.len() / 2);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            open_link_menu_labels(&view, &cx),
            ["Open link"],
            "the web link's menu has one entry"
        );
        assert!(
            cx.debug_bounds("terminal-link-menu").is_some(),
            "it is drawn"
        );
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.opened_url().as_deref(),
            Some(url),
            "the click opened the address in the browser"
        );
        assert!(events.borrow().is_empty(), "the host was told nothing");
        assert!(reports(&rx).is_empty(), "the click was not the program's");
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_none()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// PR #1310, round 6: the OSC 8 links of an unchanged pane are not
    /// added again on every repaint: the links each frame draws stay as many.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_osc_8_links_of_an_unchanged_pane_do_not_grow_with_repaints(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, _rx, _events) = linked_pane(cx, &dir);
        program_wrote(
            &view,
            &mut cx,
            b"\x1b[2;1H\x1b]8;;https://e.com/a\x07text\x1b]8;;\x07 ",
        );
        cx.run_until_parked();
        let drawn = |view: &Entity<super::TerminalView>, cx: &mut VisualTestContext| {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
            view.read_with(cx, |view, _| view.link_bounds.borrow().len())
        };
        let counts: Vec<usize> = (0..4).map(|_| drawn(&view, &mut cx)).collect();
        assert!(counts[0] > 0, "the pane's links are drawn");
        assert_eq!(counts, [counts[0]; 4], "as many on every repaint");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// PR #1310, round 5 (S2, S5): a program's OSC 8 hyperlink is a web
    /// link on its cells, to its URI, whichever the scheme; a changed URI on
    /// the same text is other rows, so its links are read again; and its
    /// menu's entry opens it in the browser for `https` only, opening
    /// nothing for another scheme.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn an_osc_8_link_opens_in_the_browser_for_http_schemes_only(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let linked = |uri: &str, word: &str, row: usize| {
            format!("\x1b[{row};1H\x1b]8;;{uri}\x07{word}\x1b]8;;\x07 ")
        };
        let web_link = |view: &Entity<super::TerminalView>, cx: &VisualTestContext, uri: &str| {
            view.read_with(cx, |view, _| {
                let links = view.links.borrow();
                (0..8).find_map(|link| {
                    links
                        .span(link)
                        .filter(|span| span.target() == super::links::Target::Web(uri.to_string()))
                        .map(|span| (link, span))
                })
            })
        };
        let rows_key = |view: &Entity<super::TerminalView>, cx: &VisualTestContext| {
            view.read_with(cx, |view, _| {
                super::card::spans_key(&view.term.lock().visible_rows(), &[])
            })
        };
        let click = |cx: &mut VisualTestContext, at: gpui::Point<gpui::Pixels>| {
            cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
            cx.run_until_parked();
        };

        // Another scheme: a link with its menu, whose entry opens nothing.
        program_wrote(
            &view,
            &mut cx,
            linked("ftp://e.com/f", "word", 2).as_bytes(),
        );
        in_folder(&view, &mut cx, &dir);
        let (_, span) = web_link(&view, &cx, "ftp://e.com/f").expect("a link of any scheme");
        assert_eq!(span.parts, [(1, 0, 4)], "on the word's cells alone");
        let at = cell_point(&view, &cx, 1, 1);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            open_link_menu_labels(&view, &cx),
            ["Open link"],
            "its menu has the entry too"
        );
        click(&mut cx, at);
        assert_eq!(cx.opened_url(), None, "another scheme opens nothing");
        assert!(events.borrow().is_empty(), "and tells the host nothing");
        assert!(reports(&rx).is_empty(), "and the program nothing");

        program_wrote(
            &view,
            &mut cx,
            linked("https://e.com/a", "text", 3).as_bytes(),
        );
        in_folder(&view, &mut cx, &dir);
        let before = rows_key(&view, &cx);
        let (link, span) = web_link(&view, &cx, "https://e.com/a").expect("the URI's link");
        assert_eq!(span.parts, [(2, 0, 4)]);
        cx.simulate_mouse_move(cell_point(&view, &cx, 2, 2), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(&cx, |view, _| view.link_menu.as_ref().map(|open| open.link)),
            Some(link),
            "the menu is for the OSC 8 link"
        );
        let again = cell_point(&view, &cx, 2, 2);
        click(&mut cx, again);
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://e.com/a"),
            "the click opened the URI in the browser"
        );

        // The same text under another URI is other rows.
        program_wrote(
            &view,
            &mut cx,
            linked("https://e.com/b", "text", 3).as_bytes(),
        );
        assert_ne!(
            rows_key(&view, &cx),
            before,
            "a changed hyperlink on identical text is a rescan"
        );
        assert!(
            web_link(&view, &cx, "https://e.com/b").is_none(),
            "not read again until a frame"
        );
        in_folder(&view, &mut cx, &dir);
        assert!(
            web_link(&view, &cx, "https://e.com/b").is_some(),
            "read again by the frame"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S10: a link spelled as a full path to a file outside the pane's folder
    /// and outside the project is a link, and a click on it opens that file
    /// at its line.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_full_path_to_a_file_outside_the_project_is_a_link_that_opens_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        // Another scratch folder, beyond the pane's: its file, named in
        // full on the row below the others.
        let outside =
            std::env::temp_dir().join(format!("gs-terminal-outside-{}", std::process::id()));
        std::fs::create_dir_all(outside.join("src")).unwrap();
        std::fs::write(outside.join("src/lib.rs"), b"pub fn f() {}\n").unwrap();
        let path = format!("{}/src/lib.rs:7", outside.display());
        let row = format!("\r\n{path} here");
        program_wrote(&view, &mut cx, row.as_bytes());
        in_folder(&view, &mut cx, &dir);
        view.read_with(&cx, |view, _| {
            assert_eq!(
                view.link_bounds.borrow().len(),
                4,
                "the full path is a link too"
            );
        });
        let at = cell_point(&view, &cx, 1, path.len() / 2);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(&cx, |view, _| view.hovered_link.get()),
            Some(3),
            "the pointer is on the full path's link"
        );
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: outside.join("src/lib.rs"),
                line: Some(7),
            }],
            "the click opens the file where it is"
        );
        assert!(reports(&rx).is_empty(), "nothing went to the program");
        std::fs::remove_dir_all(&outside).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S5, S6, S7: a click on a file the row names tells the host to open
    /// it at its line and selects nothing; the pointer on it makes it the
    /// hovered link; a path that exists nowhere is not a link.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_click_on_a_file_link_opens_it_at_its_line(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(view.hovered_link.get(), Some(0), "the pointer is on a link");
            assert_eq!(view.link_bounds.borrow().len(), 3, "three links in the row");
        });
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        assert_eq!(
            selection(&view, &cx),
            (Some(true), true),
            "a press selects, empty"
        );
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: dir.join("src/main.rs"),
                line: Some(12),
            }]
        );
        assert_eq!(
            selection(&view, &cx),
            (None, false),
            "the click left no selection"
        );
        assert!(reports(&rx).is_empty(), "nothing went to the program");

        let nowhere = on("nope/missing.rs", &cx, &view);
        cx.simulate_mouse_move(nowhere, None, Modifiers::none());
        cx.simulate_mouse_down(nowhere, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(nowhere, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            events.borrow().len(),
            1,
            "a path that exists nowhere is not a link"
        );
        view.read_with(&cx, |view, _| assert_eq!(view.hovered_link.get(), None));
        assert_eq!(selection(&view, &cx), (None, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S11 (orca-hyperlinks T8): the disk is asked off the UI thread. A
    /// frame whose row names a path it has no answer for has no link there
    /// yet; the batch is answered in the background, and the frame after it
    /// has the link, which a click opens.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_link_is_asked_off_the_ui_thread_and_links_the_next_frame(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        std::fs::create_dir_all(dir.join("new")).unwrap();
        std::fs::write(dir.join("new/file.rs"), b"fn f() {}\n").unwrap();
        program_wrote(&view, &mut cx, b"\r\nsee new/file.rs here");
        // One frame, and nothing after it: the batch is asked, not answered.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(&cx, |view, _| {
            assert_eq!(
                view.link_bounds.borrow().len(),
                3,
                "the new path is no link until the disk answered"
            )
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(
                view.link_bounds.borrow().len(),
                4,
                "the frame after the answers has the link"
            )
        });
        let at = cell_point(&view, &cx, 1, "see new/fi".len());
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            view.read_with(&cx, |view, _| view.hovered_link.get()),
            Some(3),
            "the pointer is on the new link"
        );
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: dir.join("new/file.rs"),
                line: None,
            }],
            "the click opens the file"
        );
        assert!(reports(&rx).is_empty(), "nothing went to the program");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S5: a path the program wrapped itself, with no wrap flag and a gutter
    /// on each row (one cell, then a space), is a link
    /// over both rows: the pointer on the second row is on it, with its
    /// menu, and a click there opens the file at its line.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_path_the_program_wrapped_itself_is_a_link_over_both_rows(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let columns = view.read_with(&cx, |view, _| view.term.lock().columns());
        // A file whose path, padded
        // in folders of 16 letters, after the gutter and "read  ", runs up to
        // where a label to the right of the same row starts: the row ends well
        // before its last column. It goes on the empty row below the linked
        // one, behind the same gutter.
        let label = "ctrl+o to expand";
        let short = format!("{}/main.rs:12", dir.display()).len();
        let shown = columns - label.len() - 15;
        assert!(shown > short + 32, "the pane is wide enough: {columns}");
        let mut file = dir.clone();
        for depth in 0..(shown - short).div_ceil(16) {
            file.push("x".repeat((shown - short).saturating_sub(depth * 16).min(16)));
        }
        std::fs::create_dir_all(&file).unwrap();
        std::fs::write(file.join("main.rs"), b"fn main() {}\n").unwrap();
        let path = format!("{}/main.rs:12", file.display());
        let first = format!(" ▎ read  {}  {label}", &path[..shown]);
        let rest = &path[shown..];
        assert!(
            first.len() < columns - 1,
            "the row ends before its last column"
        );
        let wrote = format!("\r\n{first}\r\n ▎ {rest} here");
        program_wrote(&view, &mut cx, wrote.as_bytes());
        in_folder(&view, &mut cx, &dir);
        view.read_with(&cx, |view, _| {
            let term = view.term.lock();
            assert!(
                !term.grid[rio_vt::crosswords::pos::Line(1)]
                    .inner
                    .last()
                    .is_some_and(|square| square.wrapline()),
                "the first row carries no wrap flag"
            );
            assert_eq!(
                view.link_bounds.borrow().len(),
                // One per row of the wrapped link, and one per other link.
                5,
                "the wrapped path is a link over both rows"
            );
        });
        // The gutter of the second row is no link: no hover, no menu.
        let gutter = cell_point(&view, &cx, 2, 1);
        cx.simulate_mouse_move(gutter, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(view.hovered_link.get(), None, "the gutter is no link");
            assert!(view.link_menu.is_none(), "and shows no menu");
        });
        let at = cell_point(&view, &cx, 2, 3 + rest.len() / 2);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            let hovered = view
                .hovered_link
                .get()
                .and_then(|index| view.links.borrow().span(index));
            assert_eq!(
                hovered.map(|span| span.path),
                Some(file.join("main.rs")),
                "the second row is the link"
            );
            assert!(view.link_menu.is_some(), "with its menu");
        });
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: file.join("main.rs"),
                line: Some(12),
            }],
            "the click on the second row opens the file"
        );
        assert!(reports(&rx).is_empty(), "nothing went to the program");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S6, S1: with mouse reporting on, a click on a link is the program's,
    /// and opens nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_click_on_a_link_with_mouse_reporting_goes_to_the_program(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1006h");
        in_folder(&view, &mut cx, &dir);
        view.read_with(&cx, |view, _| {
            assert_eq!(view.link_bounds.borrow().len(), 3)
        });
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        // The middle of the link, as the program counts columns (from 1).
        let column = LINKED_ROW.find("src/main.rs").unwrap() + "src/main.rs".len() / 2 + 1;
        assert_eq!(
            reports(&rx),
            [
                format!("\x1b[<0;{column};1M"),
                format!("\x1b[<0;{column};1m"),
            ]
        );
        assert!(events.borrow().is_empty(), "nothing opened");
        assert_eq!(selection(&view, &cx), (None, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S12, S1: with mouse reporting on, a press on a link with Cmd or Ctrl
    /// held is the program's, as any press: a report is written, nothing
    /// opens, and the menu over the link closes with the press.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_cmd_or_ctrl_press_on_a_link_with_mouse_reporting_goes_to_the_program(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        for modifier in [Modifiers::command(), Modifiers::control()] {
            let (view, mut cx, rx, events) = linked_pane(cx, &dir);
            program_wrote(&view, &mut cx, b"\x1b[?1000h\x1b[?1006h");
            in_folder(&view, &mut cx, &dir);
            let at = on("src/main.rs", &cx, &view);
            cx.simulate_mouse_move(at, None, Modifiers::none());
            cx.run_until_parked();
            assert!(
                view.read_with(&cx, |view, _| view.link_menu.is_some()),
                "the menu is over the link"
            );
            cx.simulate_mouse_down(at, MouseButton::Left, modifier);
            cx.simulate_mouse_up(at, MouseButton::Left, modifier);
            cx.run_until_parked();
            // The middle of the link, as the program counts columns (from 1);
            // Ctrl adds its bit, Cmd none.
            let column = LINKED_ROW.find("src/main.rs").unwrap() + "src/main.rs".len() / 2 + 1;
            let bits = u8::from(modifier.control) * 16;
            assert_eq!(
                reports(&rx),
                [
                    format!("\x1b[<{bits};{column};1M"),
                    format!("\x1b[<{bits};{column};1m"),
                ],
                "the press with {modifier:?} went to the program"
            );
            assert!(events.borrow().is_empty(), "nothing opened");
            assert_eq!(selection(&view, &cx), (None, false));
            assert!(
                view.read_with(&cx, |view, _| view.link_menu.is_none()),
                "the press closed the menu"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S6: a drag that starts on a link selects text and opens nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_drag_from_a_link_selects_and_opens_nothing(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let from = on("src/main.rs", &cx, &view);
        let to = on("page.html", &cx, &view);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            selection(&view, &cx),
            (Some(false), false),
            "the drag selected"
        );
        assert!(events.borrow().is_empty(), "a drag opens nothing");
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S7: a link's cells are underlined in their own color, and in the
    /// accent while the pointer is on the link; the rest of the row is not.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_link_is_underlined_and_takes_the_accent_under_the_pointer(cx: &mut gpui::TestAppContext) {
        use super::{ImageStore, PastedPaths, PathSpans, build_frame};
        let dir = linked_folder();
        let (view, cx, _rx, _events) = linked_pane(cx, &dir);
        // (color, underlined) of each cell of row 0, as the frame paints it.
        let painted = |hovered: Option<usize>| {
            view.read_with(&cx, |view, _| {
                let metrics = view.cell.as_ref().unwrap().2;
                let frame = build_frame(
                    &mut view.term.lock(),
                    &mut ImageStore::default(),
                    &mut Paths {
                        pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                        links: &mut Links::in_folder(Some(dir.clone())),
                    },
                    Pointer {
                        link: hovered,
                        ..Default::default()
                    },
                    point(px(0.), px(0.)),
                    metrics,
                    true,
                );
                assert_eq!(frame.link_bounds.len(), 3);
                let width = metrics.size.width;
                let shown = |text: &str| width * text.chars().count() as f32;
                assert_eq!(
                    frame
                        .link_bounds
                        .iter()
                        .map(|(bounds, link)| (bounds.size.width, *link))
                        .collect::<Vec<_>>(),
                    [
                        (shown("src/main.rs:12"), 0),
                        (shown("notes/"), 1),
                        (shown("page.html"), 2),
                    ]
                );
                let mut cells: Vec<Option<(gpui_kit::Hsla, bool)>> = vec![None; LINKED_ROW.len()];
                for batch in &frame.batches {
                    if batch.row != 0 {
                        continue;
                    }
                    let mut at = batch.col;
                    for run in &batch.runs {
                        for _ in 0..run.len {
                            if cells[at].is_none() {
                                cells[at] = Some((run.color, run.underline.is_some()));
                            }
                            at += 1;
                        }
                    }
                }
                cells
            })
        };
        // What `text` is painted in.
        let over = |cells: &[Option<(gpui_kit::Hsla, bool)>], text: &str| {
            let at = LINKED_ROW.find(text).unwrap();
            cells[at..at + text.len()]
                .iter()
                .map(|cell| cell.unwrap())
                .collect::<Vec<_>>()
        };
        // Within one frame: links underlined, in the text's color unless hovered.
        let checked = |hovered: Option<usize>| {
            let cells = painted(hovered);
            let word = over(&cells, "see");
            let text = word[0].0;
            assert!(
                word.iter().all(|(_, underlined)| !underlined),
                "a word is not underlined"
            );
            for link in ["src/main.rs:12", "notes/", "page.html"] {
                let cells = over(&cells, link);
                assert!(
                    cells.iter().all(|(_, underlined)| *underlined),
                    "{link} is underlined"
                );
                if hovered == Some(1) && link == "notes/" {
                    assert!(
                        cells.iter().all(|(color, _)| *color == super::ui::accent()),
                        "the hovered link takes the accent"
                    );
                } else {
                    assert!(
                        cells.iter().all(|(color, _)| *color == text),
                        "{link} keeps the text's color"
                    );
                }
            }
        };
        checked(None);
        checked(Some(1));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S10 (PR #1310; S14 of mouse-hyperlinks): a relative link of a
    /// foreground job is read in the job's folder, then in the pane's
    /// starting folder, and in the shell's only after those.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_foreground_jobs_link_opens_in_the_panes_folder_before_the_shells(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        // The shell's folder and the pane's starting folder each hold a
        // `src/main.rs` of their own; the foreground job's holds none.
        let shell = dir.join("shell");
        let starting = dir.join("starting");
        let job = dir.join("job");
        for own in [&shell, &starting] {
            std::fs::create_dir_all(own.join("src")).unwrap();
            std::fs::write(own.join("src/main.rs"), b"fn main() {}\n").unwrap();
        }
        view.update(&mut cx, |view, cx| {
            view.cwd = Some(starting.clone());
            view.shell_folder = Some(shell.clone());
            view.foreground_folder = Some(job.clone());
            cx.notify();
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(
                view.link_folders(),
                [job.clone(), starting.clone(), shell.clone()],
                "the job's folder, the pane's starting folder, then the shell's"
            );
            assert_eq!(view.link_bounds.borrow().len(), 1, "one link in the row");
        });
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: starting.join("src/main.rs"),
                line: Some(12),
            }],
            "the pane's starting folder is read before the shell's"
        );
        assert_eq!(selection(&view, &cx), (None, false));
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S15 (PR #1310): a link's index is its place in its frame's links: a
    /// release after output put another link in that place opens nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_release_opens_only_the_link_the_press_went_down_on(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        std::fs::write(dir.join("other.rs"), b"fn other() {}\n").unwrap();
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        // The row is redrawn: another file's link is under the pressed cell,
        // at the pressed link's index.
        program_wrote(&view, &mut cx, b"\r\x1b[2Ksee other.rs here");
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(
                super::hovered_path(&view.link_bounds.borrow(), at).map(|(link, _)| link),
                Some(0),
                "another link holds the pressed cell at index 0"
            );
        });
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            events.borrow().is_empty(),
            "the release opens the link the press went down on, not the one in its place"
        );
        assert_eq!(selection(&view, &cx), (None, false));
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S15 (PR #1310): the menu over a link is for the link under the
    /// pointer, not for what opened it: when output puts another link in
    /// its place, the menu is the new link's.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_link_menu_is_rebuilt_for_the_link_that_took_its_place(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, _rx, events) = linked_pane(cx, &dir);
        std::fs::write(dir.join("other.rs"), b"fn other() {}\n").unwrap();
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx), "the menu is open");
        // Back onto the link, off the entries: nothing is highlighted.
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        program_wrote(&view, &mut cx, b"\r\x1b[2Ksee other.rs here");
        // The pointer stays: the frames after the redraw give the new link
        // its menu, under the same index and cell.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
        let menu_is_for = |cx: &VisualTestContext| {
            view.read_with(cx, |view, _| {
                view.link_menu
                    .as_ref()
                    .and_then(|open| view.links.borrow().span(open.link))
                    .map(|span| span.path)
            })
        };
        assert!(
            view.read_with(&cx, |view, _| view.link_menu.is_some()),
            "a menu is open under the still pointer"
        );
        assert_eq!(
            menu_is_for(&cx),
            Some(dir.join("other.rs")),
            "rebuilt for the link that took the pressed one's place"
        );
        // The menu built anew for the other link took the keyboard from
        // nobody: the pointer entering it gives it, and Enter chooses the
        // entry under the pointer, the first.
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: dir.join("other.rs"),
                line: None,
            }],
            "the menu's entry opens the link under the pointer"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S16 (PR #1310): a web page that may run (an executable, or a link
    /// to a file the system's apps only show none of) never reaches the
    /// system's opener: a click shows it in the viewer, and its menu has no
    /// entry for the opener.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn an_unsafe_web_page_never_reaches_the_system_opener(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let page = dir.join("page.html");
        // An executable page: a click shows it in the pane's viewer instead.
        std::fs::set_permissions(&page, std::fs::Permissions::from_mode(0o755)).unwrap();
        let at = on("page.html", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: page.clone(),
                line: None
            }],
            "a page that may run opens in the viewer"
        );
        assert_eq!(cx.opened_path(), None, "the system's opener got nothing");
        assert_eq!(selection(&view, &cx), (None, false));
        assert!(reports(&rx).is_empty());
        // A page that is a link to a script the opener would run: the scan
        // read it as one the opener may not have, so its menu has no entry
        // for the opener, and Up twice from nothing is back at "Open file".
        std::fs::remove_file(&page).unwrap();
        std::fs::write(dir.join("tool.sh"), b"#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink("tool.sh", &page).unwrap();
        events.borrow_mut().clear();
        cx.simulate_mouse_move(point(px(-200.), px(-200.)), None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert!(
            !link_menu_focused(&view, &mut cx),
            "back on the link the menu gave the keyboard back"
        );
        // Entering again gives the menu the keyboard; from nothing or from
        // the entry under the pointer, Up twice is back at "Open file", so
        // Enter shows the viewer and the menu offers no opener.
        enter_link_menu(&mut cx);
        cx.simulate_keystrokes("up up enter");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: page.clone(),
                line: None
            }],
            "the redirected page's menu offers the viewer, never the opener"
        );
        assert_eq!(cx.opened_path(), None, "the system's opener got nothing");
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_none()));
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// PR #1310, round 3: the menu is built from what the scan read, so an
    /// entry may be stale: the opener's entry for a page that became an
    /// executable since the read, chosen, opens the page in the viewer, as
    /// a click does, and the system's opener gets nothing.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_stale_opener_entry_opens_the_page_in_the_viewer(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let page = dir.join("page.html");
        let at = on("page.html", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx), "the page has its menu");
        // Read as a page the opener shows; an executable since.
        std::fs::set_permissions(&page, std::fs::Permissions::from_mode(0o755)).unwrap();
        events.borrow_mut().clear();
        cx.simulate_mouse_move(point(px(-200.), px(-200.)), None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx), "the page's menu is open");
        // Up twice from nothing is the opener's entry, of a file's three.
        cx.simulate_keystrokes("up up enter");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            [super::TerminalEvent::OpenPath {
                path: page.clone(),
                line: None
            }],
            "the opener's entry, refused then, opens the page in the viewer"
        );
        assert_eq!(cx.opened_path(), None, "the system's opener got nothing");
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S7 (PR #1310, round 2): a page whose link outlived a change of the
    /// file it names (a cached hit; a socket stands where the page was)
    /// opens nothing: neither the system's opener nor the viewer, by a
    /// click; a choice in its menu, built from what the scan read, opens
    /// nothing either.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_page_that_is_no_regular_file_opens_nothing(cx: &mut gpui::TestAppContext) {
        use std::os::unix::net::UnixListener;

        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let page = dir.join("page.html");
        let at = on("page.html", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx), "the page has its menu");
        // The page is no regular file any more; the link is cached as a hit.
        std::fs::remove_file(&page).unwrap();
        let socket = UnixListener::bind(&page).unwrap();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(events.borrow().is_empty(), "the click opens nothing");
        assert_eq!(cx.opened_path(), None, "the system's opener got nothing");
        assert_eq!(selection(&view, &cx), (None, false));
        assert!(reports(&rx).is_empty(), "the click was not the program's");
        // PR #1310, round 3: the menu is built from what the scan read, and
        // keeps its entries; the choice made is checked then: the viewer
        // opens nothing, and the menu closes.
        events.borrow_mut().clear();
        cx.simulate_mouse_move(point(px(-200.), px(-200.)), None, Modifiers::none());
        cx.run_until_parked();
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx), "the page's menu is open");
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert!(events.borrow().is_empty(), "nothing was opened");
        assert_eq!(cx.opened_path(), None, "the system's opener got nothing");
        assert!(
            view.read_with(&cx, |view, _| view.link_menu.is_none()),
            "the menu closed on its choice"
        );
        assert!(reports(&rx).is_empty());
        drop(socket);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S7 (PR #1310, round 2), an ordinary link: a source file the viewer
    /// would show opens nothing once it is no regular file either: the
    /// viewer reads a file on the UI thread.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_source_file_that_is_no_regular_file_opens_nothing(cx: &mut gpui::TestAppContext) {
        use std::os::unix::net::UnixListener;

        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let file = dir.join("src/main.rs");
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        std::fs::remove_file(&file).unwrap();
        let socket = UnixListener::bind(&file).unwrap();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(
            events.borrow().is_empty(),
            "the click opens nothing in the viewer: {events:?}",
            events = events.borrow()
        );
        assert!(reports(&rx).is_empty(), "the click was not the program's");
        drop(socket);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S17 (PR #1310): a file that is not a regular one (a socket here, as
    /// a named pipe) is no link: the viewer, which reads synchronously,
    /// never gets it, by a click or by the menu.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_file_that_is_not_a_regular_file_is_no_link(cx: &mut gpui::TestAppContext) {
        use std::os::unix::net::UnixListener;

        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        let _socket = UnixListener::bind(dir.join("pipe.txt")).unwrap();
        program_wrote(&view, &mut cx, b"\r\x1b[2Ksee pipe.txt here");
        in_folder(&view, &mut cx, &dir);
        let at = cell_point(&view, &cx, 0, "see pip".len());
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert!(
                view.link_bounds.borrow().is_empty(),
                "the socket is no link"
            );
            assert_eq!(view.hovered_link.get(), None);
            assert!(view.link_menu.is_none(), "and shows no menu");
        });
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        assert!(events.borrow().is_empty(), "nothing is opened");
        assert_eq!(selection(&view, &cx), (None, false));
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S18 (PR #1310): the link menu gives the keyboard back to the control
    /// that held it before the pointer reached the link, not to the pane.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn closing_the_link_menu_gives_the_focus_back_to_its_previous_owner(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, _rx, _events) = linked_pane(cx, &dir);
        // Another control of the window held the keyboard.
        let other = cx.update(|window, cx| {
            let handle = cx.focus_handle();
            handle.focus(window, cx);
            handle
        });
        assert!(cx.update(|window, _| other.is_focused(window)));
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(
            link_menu_focused(&view, &mut cx),
            "the menu takes the focus"
        );
        cx.simulate_mouse_move(point(px(-200.), px(-200.)), None, Modifiers::none());
        cx.run_until_parked();
        assert!(view.read_with(&cx, |view, _| view.link_menu.is_none()));
        assert!(
            cx.update(|window, _| other.is_focused(window)),
            "the control that held the keyboard has it back"
        );
        assert!(
            !cx.update(
                |window, cx| view.read_with(cx, |view, _| view.focus_handle.is_focused(window))
            ),
            "not the pane"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S20 (PR #1310): the repository root is not looked for while a frame
    /// is built (the terminal's lock is held then): the frame goes on
    /// without it, and the root is found off the UI thread, with the
    /// frame's batch.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_repository_root_is_found_off_the_ui_thread(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let (view, mut cx, _rx, _events) = linked_pane(cx, &dir);
        program_wrote(&view, &mut cx, b"\r\x1b[2K--- a/src/main.rs");
        // Another folder set from the one the pane showed: its root is to be
        // found. One frame, and nothing after it.
        view.update(&mut cx, |view, _| {
            view.shell_folder = Some(dir.join("pane"))
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(&cx, |view, _| {
            assert!(
                view.links.borrow().root().is_none(),
                "the frame does not look for the root"
            );
            assert!(view.link_bounds.borrow().is_empty());
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(view.links.borrow().root(), Some(dir.as_path()));
            assert_eq!(
                view.link_bounds.borrow().len(),
                1,
                "the diff header's path is a link once the root is known"
            );
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S21 (PR #1310): a path printed with ANSI conceal keeps its secret:
    /// its cells are neither underlined nor a link to the pointer, in
    /// every frame; shown again, it is a link as any other.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_concealed_path_is_no_link_to_the_pointer(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        program_wrote(
            &view,
            &mut cx,
            b"\r\x1b[2Ksee \x1b[8msrc/main.rs\x1b[0m and page.html",
        );
        in_folder(&view, &mut cx, &dir);
        let concealed = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(concealed, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(
                view.link_bounds.borrow().len(),
                1,
                "only the page shown is a link to the pointer"
            );
            assert!(super::hovered_path(&view.link_bounds.borrow(), concealed).is_none());
            assert_eq!(view.hovered_link.get(), None);
            assert!(view.link_menu.is_none());
        });
        // Another frame changes nothing.
        cx.simulate_mouse_move(concealed, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(view.read_with(&cx, |view, _| view.hovered_link.get()), None);
        // Shown again, the path is a link as any other.
        program_wrote(&view, &mut cx, b"\r\x1b[2Ksee src/main.rs and page.html");
        in_folder(&view, &mut cx, &dir);
        cx.simulate_mouse_move(concealed, None, Modifiers::none());
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(view.hovered_link.get(), Some(0));
            assert_eq!(view.link_menu.as_ref().map(|open| open.link), Some(0));
        });
        assert!(events.borrow().is_empty());
        assert!(reports(&rx).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S22 (PR #1310): while the link menu has the focus, Tab and Shift-Tab
    /// reach neither the program nor the pane: the menu stays open. Once it
    /// is closed, Tab is the shell's again.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn tab_stays_in_the_link_menu_and_reaches_no_program(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        cx.update(|_, cx| crate::app::bind_keys_from(Default::default(), cx));
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        enter_link_menu(&mut cx);
        assert!(link_menu_focused(&view, &mut cx));
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        assert!(
            reports(&rx).is_empty(),
            "Tab and Shift-Tab reached no program"
        );
        assert!(
            link_menu_focused(&view, &mut cx),
            "the menu keeps the focus"
        );
        assert!(events.borrow().is_empty(), "and chose nothing");
        // Closed, the pane has Tab back.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert_eq!(reports(&rx), ["\t"], "the pane's Tab is the shell's again");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The pointer onto the pane's open link menu's first entry, the
    /// interaction that gives it the keyboard.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn enter_link_menu(cx: &mut VisualTestContext) {
        let menu = cx
            .debug_bounds("terminal-link-menu")
            .expect("the menu is drawn");
        let entry = point(menu.left() + px(24.), menu.top() + px(17.));
        cx.simulate_mouse_move(entry, None, Modifiers::none());
        cx.run_until_parked();
    }

    /// PR #1310, round 4: the pointer resting on a link shows its menu
    /// and takes the keyboard from nobody: typing keeps reaching the
    /// program. The pointer entering the menu gives it the keyboard, and
    /// its closing gives that back to the pane.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn typing_reaches_the_program_while_the_pointer_rests_on_a_link(cx: &mut gpui::TestAppContext) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        cx.update(|window, cx| view.focus_handle(cx).focus(window, cx));
        let open = |cx: &VisualTestContext| {
            view.read_with(cx, |view, _| view.link_menu.as_ref().map(|open| open.link))
        };
        cx.simulate_mouse_move(on("src/main.rs", &cx, &view), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(0), "the menu is open under the pointer");
        assert!(
            !link_menu_focused(&view, &mut cx),
            "the menu has not the keyboard"
        );

        // The pointer entering the menu gives it the keyboard.
        enter_link_menu(&mut cx);
        assert!(
            link_menu_focused(&view, &mut cx),
            "the pointer on it gives it"
        );
        cx.simulate_keystrokes("b");
        cx.run_until_parked();
        assert!(
            reports(&rx).is_empty(),
            "a key the menu leaves goes nowhere"
        );

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(open(&cx), None, "the menu closed");
        assert!(
            !link_menu_focused(&view, &mut cx),
            "and no longer has the keyboard"
        );

        // The pointer back on the link, after keys were typed: its menu
        // opens again and takes the keyboard from nobody.
        cx.simulate_mouse_move(on("src/main.rs", &cx, &view), None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(0), "the menu is open again");
        assert!(
            !link_menu_focused(&view, &mut cx),
            "the menu has not the keyboard"
        );
        cx.simulate_keystrokes("c");
        cx.run_until_parked();
        assert_eq!(reports(&rx), ["c"], "typing reaches the program");
        assert!(events.borrow().is_empty(), "and nothing was chosen");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// PR #1310, review round 5: the pointer entering the menu gives it the
    /// keyboard, and moving back onto the same link without Escape gives
    /// that back to the pane while the menu stays open on its link.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn typing_reaches_the_program_after_leaving_the_menu_entry_for_the_link(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, rx, events) = linked_pane(cx, &dir);
        cx.update(|window, cx| view.focus_handle(cx).focus(window, cx));
        let at = on("src/main.rs", &cx, &view);
        let open = |cx: &VisualTestContext| {
            view.read_with(cx, |view, _| view.link_menu.as_ref().map(|open| open.link))
        };
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(0), "the menu is open under the pointer");
        enter_link_menu(&mut cx);
        assert!(
            link_menu_focused(&view, &mut cx),
            "the pointer on it gives it the keyboard"
        );

        // Back onto the link, no Escape: the menu stays and the keyboard
        // returns to the pane.
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(&cx), Some(0), "the menu stays open on its link");
        assert!(
            !link_menu_focused(&view, &mut cx),
            "the menu no longer has the keyboard"
        );
        cx.simulate_keystrokes("c");
        cx.run_until_parked();
        assert_eq!(reports(&rx), ["c"], "typing reaches the program");
        assert!(events.borrow().is_empty(), "and nothing was chosen");

        // The pointer on an entry again gives the menu the keyboard again.
        enter_link_menu(&mut cx);
        assert!(
            link_menu_focused(&view, &mut cx),
            "the pointer on it gives it the keyboard again"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S23 (PR #1310): a link the disk's answer adds under a pointer that
    /// stayed still is hovered in the frame that shows it, with its menu.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn a_link_the_disk_just_answered_is_hovered_under_a_still_pointer(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, _rx, _events) = linked_pane(cx, &dir);
        std::fs::create_dir_all(dir.join("new")).unwrap();
        std::fs::write(dir.join("new/file.rs"), b"fn f() {}\n").unwrap();
        // The pointer rests where the path is printed next.
        let at = cell_point(&view, &cx, 1, "see new/fi".len());
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        program_wrote(&view, &mut cx, b"\r\nsee new/file.rs here");
        // One frame, and nothing after it: the answer is asked for, not in.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        view.read_with(&cx, |view, _| {
            assert_eq!(view.link_bounds.borrow().len(), 3);
            assert_eq!(view.hovered_link.get(), None);
        });
        cx.run_until_parked();
        view.read_with(&cx, |view, _| {
            assert_eq!(view.link_bounds.borrow().len(), 4);
            assert_eq!(view.hovered_link.get(), Some(3), "the new link is hovered");
            assert_eq!(view.link_menu.as_ref().map(|open| open.link), Some(3));
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// S8 (PR #1310, round 2): the pointer leaving the pane forgets the
    /// saved link index with its position, so no frame drawn without a
    /// pointer keeps the accent on that link, or on another at its index.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_hovered_link_is_forgotten_when_the_pointer_leaves_the_pane(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = linked_folder();
        let (view, mut cx, _rx, _events) = linked_pane(cx, &dir);
        let hovered =
            |cx: &VisualTestContext| view.read_with(cx, |view, _| view.hovered_link.get());
        let at = on("src/main.rs", &cx, &view);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(hovered(&cx), Some(0), "the pointer is on a link");
        cx.update(|window, cx| view.update(cx, |view, cx| view.on_hover(&false, window, cx)));
        assert_eq!(
            hovered(&cx),
            None,
            "no link is hovered once the pointer left"
        );
    }

    /// S23 (PR #1310): the link under the pointer is the one this frame's
    /// hitboxes hold, wherever the frame before put it: a frame told where
    /// the pointer is accents that link, and no other.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[gpui::test]
    fn the_accent_follows_the_pointer_through_the_frames_own_hitboxes(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{ImageStore, PastedPaths, PathSpans, build_frame};
        let dir = linked_folder();
        let (view, cx, _rx, _events) = linked_pane(cx, &dir);
        // The link the frame says is under `at`, and whether one run is in the accent.
        let hovered = |at: Option<gpui::Point<gpui::Pixels>>| {
            view.read_with(&cx, |view, _| {
                let metrics = view.cell.as_ref().unwrap().2;
                let frame = build_frame(
                    &mut view.term.lock(),
                    &mut ImageStore::default(),
                    &mut Paths {
                        pasted: PastedPaths::new(&[], &mut PathSpans::default()),
                        links: &mut Links::in_folder(Some(dir.clone())),
                    },
                    Pointer {
                        at,
                        ..Default::default()
                    },
                    // Where the pane's frames are painted, as `at` is.
                    view.geometry.borrow().origin,
                    metrics,
                    true,
                );
                let accented = frame
                    .batches
                    .iter()
                    .flat_map(|batch| &batch.runs)
                    .any(|run| run.color == super::ui::accent());
                (frame.hovered_link, accented)
            })
        };
        let middle = |text: &str| {
            let column = LINKED_ROW.find(text).unwrap() + text.len() / 2;
            Some(cell_point(&view, &cx, 0, column))
        };
        assert_eq!(hovered(None), (None, false), "no pointer, no accent");
        assert_eq!(hovered(middle("see")), (None, false));
        assert_eq!(
            hovered(middle("notes/")),
            (Some(1), true),
            "the folder's link is under the pointer, in the accent"
        );
        assert_eq!(
            hovered(middle("page.html")),
            (Some(2), true),
            "and the page's where it is"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
