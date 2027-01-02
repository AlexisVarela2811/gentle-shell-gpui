//! Agents using desktop apps, as they use pages with `gentle-browser`: the
//! operations a `gentle-screen` command (or the `screen` tool) asks for —
//! launch an app, list windows, capture one, read its elements ([`elements`]),
//! click, type and press keys in it — how its command line reads, how a key chord is named, and which
//! path input takes on macOS (in the background or through the front). The
//! app runs them through the OS (`features/screen`); this module only reads,
//! decides and words them.
//!
//! Input only reaches apps `gentle-screen launch` started (and their child
//! processes), never an app the user is using: see [`may_drive`].

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub mod elements;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// Windows on screen, optionally only an app's (by name) or a process's.
    Windows {
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// Start `command` and wait (up to `wait` seconds, 20 by default) for
    /// its first window. `app` names the app when the command hands off to
    /// another process (`open -a Calculator`).
    Launch {
        command: Vec<String>,
        #[serde(default)]
        cwd: Option<String>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        wait: Option<f64>,
    },
    /// A PNG of a window (by id), of an app's or a process's front window,
    /// or of the whole screen when none is named. Its pixels are the
    /// window's coordinates for `click`.
    Screenshot {
        #[serde(default)]
        window: Option<u64>,
        #[serde(default)]
        app: Option<String>,
        #[serde(default)]
        pid: Option<u32>,
    },
    /// The window's Accessibility elements as numbered text ([`elements`]).
    Elements { window: u64 },
    /// Click at `x`, `y` in the window (its screenshot's pixels), or on
    /// `element` (on every input op: a number from the window's last
    /// `elements`; `type` and `key` focus it first).
    /// `foreground` (on every input op) skips the background path.
    /// `screenshot` (on every input op) answers the window's picture after
    /// the input too, saving the agent a second call.
    Click {
        window: u64,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        element: Option<u32>,
        #[serde(default)]
        button: Button,
        #[serde(default = "one")]
        count: u8,
        #[serde(default)]
        foreground: bool,
        #[serde(default)]
        screenshot: bool,
    },
    /// Type `text` into the window's focused field. `per_key` sends one key
    /// event per character, for apps that read keys rather than text.
    Type {
        window: u64,
        text: String,
        #[serde(default)]
        element: Option<u32>,
        #[serde(default)]
        per_key: bool,
        #[serde(default)]
        foreground: bool,
        #[serde(default)]
        screenshot: bool,
    },
    /// Press keys: `enter`, `cmd+s`, `ctrl+shift+tab`; several, spaced.
    Key {
        window: u64,
        keys: String,
        #[serde(default)]
        element: Option<u32>,
        #[serde(default)]
        foreground: bool,
        #[serde(default)]
        screenshot: bool,
    },
    /// Scroll by `dy` (positive is down) at `x`, `y`, on `element`, or in the
    /// window's middle.
    Scroll {
        window: u64,
        #[serde(default)]
        x: Option<f64>,
        #[serde(default)]
        y: Option<f64>,
        #[serde(default)]
        element: Option<u32>,
        dy: f64,
        #[serde(default)]
        foreground: bool,
        #[serde(default)]
        screenshot: bool,
    },
    /// Do `steps` in order without going back to the agent between them,
    /// stopping at the first that fails: see [`run_steps`].
    Plan { window: u64, steps: Vec<Value> },
    /// Stop an app `launch` started.
    Quit { pid: u32 },
}

