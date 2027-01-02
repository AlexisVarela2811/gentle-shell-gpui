//! Running one `gentle-screen` op: the launched-apps list, finding windows,
//! scaling captures, the input rule, and the JSON answer.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gentle_core::cursor::Action;
use gentle_core::screen::elements::{Listed, Numbering, is_bare, list, list_all, outline, shows};
use gentle_core::screen::{
    Mode, Op, Step, Still, Until, Wait, Window, app_pid, error, handed_off, matches, may_drive, ok,
    on_top, other_launch, parse_args, parse_keys, pick, picture_size, run_steps,
};
use image::RgbImage;
use serde_json::{Value, json};

use super::elements::{self, Place};
use super::{NO_ELEMENTS, native, numbers, waiting};

/// `gentle-shell-gpui --screen <args>`: the exit code (1 for an error, 2
/// for bad arguments, 124 for a timeout).
pub fn run(args: Vec<String>) -> i32 {
    let op = match parse_args(&args) {
        Ok(op) => op,
        Err(usage) => {
            eprintln!("{usage}");
            return 2;
        }
    };
    let answer = answer(op).unwrap_or_else(|e| e);
    println!("{answer}");
    match answer["error"]["kind"].as_str() {
        // A plan that stopped half way.
        None if answer["ok"]["done"] == false => 1,
        None => 0,
        Some("timeout") => 124,
        Some(_) => 1,
    }
}

fn answer(op: Op) -> Result<Value, Value> {
    if op.needs_elements() && !cfg!(target_os = "macos") {
        return Err(error("unsupported", NO_ELEMENTS));
    }
    let mut launched = Launched::load();
    // Not before an input, which has nothing to wait for.
    if op.input_window().is_none()
        && let Some(dir) = numbers::dir()
    {
        numbers::forget(&dir, |window, pid| {
            super::owner(window).is_ok_and(|owner| owner != Some(pid))
        });
    }
    match op {
        Op::Windows { app, pid } => {
            let list: Vec<Value> = windows()?
                .into_iter()
                .filter(|w| matches(w, app.as_deref(), pid))
                .map(|w| describe(&w, &launched))
                .collect();
            Ok(ok(json!({ "windows": list })))
        }
        Op::Launch {
            command,
            cwd,
            app,
            wait,
        } => launch(
            &mut launched,
            command,
            cwd,
            app.as_deref(),
            wait.unwrap_or(20.),
        ),
        Op::Screenshot { window, app, pid } => {
            if window.is_none() && app.is_none() && pid.is_none() {
                let picture = native::capture_screen().map_err(|e| error("failed", e))?;
                return save(picture, None);
            }
            let found = match window {
                Some(id) => find(id)?,
                None => pick(&windows()?, app.as_deref(), pid).cloned(),
            }
            .ok_or_else(not_found)?;
            let picture = native::capture_window(&found).map_err(|e| error("failed", e))?;
            save(picture, Some(&found))
        }
        Op::Elements { window } => {
            let w = drivable(&launched, window)?;
            native::input_ready().map_err(|e| error("permission", e))?;
            with_elements(json!({ "window": w.id }), &w).map(ok)
        }
        Op::Quit { pid } => {
            if !launched.pids.contains(&pid) {
                return Err(error(
                    "not_allowed",
                    "gentle-screen only quits apps it launched",
                ));
            }
            if let Some(dir) = numbers::dir() {
                numbers::forget(&dir, |_, of| may_drive(of, &[pid], native::parent));
            }
            stop(pid);
            launched.pids.retain(|p| *p != pid);
            launched.save();
            Ok(ok(json!({ "quit": pid })))
        }
        Op::Plan { window, steps } => plan(&launched, window, &steps),
        input => drive(&launched, input),
    }
}

fn windows() -> Result<Vec<Window>, Value> {
    native::windows().map_err(|e| error("failed", e))
}

/// Window `id`, looked up alone (not the whole list).
fn find(id: u64) -> Result<Option<Window>, Value> {
    native::window(id).map_err(|e| error("failed", e))
}

fn not_found() -> Value {
    error("not_found", "no such window (see `gentle-screen windows`)")
}

/// After input, before the window's picture (`--screenshot`): time for
/// the app to handle the events and draw a few frames at 60 Hz (Calculator
/// showed a click with no wait at all; apps with transitions take longer,
/// and the agent can look again). Plain input doesn't wait: the agent's
/// next command is a new process anyway, and the events are queued in
/// order.
const SETTLE: Duration = Duration::from_millis(60);

fn describe(w: &Window, launched: &Launched) -> Value {
    json!({
        "window": w.id,
        "pid": w.pid,
        "app": w.app,
        "title": w.title,
        "x": w.x, "y": w.y, "width": w.width, "height": w.height,
        "launched": launched.allows(w.pid),
    })
}

/// One input op, and the window's picture after it when it asks for one.
fn drive(launched: &Launched, op: Op) -> Result<Value, Value> {
    let id = op.input_window().unwrap_or_default();
    let screenshot = op.wants_screenshot();
    let answer = json!({ "done": true, "mode": input(launched, op, &mut None)? });
    if !screenshot {
        return Ok(ok(answer));
    }
    std::thread::sleep(SETTLE);
    Ok(ok(with_picture(with_changes(answer, id), id)))
}

/// The numbers window `w`'s last `elements` gave, if it was asked for them.
fn numbers(w: &Window) -> Option<Numbering> {
    numbers::load(&numbers::dir()?, w)
}

/// A window's elements, numbered.
struct Numbered {
    listed: Vec<Listed>,
    numbers: Vec<u32>,
    changes: String,
    truncated: bool,
}

/// Read window `w`'s elements, number them after `last`, and keep that as
/// its last answer.
fn number(w: &Window, mut last: Numbering) -> Result<Numbered, Value> {
    let reading = elements::read(w).map_err(|e| error("failed", e))?;
    let (listed, cut) = list(&reading.nodes);
    let truncated = reading.truncated || cut;
    let (numbers, changes) = last.number(&listed, truncated);
    let dir = numbers::dir().ok_or_else(|| error("failed", "no data folder to number them in"))?;
    numbers::save(&dir, w, &last).map_err(|e| {
        error(
            "failed",
            format!("couldn't keep the elements' numbers: {e}"),
        )
    })?;
    Ok(Numbered {
        listed,
        numbers,
        changes,
        truncated,
    })
}

/// `answer` with window `w`'s elements as numbered text.
fn with_elements(mut answer: Value, w: &Window) -> Result<Value, Value> {
    let last = numbers(w).unwrap_or_else(|| Numbering::new(w.pid));
    let read = number(w, last)?;
    let mut text = outline(&read.listed, &read.numbers);
    if is_bare(&read.listed) {
        text += "\n(almost nothing in this window is accessible: ask again if it is still loading, else use its screenshot, and x and y)";
    }
    answer["elements"] = text.trim_start().into();
    if read.truncated {
        answer["truncated"] = true.into();
    }
    Ok(answer)
}

/// After this long a new window's elements are answered as they are: VS Code
/// takes about 3 s to have them.
const FILL: Duration = Duration::from_secs(4);