fn one() -> u8 {
    1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

impl Op {
    /// The window an input op drives.
    pub fn input_window(&self) -> Option<u64> {
        match self {
            Op::Click { window, .. }
            | Op::Type { window, .. }
            | Op::Key { window, .. }
            | Op::Scroll { window, .. } => Some(*window),
            _ => None,
        }
    }

    /// The window-relative point an input op lands on in a `width`×`height`
    /// window (a scroll without one, its middle), so input waits until no
    /// other app's window covers it. Typing and keys go to the focused
    /// window wherever it is, and an element's place is only known once it
    /// is found ([`Op::at`]): `None`.
    pub fn point(&self, width: f64, height: f64) -> Option<(f64, f64)> {
        match *self {
            Op::Click { x, y, .. } => x.zip(y),
            Op::Scroll {
                x: None,
                element: Some(_),
                ..
            } => None,
            Op::Scroll { x, y, .. } => Some((x.unwrap_or(width / 2.), y.unwrap_or(height / 2.))),
            _ => None,
        }
    }

    /// A click or scroll at `point`; any other op as it is.
    pub fn at(mut self, point: (f64, f64)) -> Self {
        if let Op::Click { x, y, .. } | Op::Scroll { x, y, .. } = &mut self {
            (*x, *y) = (Some(point.0), Some(point.1));
        }
        self
    }

    /// The element an input op names.
    pub fn element(&self) -> Option<u32> {
        match self {
            Op::Click { element, .. }
            | Op::Type { element, .. }
            | Op::Key { element, .. }
            | Op::Scroll { element, .. } => *element,
            _ => None,
        }
    }

    /// Whether it can't be done where windows have no elements to read
    /// (Windows and Linux), a plan by any of its steps.
    pub fn needs_elements(&self) -> bool {
        match self {
            Op::Elements { .. } => true,
            Op::Plan { steps, .. } => steps
                .iter()
                .any(|step| !step["element"].is_null() || step["until"] == "text"),
            op => op.element().is_some(),
        }
    }

    /// A click takes a point or an element; a scroll, at most one of them.
    fn one_place(self) -> Result<Self, String> {
        match self {
            Op::Click {
                x,
                y,
                element: None,
                ..
            } => match (x, y) {
                (Some(_), Some(_)) => Ok(self),
                (Some(_), None) => Err("missing field `y`".into()),
                (None, Some(_)) => Err("missing field `x`".into()),
                (None, None) => Err("click takes `element`, or `x` and `y`".into()),
            },
            Op::Click { x, y, .. }
            | Op::Scroll {
                x,
                y,
                element: Some(_),
                ..
            } if x.or(y).is_some() => Err("give `element` or `x` and `y`, not both".into()),
            op => Ok(op),
        }
    }

    /// Whether an input op asked for the foreground path only
    /// (`--foreground`, `"foreground": true`).
    pub fn foreground_only(&self) -> bool {
        match self {
            Op::Click { foreground, .. }
            | Op::Type { foreground, .. }
            | Op::Key { foreground, .. }
            | Op::Scroll { foreground, .. } => *foreground,
            _ => false,
        }
    }

    /// Whether an input op asks for the window's picture after it.
    pub fn wants_screenshot(&self) -> bool {
        match self {
            Op::Click { screenshot, .. }
            | Op::Type { screenshot, .. }
            | Op::Key { screenshot, .. }
            | Op::Scroll { screenshot, .. } => *screenshot,
            _ => false,
        }
    }
}

// ── Plans ───────────────────────────────────────────────────────────────────

/// One step of a plan: an input op, or a wait. Its `window` may be left out
/// (the plan's, or the one the last `opened` wait found).
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Input(Op),
    Wait(Wait),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Wait {
    pub window: u64,
    pub until: Until,
    /// `opened`: part of the new window's title (case-insensitive).
    #[serde(default)]
    pub title: Option<String>,
    /// `text`: what an element's label or value has to contain
    /// (case-insensitive).
    #[serde(default)]
    pub text: Option<String>,
    /// Seconds before the step fails (5 by default, 60 at most).
    #[serde(default)]
    timeout: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    /// The window's picture stopped changing.
    Stable,
    /// A launched app showed a window that wasn't there when the plan began.
    Opened,
    /// The window is no longer on screen.
    Closed,
    /// An element of the window shows a text.
    Text,
}

impl Wait {
    pub fn limit(&self) -> Duration {
        Duration::from_secs_f64(self.timeout.unwrap_or(5.).clamp(0., 60.))
    }
}

/// How a plan went.
#[derive(Debug, PartialEq)]
pub struct Ran {
    /// The answer of each step done.
    pub done: Vec<Value>,
    /// The window the next step would have used.
    pub window: u64,
    /// The step that stopped it: `{step (from 1), kind, message}`.
    pub failed: Option<Value>,
}

/// Run a plan on `window`: `act` does each step, answering its result and
/// the window it found when it waited for one to open; the steps after it
/// use that window, until a wait sees it closed. The first error (`{"error":
/// …}`) stops the plan. Every step is read before the first one runs, so a
/// malformed plan (`Err`) has sent nothing.
pub fn run_steps(
    window: u64,
    steps: &[Value],
    mut act: impl FnMut(Step) -> Result<(Value, Option<u64>), Value>,
) -> Result<Ran, String> {
    if steps.is_empty() {
        return Err("a plan needs steps".into());
    }
    let read = |n: usize, window| {
        parse_step(&steps[n], window).map_err(|e| format!("step {}: {e}", n + 1))
    };
    for n in 0..steps.len() {
        read(n, window)?;
    }
    let mut ran = Ran {
        done: Vec::new(),
        window,
        failed: None,
    };
    for n in 0..steps.len() {
        let step = read(n, ran.window)?;
        let closes =
            matches!(&step, Step::Wait(w) if w.until == Until::Closed && w.window == ran.window);
        match act(step) {
            Ok((answer, opened)) => {
                ran.done.push(answer);
                if closes {
                    ran.window = window;
                }
                ran.window = opened.unwrap_or(ran.window);
            }
            Err(answer) => {
                let mut failed = answer["error"].clone();
                failed["step"] = json!(n + 1);
                ran.failed = Some(failed);
                break;
            }
        }
    }
    Ok(ran)
}

fn parse_step(step: &Value, window: u64) -> Result<Step, String> {
    let mut step = step.as_object().ok_or("a step is an object")?.clone();
    step.entry("window").or_insert(window.into());
    if step.get("op").is_some_and(|op| op == "wait") {
        let wait: Wait = serde_json::from_value(step.into()).map_err(|e| e.to_string())?;
        if wait.until == Until::Text && wait.text.as_ref().is_none_or(|t| t.trim().is_empty()) {
            return Err("a wait for text needs `text`".into());
        }
        return Ok(Step::Wait(wait));
    }
    let op: Op = serde_json::from_value(step.into()).map_err(|e| e.to_string())?;
    let op = op.one_place()?;
    if op.input_window().is_none() {
        return Err("a step is click, type, key, scroll or wait".into());
    }
    if let Op::Key { keys, .. } = &op {
        parse_keys(keys)?;
    }
    Ok(Step::Input(op))
}

/// Whether what it sees has stayed the same for [`Still::FOR`].
pub struct Still<T>(Option<(T, Instant)>);

impl<T> Default for Still<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<T: PartialEq> Still<T> {
    /// Longer than the gaps between the frames of an animation, shorter
    /// than a caret's blink (about 500 ms), which never stops.
    const FOR: Duration = Duration::from_millis(200);

    pub fn see(&mut self, picture: T, now: Instant) -> bool {
        match &self.0 {
            Some((last, since)) if *last == picture => now.duration_since(*since) >= Self::FOR,
            _ => {
                self.0 = Some((picture, now));
                false
            }
        }
    }
}

/// `text` in pieces of at most `max_units` UTF-16 code units (what one key
/// event carries), never splitting a character; a character longer than
/// `max_units` is a piece of its own.
pub fn text_chunks(text: &str, max_units: usize) -> Vec<&str> {
    let mut chunks = Vec::new();
    let (mut start, mut units) = (0, 0);
    for (at, c) in text.char_indices() {
        if units > 0 && units + c.len_utf16() > max_units {
            chunks.push(&text[start..at]);
            (start, units) = (at, 0);
        }
        units += c.len_utf16();
    }
    if start < text.len() {
        chunks.push(&text[start..]);
    }
    chunks
}

/// The size a capture of `captured` pixels is scaled to so its pixels are
/// the window's coordinates (`window`, rounded, at least 1), or `None` when
/// it already is.
pub fn picture_size(captured: (u32, u32), window: (f64, f64)) -> Option<(u32, u32)> {
    let size = (
        window.0.round().max(1.) as u32,
        window.1.round().max(1.) as u32,
    );
    (size != captured).then_some(size)
}

/// One window, as `windows` lists it. Coordinates are the OS's for input
/// (points on macOS, pixels on Windows and Linux), top-left origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: u64,
    pub pid: u32,
    pub app: String,
    pub title: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The answer the command prints: `{"ok": …}` or `{"error": {kind, message}}`.
pub fn ok(value: Value) -> Value {
    json!({ "ok": value })
}

pub fn error(kind: &str, message: impl Into<String>) -> Value {
    json!({ "error": { "kind": kind, "message": message.into() } })
}

/// Whether input may reach a window of `pid`: it is a process `launch`
/// started, or one of their children (`parent` names a process's parent).
/// Everything else is the user's.
pub fn may_drive(pid: u32, launched: &[u32], parent: impl Fn(u32) -> Option<u32>) -> bool {
    let mut current = Some(pid);
    // A process tree is shallow; the bound only guards a cycle.
    for _ in 0..64 {
        let Some(p) = current else {
            return false;
        };
        if launched.contains(&p) {
            return true;
        }
        if p <= 1 {
            return false;
        }
        current = parent(p).filter(|parent| *parent != p);
    }
    false
}

/// Whether new window `w` is from the app (`app` names it) that a launch's
/// command handed off to (`open -a`). Not when its process was already
/// `running` before: that copy, and its unsaved work, is the user's.
pub fn handed_off(w: &Window, app: Option<&str>, running: &[u32]) -> bool {
    app.is_some() && matches(w, app, None) && !running.contains(&w.pid)
}

/// The one of `waiting` (what the launches running at the same time started)
/// that a new window of `pid` comes from, unless it comes from `started`,
/// this launch's own. That other launch is to answer it, not this one.
pub fn other_launch(
    pid: u32,
    started: u32,
    waiting: &[u32],
    parent: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    let from = |launch| may_drive(pid, &[launch], &parent);
    let other = waiting.iter().copied().find(|launch| from(*launch))?;
    (!from(started)).then_some(other)
}

/// The process to quit an app by, when starting `started` showed a window of
/// `window`: the one started, or the window's when the command only handed
/// off to it (`open -a`) and ends by itself.
pub fn app_pid(started: u32, window: u32, parent: impl Fn(u32) -> Option<u32>) -> u32 {
    if may_drive(window, &[started], parent) {
        started
    } else {
        window
    }
}

/// Window `id` from `windows` (frontmost first) once input at `point`
/// (window-relative) would reach it: no window of another process listed
/// before it covers that point. An app the OS already calls active still
/// has its windows reordered a few frames later, and a click sent before
/// that lands on the window that was over it.
pub fn in_front(windows: &[Window], id: u64, point: (f64, f64)) -> Option<&Window> {
    let at = windows.iter().position(|w| w.id == id)?;
    let target = &windows[at];
    let (x, y) = (target.x + point.0, target.y + point.1);
    let covers =
        |w: &Window| (w.x..w.x + w.width).contains(&x) && (w.y..w.y + w.height).contains(&y);
    windows[..at]
        .iter()
        .all(|w| w.pid == target.pid || !covers(w))
        .then_some(target)
}

/// Whether window `id` is its app's first of `windows` (frontmost first) at
/// `point` (relative to it), so a click there doesn't reach another window
/// of the app. Other apps' windows are [`in_front`]'s to tell.
pub fn on_top(windows: &[Window], id: u64, point: (f64, f64)) -> bool {
    let Some(target) = windows.iter().find(|w| w.id == id) else {
        return false;
    };
    let (x, y) = (target.x + point.0, target.y + point.1);
    windows
        .iter()
        .filter(|w| w.pid == target.pid)
        .find(|w| (w.x..w.x + w.width).contains(&x) && (w.y..w.y + w.height).contains(&y))
        .is_some_and(|w| w.id == id)
}

/// The window `windows` names by app (case-insensitive substring of the
/// app's name) or pid: the first one listed, which is the frontmost.
pub fn pick<'a>(windows: &'a [Window], app: Option<&str>, pid: Option<u32>) -> Option<&'a Window> {
    windows.iter().find(|w| matches(w, app, pid))
}