/// `launch`'s answer: the new window `w`, and its elements once it has some
/// and their count holds. The app did start: what fails here says so beside
/// the window. `None` when the window went away meanwhile (a splash).
fn opened(launched: &Launched, started: u32, mut w: Window) -> Option<Value> {
    // The pid as of the answer: a script that started the app may have ended.
    let answer = |w: &Window| {
        json!({
            "pid": app_pid(started, w.pid, native::parent),
            "window": describe(w, launched),
        })
    };
    if !cfg!(target_os = "macos") {
        return Some(answer(&w));
    }
    let unread = |w: &Window, e: Value| {
        let mut answer = answer(w);
        answer["elements_error"] = e["error"].clone();
        answer
    };
    if let Err(e) = native::input_ready() {
        return Some(unread(&w, error("permission", e)));
    }
    let until = Instant::now() + FILL;
    let mut last = None;
    loop {
        // It may move while it opens.
        match find(w.id) {
            Ok(now) => w = now?,
            Err(e) => return Some(unread(&w, e)),
        }
        let count = elements::read(&w)
            .map(|reading| list(&reading.nodes).0)
            .ok()
            .filter(|listed| !is_bare(listed))
            .map(|listed| listed.len());
        if (count.is_some() && count == last) || Instant::now() >= until {
            return match with_elements(answer(&w), &w) {
                Ok(answer) => Some(answer),
                Err(_) if matches!(find(w.id), Ok(None)) => None,
                Err(e) => Some(unread(&w, e)),
            };
        }
        last = count;
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// `answer` with what changed in window `id` since its last answer, when
/// its elements were asked for. As with the picture, the input happened:
/// what fails here says so beside `done`.
fn with_changes(mut answer: Value, id: u64) -> Value {
    if let Ok(Some(w)) = find(id)
        && let Some(last) = numbers(&w)
    {
        match number(&w, last) {
            Ok(read) => answer["changes"] = read.changes.into(),
            Err(e) => answer["changes_error"] = e["error"].clone(),
        }
    }
    answer
}

/// The element of window `w` its last answer numbered `n`, as it is now.
fn place(w: &Window, n: u32) -> Result<Place, Value> {
    let stale = |why: &str| error("stale", format!("{why}; nothing was sent"));
    let last = numbers(w)
        .ok_or_else(|| stale("this window's elements have no numbers yet: ask `elements` first"))?;
    let reading = elements::read(w).map_err(|e| error("failed", e))?;
    if reading.truncated {
        return Err(stale(&format!(
            "the window couldn't be read whole, so element {n} can't be told from one like it: try again, or use x and y"
        )));
    }
    last.find(n, &list_all(&reading.nodes))
        .and_then(|el| reading.place(el.node))
        .ok_or_else(|| {
            stale(&format!(
                "element {n} is gone, or can't be told from another like it: ask `elements` again, or use x and y for one of several alike"
            ))
        })
}

/// `answer` with window `id`'s picture. The input happened: a picture that
/// fails says so beside `done` rather than as an error the agent would retry
/// the input for. The window is read again, since the input may have moved
/// or closed it.
fn with_picture(mut answer: Value, id: u64) -> Value {
    let picture = match find(id) {
        Ok(Some(w)) => native::capture_window(&w)
            .map_err(|e| error("failed", e))
            .and_then(|picture| save(picture, Some(&w))),
        Ok(None) => Err(not_found()),
        Err(e) => Err(e),
    };
    match picture {
        Ok(picture) => answer["screenshot"] = picture["ok"].clone(),
        Err(e) => answer["screenshot_error"] = e["error"].clone(),
    }
    answer
}

/// Several inputs and waits in one go, and the picture at the end (or where
/// it stopped).
fn plan(launched: &Launched, window: u64, steps: &[Value]) -> Result<Value, Value> {
    drivable(launched, window)?;
    let mut seen: Vec<u64> = windows()?.iter().map(|w| w.id).collect();
    let mut last_target = None;
    let ran = run_steps(window, steps, |step| match step {
        Step::Input(op) => {
            let mode = input(launched, op, &mut last_target)?;
            // Between separate commands the next process's start gives the
            // app this time.
            std::thread::sleep(SETTLE);
            Ok((json!({ "mode": mode }), None))
        }
        Step::Wait(wait) => wait_for(launched, &wait, &mut seen),
    })
    .map_err(|e| error("bad_op", e))?;
    let mut answer = json!({
        "done": ran.failed.is_none(),
        "steps": ran.done,
        "window": ran.window,
    });
    if let Some(failed) = ran.failed {
        answer["failed"] = failed;
    }
    Ok(ok(with_picture(with_changes(answer, window), ran.window)))
}

/// Wait until what `wait` names happens, or fail at its limit. `seen` are
/// the windows that don't count as opened.
fn wait_for(
    launched: &Launched,
    wait: &Wait,
    seen: &mut Vec<u64>,
) -> Result<(Value, Option<u64>), Value> {
    let until = Instant::now() + wait.limit();
    let mut still = Still::default();
    loop {
        match wait.until {
            Until::Stable => {
                let w = drivable(launched, wait.window)?;
                let picture = native::capture_window(&w).map_err(|e| error("failed", e))?;
                if still.see(picture, Instant::now()) {
                    return Ok((json!({ "stable": wait.window }), None));
                }
            }
            Until::Opened => {
                let found = windows()?.into_iter().find(|w| {
                    !seen.contains(&w.id)
                        && launched.allows(w.pid)
                        && wait
                            .title
                            .as_ref()
                            .is_none_or(|t| w.title.to_lowercase().contains(&t.to_lowercase()))
                });
                if let Some(w) = found {
                    seen.push(w.id);
                    return Ok((json!({ "opened": describe(&w, launched) }), Some(w.id)));
                }
            }
            Until::Closed => {
                if find(wait.window)?.is_none() {
                    return Ok((json!({ "closed": wait.window }), None));
                }
            }
            Until::Text => {
                let w = drivable(launched, wait.window)?;
                native::input_ready().map_err(|e| error("permission", e))?;
                let text = wait.text.as_deref().unwrap_or_default();
                // A window that can't be read now (it's moving) may be later.
                if elements::read(&w).is_ok_and(|reading| shows(&reading.nodes, text)) {
                    return Ok((json!({ "text": text }), None));
                }
            }
        }
        if Instant::now() >= until {
            let what = match wait.until {
                Until::Stable => "the window kept changing",
                Until::Opened => "no such window opened",
                Until::Closed => "the window is still open",
                Until::Text => "no element showed the text",
            };
            let limit = wait.limit().as_secs_f64();
            return Err(error("timeout", format!("{what} after {limit} s")));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Window `id`, if input may reach it.
fn drivable(launched: &Launched, id: u64) -> Result<Window, Value> {
    let w = find(id)?.ok_or_else(not_found)?;
    if !launched.allows(w.pid) {
        return Err(error(
            "not_allowed",
            format!(
                "{} wasn't started by `gentle-screen launch`; input only reaches apps it launched, never one you're using",
                w.app
            ),
        ));
    }
    Ok(w)
}

/// Click, type, key or scroll in a window of an app `launch` started: in
/// the background when the OS can (macOS), else through the front. Answers
/// which.
fn input(
    launched: &Launched,
    op: Op,
    last_target: &mut Option<(u64, (f64, f64))>,
) -> Result<Mode, Value> {
    let w = &drivable(launched, op.input_window().unwrap_or_default())?;
    native::input_ready().map_err(|e| error("permission", e))?;
    let on = op.element().map(|n| place(w, n)).transpose()?;
    let op = match (&on, op) {
        (Some(on), op @ (Op::Type { .. } | Op::Key { .. })) => {
            // Bad keys send nothing, not even the focus.
            if let Op::Key { keys, .. } = &op {
                parse_keys(keys).map_err(|e| error("failed", e))?;
            }
            on.focus().map_err(|e| error("failed", e))?;
            op
        }
        (on, op) => match on
            .as_ref()
            .map(Place::point)
            .or_else(|| op.point(w.width, w.height))
        {
            Some((x, y)) => {
                inside(w, x, y)?;
                op.at((x, y))
            }
            None => op,
        },
    };
    let on = on.as_ref();
    let point = op.point(w.width, w.height);
    let action = match op {
        Op::Click { .. } => Action::Click,
        Op::Scroll { .. } => Action::Scroll,
        _ => Action::Typing,
    };
    // A key (e.g. Tab) can change focus; scrolling can move the field.
    let retain_target = matches!(op, Op::Click { .. } | Op::Type { .. });
    // Only reuse a known keyboard target within this plan and window.
    let target = point
        .or_else(|| on.map(Place::point))
        .or_else(|| last_target.filter(|(id, _)| *id == w.id).map(|(_, p)| p));
    let focused;
    let (mode, window) =
        if !op.foreground_only() && background(w, &op, on).map_err(|e| error("failed", e))? {
            (Mode::Background, w)
        } else {
            // The window as it is once in front: bringing it there can move it.
            focused = native::focus(w, point).map_err(|e| error("failed", e))?;
            let w = &focused;
            // The element is this window's: a click on another one there isn't it.
            if let (Some(_), Some(point)) = (on, point)
                && !on_top(&windows()?, w.id, point)
            {
                return Err(error(
                    "failed",
                    "another window of the app covers the element; nothing was sent",
                ));
            }
            foreground(w, op).map_err(|e| error("failed", e))?;
            (Mode::Foreground, w)
        };
    *last_target = target
        .filter(|_| retain_target)
        .map(|point| (window.id, point));
    if let Some((x, y)) = target {
        // Background input can succeed through a covering window. Check both
        // other apps and siblings, using the existing layer-zero window list.
        let visible = !matches!(mode, Mode::Background)
            || windows().is_ok_and(|list| {
                gentle_core::screen::in_front(&list, window.id, (x, y)).is_some_and(|current| {
                    current.pid == window.pid && (current.x, current.y) == (window.x, window.y)
                }) && on_top(&list, window.id, (x, y))
            });
        if visible && inside(window, x, y).is_ok() {
            crate::platform::instance::cursor(window.x + x, window.y + y, action);
        }
    }
    Ok(mode)
}

/// The op without bringing the app forward: whether it was done.
#[cfg(target_os = "macos")]
fn background(w: &Window, op: &Op, on: Option<&Place>) -> Result<bool, String> {
    native::background(w, op, on)
}

/// Windows and Linux have no background path.
#[cfg(not(target_os = "macos"))]
fn background(_: &Window, _: &Op, _: Option<&Place>) -> Result<bool, String> {
    Ok(false)
}

/// The op through the front (its app brought forward first): events at the
/// window's place, the pointer moving to it.
fn foreground(w: &Window, op: Op) -> Result<(), String> {
    match op {
        Op::Click {
            x: Some(x),
            y: Some(y),
            button,
            count,
            ..
        } => native::click(w, x, y, button, count),
        Op::Type { text, per_key, .. } => native::type_text(w, &text, per_key),
        Op::Key { keys, .. } => {
            parse_keys(&keys).and_then(|chords| chords.iter().try_for_each(|c| native::key(w, c)))
        }
        Op::Scroll {
            x: Some(x),
            y: Some(y),
            dy,
            ..
        } => native::scroll(w, x, y, dy),
        _ => Ok(()),
    }
}

fn inside(w: &Window, x: f64, y: f64) -> Result<(), Value> {
    if (0. ..w.width).contains(&x) && (0. ..w.height).contains(&y) {
        Ok(())
    } else {
        Err(error(
            "bad_op",
            format!(
                "{x},{y} is outside the window ({}×{}): use its screenshot's pixels",
                w.width, w.height
            ),
        ))
    }
}

/// Write `picture` (a window's scaled to its size, so its pixels are click
/// points) to the temporary folder as a JPEG.
fn save(mut picture: RgbImage, window: Option<&Window>) -> Result<Value, Value> {
    if let Some(w) = window
        && let Some((width, height)) = picture_size(picture.dimensions(), (w.width, w.height))
    {
        // Area averaging: fast, and sharp enough for text at these ratios.
        picture = image::imageops::thumbnail(&picture, width, height);
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let path =
        std::env::temp_dir().join(format!("gentle-screen-{}-{stamp}.jpg", std::process::id()));
    let failed = |e: String| error("failed", e);
    let file = std::fs::File::create(&path).map_err(|e| failed(e.to_string()))?;
    let mut out = std::io::BufWriter::new(file);
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80)
        .encode_image(&picture)
        .map_err(|e| failed(e.to_string()))?;
    std::io::Write::flush(&mut out).map_err(|e| failed(e.to_string()))?;
    Ok(ok(json!({
        "path": path,
        "mime": "image/jpeg",
        "width": picture.width(),
        "height": picture.height(),
        "window": window.map(|w| w.id),
    })))
}

fn launch(
    launched: &mut Launched,
    command: Vec<String>,
    cwd: Option<String>,
    app: Option<&str>,
    wait: f64,
) -> Result<Value, Value> {
    let dir = numbers::dir();
    let mut others = Vec::new();
    let note = |others: &mut Vec<u32>| {
        if let Some(dir) = &dir {
            waiting::note(dir, others);
        }
    };
    // First: the window of one that no longer waits is in `before`.
    note(&mut others);
    if let Some(dir) = &dir {
        waiting::forget(dir);
    }
    let before: Vec<u64> = windows().unwrap_or_default().iter().map(|w| w.id).collect();
    let running = app.map(|_| running()).unwrap_or_default();
    let mut theirs = false;
    let mut process = std::process::Command::new(&command[0]);
    process
        .args(&command[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        process.current_dir(cwd);
    }
    detach(&mut process);
    let mut child = process
        .spawn()
        .map_err(|e| error("failed", format!("couldn't start {}: {e}", command[0])))?;
    // Before it is on the list, where another launch would take it for an
    // app launched earlier.
    let mut waiting = dir
        .as_deref()
        .and_then(|dir| waiting::Waiting::start(dir, child.id()).ok());
    let pid = child.id();
    launched.pids.push(pid);
    launched.save();
    let until = Instant::now() + Duration::from_secs_f64(wait.clamp(1., 120.));
    while Instant::now() < until {
        // Checked every 50 ms: a new window shows up within a frame or two
        // of the check that first can see it.
        std::thread::sleep(Duration::from_millis(50));
        // Later launches aren't on this one's list, but can match `app`.
        if app.is_some() {
            note(&mut others);
        }
        let Ok(list) = native::windows() else {
            continue;
        };
        // The app's first new window: from the process started or a child
        // of it, or (when the command hands off, `open -a`) from `app`.
        let mut new = list.into_iter().filter(|w| !before.contains(&w.id));
        let found = new.find(|w| {
            // Another launch's app opened it: this one's only when its
            // command ended, handing off to that app, and the other launch
            // has its own.
            if let Some(other) = other_launch(w.pid, pid, &others, native::parent)
                && !(matches(w, app, None)
                    && matches!(child.try_wait(), Ok(Some(_)))
                    && dir
                        .as_deref()
                        .is_some_and(|dir| waiting::leaves(dir, other, w.id)))
            {
                return false;
            }
            let ours = launched.allows(w.pid) || handed_off(w, app, &running);
            theirs |= !ours && app.is_some() && matches(w, app, None);
            ours
        });
        if let Some(w) = found {
            if let Some(waiting) = &mut waiting {
                let _ = waiting.answer(w.id);
            }
            // Even a child of the process started, which may end before it.
            if !launched.pids.contains(&w.pid) {
                launched.pids.push(w.pid);
                launched.save();
            }
            if let Some(answer) = opened(launched, pid, w) {
                return Ok(ok(answer));
            }
        }
    }
    let why = if theirs {
        "; its window opened in a copy that was already running, which may be the user's and stays out of reach: start a separate one (`open -n` on macOS)"
    } else {
        "; `gentle-screen windows` lists them"
    };
    Err(error(
        "timeout",
        format!(
            "{} started (pid {pid}) but showed no window of its own in {wait} s{why}",
            command[0]
        ),
    ))
}

/// Every process there is now.
fn running() -> Vec<u32> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, ProcessRefreshKind::new());
    system.processes().keys().map(|pid| pid.as_u32()).collect()
}

#[cfg(unix)]
fn detach(process: &mut std::process::Command) {
    use std::os::unix::process::CommandExt as _;
    // Its own process group: the agent's shell ending doesn't stop it.
    process.process_group(0);
}

#[cfg(windows)]
fn detach(process: &mut std::process::Command) {
    use std::os::windows::process::CommandExt as _;
    use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, HANDLE_FLAGS, SetHandleInformation};
    use windows::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    process.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    // Windows hands every inheritable handle to the new process, even with
    // its stdio set to null: without this, the app would keep a copy of the
    // pipes the agent's tool reads this answer from, and the tool (and its
    // Stop) would wait until that app exits. Unix closes them on exec.
    for std in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: plain Win32 calls on this process's own standard handles.
        unsafe {
            if let Ok(handle) = GetStdHandle(std) {
                let _ = SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAGS(0));
            }
        }
    }
}

/// Ask the app to end, as `kill <pid>` (SIGTERM) did, without spawning it.
#[cfg(unix)]
fn stop(pid: u32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const SIGTERM: i32 = 15;
    // A pid of 0 or less would signal a whole process group.
    if let Ok(pid) = i32::try_from(pid)
        && pid > 0
    {
        // SAFETY: a plain signal to one process `launch` started.
        unsafe { kill(pid, SIGTERM) };
    }
}

/// Ask the app (and the processes it started) to close their windows, as
/// `taskkill /PID <pid> /T` did, without spawning it.
#[cfg(windows)]
fn stop(pid: u32) {
    native::close(pid);
}

/// The processes `launch` started (`<data dir>/screen/launched.json`),
/// the only ones input may reach.
struct Launched {
    pids: Vec<u32>,
}

impl Launched {
    fn path() -> Option<PathBuf> {
        Some(
            crate::shared::data_dir::app()?
                .join("screen")
                .join("launched.json"),
        )
    }

    /// The list, without processes that ended.
    fn load() -> Self {
        let pids: Vec<u32> = Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            pids: pids.into_iter().filter(|p| native::alive(*p)).collect(),
        }
    }

    fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_string(&self.pids).unwrap_or_default());
    }

    fn allows(&self, pid: u32) -> bool {
        may_drive(pid, &self.pids, native::parent)
    }
}