/// `w` belongs to `app` (case-insensitive substring) and `pid`, when given.
pub fn matches(w: &Window, app: Option<&str>, pid: Option<u32>) -> bool {
    app.is_none_or(|app| w.app.to_lowercase().contains(&app.to_lowercase()))
        && pid.is_none_or(|pid| w.pid == pid)
}

// ── Keys ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    /// ⌘ on macOS; the Windows key elsewhere.
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// A character key, lowercase (`a`, `1`, `/`).
    Char(char),
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Space,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// F1–F12.
    F(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Modifiers,
    pub key: Key,
}

/// `cmd+shift+s`, `Enter`, `ctrl+tab`: modifiers then one key, joined by
/// `+`. `meta`/`super`/`win` read as cmd, `option`/`opt` as alt, `control`
/// as ctrl.
pub fn parse_chord(text: &str) -> Result<Chord, String> {
    let bad = || format!("not a key: {text}");
    let parts: Vec<&str> = text.split('+').map(str::trim).collect();
    let (key, mods) = parts.split_last().ok_or_else(bad)?;
    let mut modifiers = Modifiers::default();
    for m in mods {
        match m.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" | "win" => modifiers.cmd = true,
            "ctrl" | "control" => modifiers.ctrl = true,
            "alt" | "option" | "opt" => modifiers.alt = true,
            "shift" => modifiers.shift = true,
            _ => return Err(bad()),
        }
    }
    let lower = key.to_lowercase();
    let key = match lower.as_str() {
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "space" => Key::Space,
        "up" => Key::Up,
        "down" => Key::Down,
        "left" => Key::Left,
        "right" => Key::Right,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        f if f.len() >= 2
            && f.starts_with('f')
            && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            Key::F(f[1..].parse().map_err(|_| bad())?)
        }
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !c.is_whitespace() => Key::Char(c),
                _ => return Err(bad()),
            }
        }
    };
    Ok(Chord { modifiers, key })
}

/// Every chord in `keys` (space-separated).
pub fn parse_keys(keys: &str) -> Result<Vec<Chord>, String> {
    let chords: Result<Vec<Chord>, String> = keys.split_whitespace().map(parse_chord).collect();
    match chords {
        Ok(c) if c.is_empty() => Err("no keys given".into()),
        other => other,
    }
}

// ── Which path input takes (macOS) ──────────────────────────────────────────

/// The path an input op took, in its answer. `background`: Accessibility or
/// events posted to the app's process, with the app left behind and the
/// user's pointer where it was. `foreground`: the app brought to the front
/// and events at the window's place (the pointer moves), as on Windows and
/// Linux always.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Background,
    Foreground,
}

/// An Accessibility element, as a background click sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AxElement {
    pub role: String,
    pub subrole: String,
    /// It offers `AXPress`.
    pub pressable: bool,
    /// Its `AXFocused` is settable.
    pub focusable: bool,
}

/// What a click does without the foreground: press element `n` of the
/// chain, focus the first (a text input, caret at the point), or nothing
/// (the foreground path clicks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickRoute {
    Press(usize),
    Focus,
    Foreground,
}

/// How many elements, from the one at the point up through its parents,
/// a click looks at for a control to press.
pub const CLICK_DEPTH: usize = 5;

/// Whether an Accessibility action or value that answered `code` may have
/// run. An error doesn't prove it didn't (a press that opens a menu, or a
/// slow handler, times out after acting: `kAXErrorCannotComplete`), so only
/// the errors that say it never reached the element leave it unsent:
/// IllegalArgument, InvalidUIElement, AttributeUnsupported,
/// ActionUnsupported, NotImplemented and APIDisabled.
pub fn ax_action_sent(code: i32) -> bool {
    !matches!(code, -25201 | -25202 | -25205 | -25206 | -25208 | -25211)
}

/// Controls a press actuates. Web content gives `AXPress` to any clickable
/// `AXGroup` too (VS Code's editor lines): pressing one reports success and
/// does nothing a click would (no focus, no caret), so those aren't here.
const CONTROLS: [&str; 8] = [
    "AXButton",
    "AXRadioButton",
    "AXCheckBox",
    "AXLink",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXDisclosureTriangle",
];
const TEXT_INPUTS: [&str; 4] = ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"];
/// Roles whose press would act on a whole region, not a control: the walk
/// up from the element at the point stops there.
const CONTAINERS: [&str; 5] = [
    "AXWindow",
    "AXWebArea",
    "AXApplication",
    "AXScrollArea",
    "AXSplitGroup",
];
/// A window's title-bar buttons. Pressing one through Accessibility
/// actuates it for real: the green one entered full screen, which switched
/// Spaces and brought the app forward.
const TITLE_BAR: [&str; 4] = [
    "AXCloseButton",
    "AXMinimizeButton",
    "AXZoomButton",
    "AXFullScreenButton",
];

/// Whether `role` is a control a press actuates.
pub fn is_control(role: &str) -> bool {
    CONTROLS.contains(&role)
}

/// Whether `role` takes text (focus and caret through Accessibility).
pub fn is_text_input(role: &str) -> bool {
    TEXT_INPUTS.contains(&role)
}

/// Whether a click may have a background route: a single left click.
/// Accessibility has no right, middle or double click, and posted mouse
/// clicks don't act in an app that isn't active.
pub fn may_click_in_background(button: Button, count: u8) -> bool {
    button == Button::Left && count <= 1
}

/// The background route of a click, from the element at the point and its
/// parents (`chain`, at most [`CLICK_DEPTH`] are read): the first pressable
/// control up to a region (never a title-bar button), else the text input
/// at the point, else none (the foreground clicks).
pub fn click_route(button: Button, count: u8, chain: &[AxElement]) -> ClickRoute {
    if !may_click_in_background(button, count) {
        return ClickRoute::Foreground;
    }
    for (n, el) in chain.iter().take(CLICK_DEPTH).enumerate() {
        if CONTAINERS.contains(&el.role.as_str()) {
            break;
        }
        if TITLE_BAR.contains(&el.subrole.as_str()) {
            return ClickRoute::Foreground;
        }
        if is_control(&el.role) && el.pressable {
            return ClickRoute::Press(n);
        }
    }
    match chain.first() {
        Some(el) if is_text_input(&el.role) && el.focusable => ClickRoute::Focus,
        _ => ClickRoute::Foreground,
    }
}

/// Where a click in a text input puts the caret: `character` is
/// Accessibility's answer for the point (`AXRangeForPosition`: location and
/// length), `text_len` the input's length in UTF-16 units. Before that
/// character; past the text (below its last line) the answer has no
/// character, `(0, 0)`, and a click there puts the caret at the end.
pub fn caret_at(character: (i64, i64), text_len: i64) -> i64 {
    match character {
        (location, length) if length > 0 => location,
        _ => text_len,
    }
}

/// Whether `chords` can go to the app's process in the background: none
/// holds ⌘. Menu key equivalents (⌘A, ⌘S) only run in the active app, so
/// one ⌘ chord sends the whole op through the front.
pub fn keys_in_background(chords: &[Chord]) -> bool {
    chords.iter().all(|c| !c.modifiers.cmd)
}

// ── The command line ────────────────────────────────────────────────────────

pub const USAGE: &str = "\
gentle-screen: launch desktop apps, look at their windows and use them

  gentle-screen launch [--app NAME] [--wait S] [--cwd DIR] -- <command…>
  gentle-screen windows [--app NAME] [--pid N]
  gentle-screen screenshot [--window ID | --app NAME | --pid N]   (the whole screen without one)
  gentle-screen elements <window>   what the window has, as numbered text (macOS)
  gentle-screen click <window> <x> <y> [--right] [--double] [--foreground] [--screenshot]
  gentle-screen type <window> <text> [--per-key] [--foreground] [--screenshot]
  gentle-screen key <window> <keys> [--foreground] [--screenshot]   enter, cmd+s, ctrl+shift+tab (several, spaced)
  gentle-screen scroll <window> <dy> [--at X,Y] [--foreground] [--screenshot]
  gentle-screen quit <pid>
  gentle-screen --json '<op>'
  gentle-screen --json '{\"op\":\"plan\",\"window\":ID,\"steps\":[…]}'

A plan does its steps in order (click, type, key, scroll, as the ops above,
or {\"op\":\"wait\",\"until\":\"stable\"|\"opened\"|\"closed\"|\"text\",\"title\",\"text\",
\"timeout\"}; text waits until an element shows it, macOS only),
stops at the first that fails (\"done\": false, exit 1) and answers one
picture at the end.

click, type, key and scroll take --element N (\"element\": N in a step), a
number from the window's last `elements`, instead of a place; type and key
focus it first. A number whose element is gone, or can't be told from
another, answers \"stale\" and sends nothing. After `elements`, an input with
--screenshot and a plan also answer what changed: \"changes\", lines with +
(new), - (gone) and ~ (changed).

x and y are pixels of that window's screenshot. Input only reaches apps
`launch` started. On macOS input reaches the app in the background when it
can (your pointer and front app stay), else brings it to the front and
moves the pointer; each answer says which: \"mode\": \"background\" or
\"foreground\". --foreground always brings it to the front. --screenshot
answers the window's picture after the input as well; --per-key types one
key event per character. Pictures are JPEG files in the temporary folder.
Answers {\"ok\": …} or {\"error\": {\"kind\", \"message\"}} (exit 1).";

/// The op in `gentle-screen`'s arguments.
pub fn parse_args(args: &[String]) -> Result<Op, String> {
    // `launch … -- command`: everything after `--` is the command.
    let (args, command) = match args.iter().position(|a| a == "--") {
        Some(at) => (&args[..at], args[at + 1..].to_vec()),
        None => (args, Vec::new()),
    };
    let mut words: Vec<&str> = Vec::new();
    let mut flags: Vec<(&str, Option<&str>)> = Vec::new();
    let valued = [
        "--app",
        "--pid",
        "--window",
        "--wait",
        "--cwd",
        "--at",
        "--json",
        "--element",
    ];
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if valued.contains(&arg) {
            flags.push((arg, args.get(i + 1).map(String::as_str)));
            i += 2;
        } else if arg.starts_with("--") && arg.len() > 2 {
            flags.push((arg, None));
            i += 1;
        } else {
            words.push(arg);
            i += 1;
        }
    }
    let flag = |name: &str| flags.iter().find(|(f, _)| *f == name).and_then(|(_, v)| *v);
    let has = |name: &str| flags.iter().any(|(f, _)| *f == name);
    if let Some(json) = flag("--json") {
        return serde_json::from_str(json)
            .map_err(|e| e.to_string())
            .and_then(Op::one_place)
            .map_err(|e| format!("--json: {e}"));
    }
    let usage = || USAGE.to_string();
    let word = |n: usize| words.get(n).copied().ok_or_else(usage);
    let number = |text: &str, what: &str| -> Result<f64, String> {
        text.parse::<f64>()
            .map_err(|_| format!("{what} must be a number"))
    };
    let window = || -> Result<u64, String> {
        word(1)?
            .parse()
            .map_err(|_| "the window is its id, from `gentle-screen windows`".to_string())
    };
    let pid = |text: Option<&str>| -> Result<Option<u32>, String> {
        text.map(|p| {
            p.parse()
                .map_err(|_| "--pid takes a process id".to_string())
        })
        .transpose()
    };
    let element = has("--element")
        .then(|| {
            // Without its number too: it must not act on whatever has the focus.
            let n = flag("--element").unwrap_or_default();
            n.parse()
                .map_err(|_| "--element takes a number from `gentle-screen elements`".to_string())
        })
        .transpose()?;
    match word(0)? {
        "elements" => Ok(Op::Elements { window: window()? }),
        "windows" => Ok(Op::Windows {
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
        }),
        "launch" => {
            if command.is_empty() {
                return Err("launch needs a command after `--`".into());
            }
            Ok(Op::Launch {
                command,
                cwd: flag("--cwd").map(str::to_string),
                app: flag("--app").map(str::to_string),
                wait: flag("--wait").map(|w| number(w, "--wait")).transpose()?,
            })
        }
        "screenshot" => Ok(Op::Screenshot {
            window: flag("--window")
                .map(|w| {
                    w.parse()
                        .map_err(|_| "--window takes a window id".to_string())
                })
                .transpose()?,
            app: flag("--app").map(str::to_string),
            pid: pid(flag("--pid"))?,
        }),
        "click" => Op::Click {
            window: window()?,
            x: words.get(2).map(|x| number(x, "x")).transpose()?,
            y: words.get(3).map(|y| number(y, "y")).transpose()?,
            element,
            button: if has("--right") {
                Button::Right
            } else if has("--middle") {
                Button::Middle
            } else {
                Button::Left
            },
            count: if has("--double") { 2 } else { 1 },
            foreground: has("--foreground"),
            screenshot: has("--screenshot"),
        }
        .one_place(),
        "type" => Ok(Op::Type {
            window: window()?,
            text: words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" "),
            element,
            foreground: has("--foreground"),
            per_key: has("--per-key"),
            screenshot: has("--screenshot"),
        }),
        "key" => {
            let keys = words
                .get(2..)
                .filter(|w| !w.is_empty())
                .ok_or_else(usage)?
                .join(" ");
            parse_keys(&keys)?;
            Ok(Op::Key {
                window: window()?,
                keys,
                element,
                foreground: has("--foreground"),
                screenshot: has("--screenshot"),
            })
        }
        "scroll" => {
            let at = flag("--at")
                .map(|at| {
                    let (x, y) = at.split_once(',').ok_or("--at takes X,Y")?;
                    Ok::<_, String>((number(x.trim(), "x")?, number(y.trim(), "y")?))
                })
                .transpose()?;
            Op::Scroll {
                window: window()?,
                element,
                dy: number(word(2)?, "dy")?,
                x: at.map(|a| a.0),
                y: at.map(|a| a.1),
                foreground: has("--foreground"),
                screenshot: has("--screenshot"),
            }
            .one_place()
        }
        "quit" => Ok(Op::Quit {
            pid: word(1)?
                .parse()
                .map_err(|_| "quit takes a process id".to_string())?,
        }),
        _ => Err(usage()),
    }
}

#[cfg(test)]
mod tests {
    /// An Accessibility error doesn't prove the action didn't run: only the
    /// errors that say it never reached the element leave it unsent.
    #[test]
    fn only_refusals_leave_an_accessibility_action_unsent() {
        assert!(ax_action_sent(0));
        // kAXErrorCannotComplete: a press that opened a menu timed out.
        assert!(ax_action_sent(-25204));
        assert!(ax_action_sent(-25200));
        for refused in [-25201, -25202, -25205, -25206, -25208, -25211] {
            assert!(!ax_action_sent(refused), "{refused}");
        }
    }

    #[test]
    fn foreground_must_be_a_boolean() {
        let bad = r#"{"op":"click","window":1,"x":1,"y":1,"foreground":"yes"}"#;
        assert!(serde_json::from_str::<Op>(bad).is_err());
        let scroll = r#"{"op":"scroll","window":1,"dy":3,"foreground":true}"#;
        assert!(
            serde_json::from_str::<Op>(scroll)
                .unwrap()
                .foreground_only()
        );
    }

    #[test]
    fn mode_answers_in_snake_case() {
        assert_eq!(
            serde_json::to_value(Mode::Background).unwrap(),
            "background"
        );
        assert_eq!(
            serde_json::to_value(Mode::Foreground).unwrap(),
            "foreground"
        );
    }

    #[test]
    fn nested_title_bar_buttons_stay_in_the_foreground() {
        let chain = [
            el("AXStaticText", "", false, false),
            el("AXButton", "AXFullScreenButton", true, false),
            el("AXWindow", "", false, false),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Foreground);
    }

    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn the_command_line_reads_each_op() {
        assert_eq!(
            parse_args(&args(
                "launch --app Calculator --wait 5 -- open -a Calculator"
            ))
            .unwrap(),
            Op::Launch {
                command: vec!["open".into(), "-a".into(), "Calculator".into()],
                cwd: None,
                app: Some("Calculator".into()),
                wait: Some(5.),
            }
        );
        assert!(parse_args(&args("launch --app X")).is_err());
        assert_eq!(
            parse_args(&args("click 42 10 20.5 --double")).unwrap(),
            Op::Click {
                window: 42,
                x: Some(10.),
                y: Some(20.5),
                element: None,
                button: Button::Left,
                count: 2,
                foreground: false,
                screenshot: false,
            }
        );
        assert_eq!(
            parse_args(&args("type 42 hello world")).unwrap(),
            Op::Type {
                window: 42,
                text: "hello world".into(),
                element: None,
                foreground: false,
                per_key: false,
                screenshot: false,
            }
        );
        assert!(parse_args(&args("key 42 cmd+nope+s")).is_err());
        assert_eq!(
            parse_args(&args("scroll 42 300 --at 5,6")).unwrap(),
            Op::Scroll {
                window: 42,
                x: Some(5.),
                y: Some(6.),
                element: None,
                dy: 300.,
                foreground: false,
                screenshot: false,
            }
        );
        assert_eq!(
            parse_args(&args("screenshot --app Safari")).unwrap(),
            Op::Screenshot {
                window: None,
                app: Some("Safari".into()),
                pid: None
            }
        );
        assert!(parse_args(&args("click notanid 1 2")).is_err());
        let json = r#"{"op":"click","window":7,"x":1,"y":2}"#;
        assert_eq!(
            serde_json::from_str::<Op>(json).unwrap(),
            Op::Click {
                window: 7,
                x: Some(1.),
                y: Some(2.),
                element: None,
                button: Button::Left,
                count: 1,
                foreground: false,
                screenshot: false,
            }
        );
    }

    #[test]
    fn foreground_forces_the_foreground_path_on_every_input_op() {
        assert_eq!(
            parse_args(&args("click 42 10 20 --foreground")).unwrap(),
            Op::Click {
                window: 42,
                x: Some(10.),
                y: Some(20.),
                element: None,
                button: Button::Left,
                count: 1,
                foreground: true,
                screenshot: false,
            }
        );
        for line in [
            "type 42 hi --foreground",
            "key 42 enter --foreground",
            "scroll 42 300 --foreground",
        ] {
            assert!(parse_args(&args(line)).unwrap().foreground_only(), "{line}");
        }
        // The flag is not part of the text.
        assert_eq!(
            parse_args(&args("type 42 hi --foreground")).unwrap(),
            Op::Type {
                window: 42,
                text: "hi".into(),
                element: None,
                per_key: false,
                foreground: true,
                screenshot: false,
            }
        );
        // Without it, the background path is tried first.
        for line in ["click 42 1 2", "type 42 hi", "key 42 enter", "scroll 42 3"] {
            assert!(
                !parse_args(&args(line)).unwrap().foreground_only(),
                "{line}"
            );
        }
        // The `screen` tool's option.
        let json = r#"{"op":"key","window":7,"keys":"enter","foreground":true}"#;
        assert!(serde_json::from_str::<Op>(json).unwrap().foreground_only());
        let json = r#"{"op":"type","window":7,"text":"x"}"#;
        assert!(!serde_json::from_str::<Op>(json).unwrap().foreground_only());
        // Ops that send no input ignore it.
        let json = r#"{"op":"windows","foreground":true}"#;
        assert!(!serde_json::from_str::<Op>(json).unwrap().foreground_only());
        assert!(USAGE.contains("--foreground"));
    }

    fn el(role: &str, subrole: &str, pressable: bool, focusable: bool) -> AxElement {
        AxElement {
            role: role.into(),
            subrole: subrole.into(),
            pressable,
            focusable,
        }
    }

    #[test]
    fn a_left_click_presses_the_control_at_the_point_or_a_parent() {
        assert_eq!(
            click_route(Button::Left, 1, &[el("AXButton", "", true, false)]),
            ClickRoute::Press(0)
        );
        // VS Code's activity bar: the text inside a radio button.
        let chain = [
            el("AXStaticText", "", false, false),
            el("AXGroup", "", false, false),
            el("AXRadioButton", "", true, false),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Press(2));
        for role in [
            "AXButton",
            "AXRadioButton",
            "AXCheckBox",
            "AXLink",
            "AXMenuItem",
            "AXMenuButton",
            "AXPopUpButton",
            "AXDisclosureTriangle",
        ] {
            assert!(is_control(role), "{role}");
            assert_eq!(
                click_route(Button::Left, 1, &[el(role, "", true, false)]),
                ClickRoute::Press(0),
                "{role}"
            );
        }
        // A control without AXPress: its parent may have one.
        let chain = [
            el("AXButton", "", false, false),
            el("AXCheckBox", "", true, false),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Press(1));
    }

    #[test]
    fn title_bar_buttons_are_never_pressed_in_the_background() {
        // The green button entered full screen and switched Spaces.
        for subrole in [
            "AXCloseButton",
            "AXMinimizeButton",
            "AXZoomButton",
            "AXFullScreenButton",
        ] {
            assert_eq!(
                click_route(Button::Left, 1, &[el("AXButton", subrole, true, false)]),
                ClickRoute::Foreground,
                "{subrole}"
            );
            // Nor a control around one.
            let chain = [
                el("AXButton", subrole, true, false),
                el("AXButton", "", true, false),
            ];
            assert_eq!(
                click_route(Button::Left, 1, &chain),
                ClickRoute::Foreground,
                "{subrole}"
            );
        }
    }

    #[test]
    fn a_click_in_a_text_input_focuses_it() {
        for role in ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"] {
            assert!(is_text_input(role), "{role}");
            assert_eq!(
                click_route(Button::Left, 1, &[el(role, "", false, true)]),
                ClickRoute::Focus,
                "{role}"
            );
            // Not focusable: the foreground clicks.
            assert_eq!(
                click_route(Button::Left, 1, &[el(role, "", false, false)]),
                ClickRoute::Foreground,
                "{role}"
            );
        }
        // Only the element at the point is focused, not a parent.
        let chain = [
            el("AXStaticText", "", false, false),
            el("AXTextArea", "", false, true),
        ];
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Foreground);
        assert!(!is_text_input("AXGroup") && !is_control("AXGroup"));
    }

    #[test]
    fn other_clicks_fall_back_to_the_foreground() {
        let button = [el("AXButton", "", true, false)];
        // Right, middle and double clicks: AX has no press for them.
        assert_eq!(
            click_route(Button::Right, 1, &button),
            ClickRoute::Foreground
        );
        assert_eq!(
            click_route(Button::Middle, 1, &button),
            ClickRoute::Foreground
        );
        assert_eq!(
            click_route(Button::Left, 2, &button),
            ClickRoute::Foreground
        );
        // Nothing found at the point.
        assert_eq!(click_route(Button::Left, 1, &[]), ClickRoute::Foreground);
        // Web content's pressable groups do nothing a click would.
        assert_eq!(
            click_route(Button::Left, 1, &[el("AXGroup", "", true, false)]),
            ClickRoute::Foreground
        );
        // The walk up stops at a region: a press there acts on all of it.
        for container in [
            "AXWindow",
            "AXWebArea",
            "AXApplication",
            "AXScrollArea",
            "AXSplitGroup",
        ] {
            let chain = [
                el("AXGroup", "", true, false),
                el(container, "", true, false),
                el("AXButton", "", true, false),
            ];
            assert_eq!(
                click_route(Button::Left, 1, &chain),
                ClickRoute::Foreground,
                "{container}"
            );
        }
        // At most CLICK_DEPTH elements are looked at.
        let mut chain = vec![el("AXGroup", "", false, false); CLICK_DEPTH];
        chain.push(el("AXButton", "", true, false));
        assert_eq!(click_route(Button::Left, 1, &chain), ClickRoute::Foreground);
        chain.remove(0);
        assert_eq!(
            click_route(Button::Left, 1, &chain),
            ClickRoute::Press(CLICK_DEPTH - 1)
        );
    }

    #[test]
    fn input_ops_can_answer_the_window_picture_too() {
        for line in [
            "click 42 10 20 --screenshot",
            "type 42 hi --screenshot",
            "key 42 enter --screenshot",
            "scroll 42 100 --screenshot",
        ] {
            let op = parse_args(&args(line)).unwrap();
            assert!(op.wants_screenshot(), "{line}");
            assert_eq!(op.input_window(), Some(42), "{line}");
        }
        for line in [
            "click 42 10 20",
            "type 42 hi",
            "key 42 enter",
            "scroll 42 100",
            "screenshot --window 42",
        ] {
            assert!(
                !parse_args(&args(line)).unwrap().wants_screenshot(),
                "{line}"
            );
        }
        // The flags aren't typed, and they combine with --foreground.
        assert_eq!(
            parse_args(&args(
                "type 42 hi there --screenshot --per-key --foreground"
            ))
            .unwrap(),
            Op::Type {
                window: 42,
                text: "hi there".into(),
                element: None,
                per_key: true,
                foreground: true,
                screenshot: true,
            }
        );
        let json = r#"{"op":"key","window":7,"keys":"enter","screenshot":true}"#;
        assert!(serde_json::from_str::<Op>(json).unwrap().wants_screenshot());
        let json = r#"{"op":"type","window":7,"text":"x"}"#;
        assert_eq!(
            serde_json::from_str::<Op>(json).unwrap(),
            Op::Type {
                window: 7,
                text: "x".into(),
                element: None,
                per_key: false,
                foreground: false,
                screenshot: false,
            }
        );
    }

    #[test]
    fn the_caret_goes_before_the_character_at_the_point_or_after_the_text() {
        // TextEdit: "line two" is 20..28, its newline 28; the click's
        // character comes back with length 1.
        assert_eq!(caret_at((25, 1), 44), 25);
        // Right of a line's text: its newline, so the line's end.
        assert_eq!(caret_at((28, 1), 44), 28);
        assert_eq!(caret_at((0, 1), 44), 0);
        // Below the text no character answers (0, 0): a click there puts
        // the caret at the end, not the start.
        assert_eq!(caret_at((0, 0), 44), 44);
        // An empty field.
        assert_eq!(caret_at((0, 0), 0), 0);
    }

    #[test]
    fn keys_without_cmd_go_to_the_process_and_cmd_needs_the_front() {
        let keys = |k: &str| keys_in_background(&parse_keys(k).unwrap());
        assert!(keys("enter"));
        assert!(keys("escape right shift+left"));
        assert!(keys("ctrl+a alt+x ctrl+shift+tab f5"));
        // Menu key equivalents run only in the active app.
        assert!(!keys("cmd+a"));
        assert!(!keys("cmd+shift+s"));
        // One ⌘ chord sends the whole op through the front.
        assert!(!keys("enter cmd+s"));
    }

    #[test]
    fn text_goes_in_chunks_that_keep_characters_whole() {
        assert_eq!(text_chunks("hello world", 4), ["hell", "o wo", "rld"]);
        // 😀 is two UTF-16 units: never split, and alone when it can't fit.
        assert_eq!(text_chunks("a😀b", 2), ["a", "😀", "b"]);
        assert_eq!(text_chunks("😀", 1), ["😀"]);
        assert_eq!(text_chunks("ñandú", 20), ["ñandú"]);
        assert!(text_chunks("", 20).is_empty());
        let long = "x".repeat(45);
        assert_eq!(
            text_chunks(&long, 20)
                .iter()
                .map(|c| c.len())
                .collect::<Vec<_>>(),
            [20, 20, 5]
        );
    }

    #[test]
    fn a_picture_is_scaled_only_when_its_pixels_differ_from_the_window() {
        assert_eq!(picture_size((230, 408), (230., 408.)), None);
        // A Retina capture: twice the window's points.
        assert_eq!(picture_size((460, 816), (230., 408.)), Some((230, 408)));
        assert_eq!(picture_size((1001, 600), (500.4, 300.6)), Some((500, 301)));
        assert_eq!(picture_size((500, 301), (500.4, 300.6)), None);
        assert_eq!(picture_size((10, 10), (0.2, 0.)), Some((1, 1)));
    }

    #[test]
    fn chords_read_modifiers_then_a_key() {
        let chord = parse_chord("Cmd+Shift+S").unwrap();
        assert!(chord.modifiers.cmd && chord.modifiers.shift && !chord.modifiers.ctrl);
        assert_eq!(chord.key, Key::Char('s'));
        assert_eq!(parse_chord("enter").unwrap().key, Key::Enter);
        assert_eq!(parse_chord("ctrl+F5").unwrap().key, Key::F(5));
        assert_eq!(parse_chord("/").unwrap().key, Key::Char('/'));
        assert!(parse_chord("hyper+a").is_err());
        assert!(parse_chord("abc").is_err());
        assert_eq!(parse_keys("tab tab enter").unwrap().len(), 3);
        assert!(parse_keys("  ").is_err());
    }

    #[test]
    fn input_reaches_launched_apps_and_their_children_only() {
        // 100 launched 200, which started 300; 500 is the user's.
        let parent = |pid: u32| match pid {
            300 => Some(200),
            200 => Some(100),
            100 | 500 => Some(1),
            _ => None,
        };
        assert!(may_drive(100, &[100], parent));
        assert!(may_drive(300, &[100], parent));
        assert!(!may_drive(500, &[100], parent));
        assert!(!may_drive(500, &[], parent));
        // A loop in a broken process table ends.
        assert!(!may_drive(7, &[100], |p| Some(p + 1)));
    }

    #[test]
    fn a_window_is_in_front_once_no_other_app_covers_it() {
        let w = |id, pid, x, y, width, height| Window {
            id,
            pid,
            app: String::new(),
            title: String::new(),
            x,
            y,
            width,
            height,
        };
        let target = w(1, 10, 100., 100., 200., 300.);
        let at = (20., 30.);
        // Another app's window over the point: not yet.
        let cover = w(2, 20, 0., 0., 400., 400.);
        assert_eq!(in_front(&[cover.clone(), target.clone()], 1, at), None);
        // Reordered: in front, as it is now.
        let list = [target.clone(), cover];
        assert_eq!(in_front(&list, 1, at), Some(&target));
        // Another app's window over part of it, not the point (an
        // always-on-top one stays there): the point is reachable.
        let corner = w(3, 20, 250., 350., 100., 100.);
        let list = [corner.clone(), target.clone()];
        assert_eq!(in_front(&list, 1, at), Some(&target));
        // The same window over the point (screen 260, 360).
        assert_eq!(in_front(&list, 1, (160., 260.)), None);
        // Its own app's windows above it don't count.
        let own = w(4, 10, 0., 0., 400., 400.);
        assert_eq!(in_front(&[own, target.clone()], 1, at), Some(&target));
        assert_eq!(in_front(&[target], 9, at), None);
    }

    #[test]
    fn a_launch_never_takes_an_app_that_was_already_running() {
        let w = Window {
            id: 1,
            pid: 300,
            app: "TextEdit".into(),
            title: "Untitled".into(),
            x: 0.,
            y: 0.,
            width: 100.,
            height: 100.,
        };
        assert!(handed_off(&w, Some("textedit"), &[100, 200]));
        assert!(!handed_off(&w, Some("textedit"), &[100, 300]));
        assert!(!handed_off(&w, Some("Calculator"), &[]));
        assert!(!handed_off(&w, None, &[]));
    }

    #[test]
    fn launches_at_once_each_answer_their_own_window() {
        // 100 and 200 were started at once; 110 and 210 are their children.
        let parent = |pid| match pid {
            110 => Some(100),
            210 => Some(200),
            _ => Some(1),
        };
        // A launch may note itself among the ones waiting.
        let waiting = [100, 200];
        for (started, own, other) in [(100, 110, 210), (200, 210, 110)] {
            for pid in [started, own] {
                assert_eq!(other_launch(pid, started, &waiting, parent), None);
            }
            assert_eq!(
                other_launch(other, started, &waiting, parent),
                parent(other)
            );
        }
    }

    #[test]
    fn a_launch_answers_apps_launched_before_and_the_ones_it_hands_off_to() {
        let parent = |_| Some(1);
        // 100 already answered its window; 200 only told it to open another.
        for waiting in [[].as_slice(), &[200], &[200, 300]] {
            assert_eq!(other_launch(100, 200, waiting, parent), None);
        }
        // 200 handed off to 400, which isn't its child, while 300 waits.
        assert_eq!(other_launch(400, 200, &[200, 300], parent), None);
    }

    #[test]
    fn a_launch_answers_the_process_that_quits_the_app() {
        // 200 is a child of 100, which was started: quitting 100 ends both.
        let parent = |pid| (pid == 200).then_some(100);
        assert_eq!(app_pid(100, 100, parent), 100);
        assert_eq!(app_pid(100, 200, parent), 100);
        // `open -a` handed off to an app that isn't its child.
        assert_eq!(app_pid(100, 300, parent), 300);
    }

    #[test]
    fn an_element_flag_without_its_number_is_refused() {
        for line in [
            "type 42 hello --element",
            "key 42 enter --element",
            "scroll 42 3 --element",
        ] {
            assert!(parse_args(&args(line)).is_err(), "{line}");
        }
    }

    #[test]
    fn a_window_of_the_same_app_over_the_point_is_on_top_of_it() {
        let w = |id, pid, x| Window {
            id,
            pid,
            app: String::new(),
            title: String::new(),
            x,
            y: 0.,
            width: 100.,
            height: 100.,
        };
        let list = [w(2, 10, 50.), w(1, 10, 0.)];
        assert!(!on_top(&list, 1, (60., 10.)));
        assert!(on_top(&list, 1, (40., 10.)));
        assert!(on_top(&list, 2, (10., 10.)));
        assert!(!on_top(&list, 9, (10., 10.)));
        // A window manager's border around it, which clicks go through.
        assert!(on_top(&[w(3, 20, 0.), w(1, 10, 0.)], 1, (40., 10.)));
    }

    #[test]
    fn only_input_at_a_point_waits_for_the_window_to_be_uncovered() {
        let op = |line: &str| parse_args(&args(line)).unwrap();
        assert_eq!(op("click 42 10 20").point(200., 100.), Some((10., 20.)));
        assert_eq!(
            op("scroll 42 100 --at 5,6").point(200., 100.),
            Some((5., 6.))
        );
        assert_eq!(op("scroll 42 100").point(200., 100.), Some((100., 50.)));
        // Keys and text go to the focused window: no point to uncover.
        assert_eq!(op("type 42 hi").point(200., 100.), None);
        assert_eq!(op("key 42 enter").point(200., 100.), None);
    }

    #[test]
    fn windows_are_picked_by_app_or_pid() {
        let w = |id, pid, app: &str| Window {
            id,
            pid,
            app: app.into(),
            title: String::new(),
            x: 0.,
            y: 0.,
            width: 1.,
            height: 1.,
        };
        let list = [
            w(1, 10, "Finder"),
            w(2, 20, "Calculator"),
            w(3, 20, "Calculator"),
        ];
        assert_eq!(pick(&list, Some("calc"), None).map(|w| w.id), Some(2));
        assert_eq!(pick(&list, None, Some(10)).map(|w| w.id), Some(1));
        assert_eq!(pick(&list, Some("finder"), Some(20)), None);
    }

    fn steps(json: &str) -> Vec<Value> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_plan_reads_from_json() {
        let json = r#"{"op":"plan","window":7,"steps":[{"op":"key","keys":"enter"}]}"#;
        let op = parse_args(&["--json".into(), json.into()]).unwrap();
        assert_eq!(
            op,
            Op::Plan {
                window: 7,
                steps: steps(r#"[{"op":"key","keys":"enter"}]"#),
            }
        );
        assert!(USAGE.contains(r#""op":"plan""#));
    }

    #[test]
    fn a_plan_runs_in_order_and_stops_at_the_first_failure() {
        let plan = steps(
            r#"[{"op":"click","x":1,"y":2},{"op":"wait","until":"stable"},{"op":"type","text":"never"}]"#,
        );
        let mut acted = Vec::new();
        let ran = run_steps(7, &plan, |step| {
            acted.push(step.clone());
            match step {
                Step::Input(_) => Ok((json!({ "mode": "background" }), None)),
                Step::Wait(_) => Err(json!({ "error": { "kind": "timeout", "message": "busy" } })),
            }
        })
        .unwrap();
        assert_eq!(acted.len(), 2, "nothing runs after the failure");
        assert_eq!(
            acted[0],
            Step::Input(parse_args(&args("click 7 1 2")).unwrap())
        );
        assert_eq!(ran.done, [json!({ "mode": "background" })]);
        assert_eq!(
            ran.failed,
            Some(json!({ "step": 2, "kind": "timeout", "message": "busy" }))
        );
    }

    #[test]
    fn a_bad_step_anywhere_refuses_the_plan_before_any_input() {
        for (bad, why) in [
            (r#"{"op":"click","x":1}"#, "step 2: missing field `y`"),
            (
                r#"{"op":"key","keys":"hyper+a"}"#,
                "step 2: not a key: hyper+a",
            ),
            (
                r#"{"op":"wait","until":"later"}"#,
                "step 2: unknown variant `later`",
            ),
            (
                r#"{"op":"quit","pid":3}"#,
                "step 2: a step is click, type, key, scroll or wait",
            ),
            (
                r#"{"op":"plan","window":7,"steps":[]}"#,
                "step 2: a step is click, type, key, scroll or wait",
            ),
            (r#""enter""#, "step 2: a step is an object"),
        ] {
            let plan = steps(&format!(r#"[{{"op":"key","keys":"enter"}},{bad}]"#));
            let error = run_steps(7, &plan, |_| panic!("a step ran")).unwrap_err();
            assert!(error.starts_with(why), "{error}");
        }
        assert!(run_steps(7, &[], |_| panic!("a step ran")).is_err());
    }

    #[test]
    fn steps_follow_the_window_that_opened_until_it_closes() {
        let plan = steps(
            r#"[{"op":"key","keys":"a"},{"op":"wait","until":"opened","title":"Save"},{"op":"key","keys":"b"},
                {"op":"key","keys":"c","window":7},{"op":"wait","until":"closed"},{"op":"key","keys":"d"}]"#,
        );
        let mut windows = Vec::new();
        let ran = run_steps(7, &plan, |step| {
            windows.push(match &step {
                Step::Input(op) => op.input_window().unwrap(),
                Step::Wait(wait) => wait.window,
            });
            let opened = matches!(&step, Step::Wait(w) if w.until == Until::Opened).then_some(9);
            Ok((json!({}), opened))
        })
        .unwrap();
        assert_eq!(windows, [7, 7, 9, 7, 9, 7]);
        assert_eq!((ran.window, ran.failed), (7, None));
    }

    #[test]
    fn a_wait_is_bounded() {
        let wait = |json: &str| serde_json::from_str::<Wait>(json).unwrap().limit();
        let secs = std::time::Duration::from_secs;
        assert_eq!(wait(r#"{"window":1,"until":"stable"}"#), secs(5));
        assert_eq!(
            wait(r#"{"window":1,"until":"closed","timeout":12}"#),
            secs(12)
        );
        assert_eq!(
            wait(r#"{"window":1,"until":"closed","timeout":1e300}"#),
            secs(60)
        );
        assert_eq!(
            wait(r#"{"window":1,"until":"closed","timeout":-3}"#),
            secs(0)
        );
    }

    #[test]
    fn a_picture_is_still_once_unchanged_for_long_enough() {
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let mut still = Still::default();
        assert!(!still.see("a", at(0)));
        assert!(!still.see("a", at(150)));
        // A change starts the count again.
        assert!(!still.see("b", at(190)));
        assert!(!still.see("b", at(380)));
        assert!(still.see("b", at(390)));
    }

    #[test]
    fn elements_reads_from_the_command_line_and_json() {
        let op = Op::Elements { window: 42 };
        assert_eq!(parse_args(&args("elements 42")).unwrap(), op);
        let json = r#"{"op":"elements","window":42}"#;
        assert_eq!(parse_args(&["--json".into(), json.into()]).unwrap(), op);
        assert!(parse_args(&args("elements")).is_err());
        assert!(USAGE.contains("gentle-screen elements <window>"));
    }

    #[test]
    fn input_takes_an_element_instead_of_a_point() {
        for line in [
            "click 42 --element 5 --double",
            "type 42 --element 5 hi there",
            "key 42 enter --element 5",
            "scroll 42 300 --element 5",
        ] {
            let op = parse_args(&args(line)).unwrap();
            assert_eq!((op.input_window(), op.element()), (Some(42), Some(5)));
        }
        let Op::Type { text, .. } = parse_args(&args("type 42 --element 5 hi there")).unwrap()
        else {
            panic!("not a type");
        };
        assert_eq!(text, "hi there");
        assert!(parse_args(&args("click 42 --element five")).is_err());
        assert_eq!(parse_args(&args("click 42 1 2")).unwrap().element(), None);
        assert!(USAGE.contains("--element"));
    }

    #[test]
    fn a_click_or_scroll_takes_one_place_only() {
        let json = |op: &str| parse_args(&["--json".into(), op.into()]);
        for bad in [
            r#"{"op":"click","window":1}"#,
            r#"{"op":"click","window":1,"x":1}"#,
            r#"{"op":"click","window":1,"x":1,"y":2,"element":3}"#,
            r#"{"op":"click","window":1,"y":2,"element":3}"#,
            r#"{"op":"scroll","window":1,"dy":9,"x":1,"y":2,"element":3}"#,
        ] {
            assert!(json(bad).is_err(), "{bad}");
        }
        assert!(parse_args(&args("click 42 1 2 --element 5")).is_err());
        assert!(parse_args(&args("click 42")).is_err());
        assert!(parse_args(&args("scroll 42 300 --at 1,2 --element 5")).is_err());
        assert!(json(r#"{"op":"click","window":1,"element":3}"#).is_ok());
        // The window's middle, as before.
        let middle = json(r#"{"op":"scroll","window":1,"dy":9}"#).unwrap();
        assert_eq!(middle.point(200., 100.), Some((100., 50.)));
        // A plan is refused whole.
        let plan = steps(r#"[{"op":"key","keys":"a"},{"op":"click","element":3,"x":1,"y":1}]"#);
        let error = run_steps(7, &plan, |_| panic!("a step ran")).unwrap_err();
        assert!(error.starts_with("step 2: "), "{error}");
        let plan = steps(r#"[{"op":"click","element":3}]"#);
        let ran = run_steps(7, &plan, |step| {
            assert!(matches!(step, Step::Input(op) if op.element() == Some(3)));
            Ok((json!({}), None))
        });
        assert_eq!(ran.unwrap().failed, None);
    }

    #[test]
    fn an_element_click_lands_where_the_element_is() {
        let op = parse_args(&args("click 42 --element 5 --right")).unwrap();
        assert_eq!(op.point(200., 100.), None);
        assert_eq!(op.at((30., 40.)).point(200., 100.), Some((30., 40.)));
        let op = parse_args(&args("type 42 --element 5 hi")).unwrap();
        assert_eq!(op.clone().at((30., 40.)), op);
    }

    #[test]
    fn a_text_wait_needs_its_text() {
        for bad in [
            r#"[{"op":"wait","until":"text"}]"#,
            r#"[{"op":"wait","until":"text","text":" "}]"#,
        ] {
            assert!(
                run_steps(7, &steps(bad), |_| panic!("a step ran")).is_err(),
                "{bad}"
            );
        }
        let plan = steps(r#"[{"op":"wait","until":"text","text":"Saved"}]"#);
        let ran = run_steps(7, &plan, |step| {
            let Step::Wait(wait) = step else {
                panic!("not a wait");
            };
            assert_eq!(wait.until, Until::Text);
            assert_eq!(wait.text.as_deref(), Some("Saved"));
            assert_eq!(wait.limit(), Duration::from_secs(5));
            Ok((json!({}), None))
        });
        assert_eq!(ran.unwrap().failed, None);
    }

    /// Where there are none, the whole op is refused before any input.
    #[test]
    fn what_needs_elements_is_known_before_anything_is_sent() {
        let json = |op: &str| parse_args(&["--json".into(), op.into()]).unwrap();
        for op in [
            r#"{"op":"elements","window":1}"#,
            r#"{"op":"click","window":1,"element":3}"#,
            r#"{"op":"type","window":1,"text":"x","element":3}"#,
            r#"{"op":"plan","window":1,"steps":[{"op":"key","keys":"a"},{"op":"key","keys":"a","element":3}]}"#,
            r#"{"op":"plan","window":1,"steps":[{"op":"key","keys":"a"},{"op":"wait","until":"text","text":"x"}]}"#,
        ] {
            assert!(json(op).needs_elements(), "{op}");
        }
        for op in [
            r#"{"op":"windows"}"#,
            r#"{"op":"click","window":1,"x":1,"y":2}"#,
            r#"{"op":"plan","window":1,"steps":[{"op":"type","text":"text"},{"op":"wait","until":"stable"}]}"#,
        ] {
            assert!(!json(op).needs_elements(), "{op}");
        }
    }
}
