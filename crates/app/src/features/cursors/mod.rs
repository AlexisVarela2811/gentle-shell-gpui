//! Visual feedback only. A pointer never owns focus or sends an input event.
pub(crate) mod art;
mod badge;
mod library;
mod surface;

use crate::{features::browser::WebSurface, platform::instance::CursorEvent, shared::themes};
use gentle_core::cursor::{Action, Settings};
use gpui_kit::*;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use surface::Surface;

const KEY: &str = "agentCursors";
const MAX_OVERLAYS: usize = 16;
#[derive(Default)]
pub struct Cursors {
    prefs: Settings,
    library: library::Library,
    seen: Vec<String>,
    active: BTreeMap<String, Rc<RefCell<VecDeque<CursorEvent>>>>,
    children: BTreeMap<String, usize>,
    import_error: Option<String>,
}
impl Global for Cursors {}

pub fn init(cx: &mut App) {
    let prefs = themes::store_path()
        .and_then(|path| themes::read_key(&path, KEY))
        .and_then(|value| serde_json::from_value::<Settings>(value).ok())
        .unwrap_or_default()
        .normalized();
    cx.set_global(Cursors {
        prefs,
        ..Default::default()
    });
    if let Some(dir) = directory() {
        library::watch(dir, cx);
    }
}

pub fn directory() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|root| root.join("cursors"))
}

pub fn settings(cx: &App) -> Settings {
    cx.try_global::<Cursors>()
        .map(|c| c.prefs.clone())
        .unwrap_or_default()
}
pub fn save(settings: Settings, cx: &mut App) {
    let prefs = settings.normalized();
    if let Some(path) = themes::store_path()
        && let Err(error) = themes::write_key(&path, KEY, serde_json::json!(&prefs))
    {
        cx.global_mut::<Cursors>().import_error = Some(error.to_string());
        return;
    }
    cx.global_mut::<Cursors>().prefs = prefs;
}

pub fn choices(cx: &App) -> Vec<(String, String)> {
    cx.try_global::<Cursors>()
        .map(|c| {
            c.library
                .choices
                .iter()
                .map(|(id, name)| {
                    use crate::shared::language::text;
                    let name = match id.as_str() {
                        "petal" => text(cx, "settings.appearance.cursors.petal"),
                        "arrow" => text(cx, "settings.appearance.cursors.arrow"),
                        _ => name.clone(),
                    };
                    (id.clone(), name)
                })
                .collect()
        })
        .unwrap_or_default()
}
pub fn agents(cx: &App) -> Vec<(String, String)> {
    let Some(c) = cx.try_global::<Cursors>() else {
        return Vec::new();
    };
    let mut ids = c.seen.clone();
    for id in c.prefs.agents.keys() {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    ids.into_iter()
        .map(|id| {
            let label = c.children.get(&id).map_or_else(
                || id.chars().take(12).collect(),
                |slot| child_name(*slot, cx),
            );
            (id, label)
        })
        .collect()
}
pub fn preview(id: &str, cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<Cursors>()?
        .library
        .entries
        .get(id)
        .map(|entry| entry.preview.clone())
}
pub fn import_error(cx: &App) -> Option<String> {
    cx.try_global::<Cursors>()?.import_error.clone()
}
pub fn import(path: PathBuf, cx: &mut App) {
    let Some(dir) = directory() else { return };
    cx.spawn(async move |cx| {
        let result = cx
            .background_executor()
            .spawn(async move { art::import_file(&path, &dir) })
            .await;
        cx.update(|cx| {
            cx.global_mut::<Cursors>().import_error = result.as_ref().err().map(|error| {
                eprintln!("gentle-shell-gpui: cursor import: {error}");
                crate::shared::language::text(cx, "settings.appearance.cursors.failed")
            });
            if let Ok(selected) = result {
                save(
                    Settings {
                        selected,
                        ..settings(cx)
                    },
                    cx,
                );
            }
        });
    })
    .detach();
}

pub fn browser_event(
    surface: &Entity<WebSurface>,
    agent: String,
    action: Action,
    captured: [f64; 4],
    point: [f64; 4],
    cx: &mut AsyncWindowContext,
) {
    let _ = cx.update(|window, cx| {
        if let Some((x, y)) = surface.read(cx).cursor_point(window, captured, point) {
            show(
                CursorEvent {
                    agent,
                    x,
                    y,
                    action,
                },
                cx,
            );
        }
    });
}

#[derive(Clone, Copy)]
struct Pointer {
    start: Instant,
    from: (f64, f64),
    to: (f64, f64),
    action: Action,
}
impl Pointer {
    fn position(&self, speed: f32) -> (f64, f64) {
        let t = (self.start.elapsed().as_secs_f64() * f64::from(speed) / 0.15).min(1.);
        let mix = |a: f64, b: f64| b + (a - b) * (1. - t).powi(3);
        (mix(self.from.0, self.to.0), mix(self.from.1, self.to.1))
    }
}

fn child_name(slot: usize, cx: &App) -> String {
    format!(
        "{} {}",
        crate::shared::language::text(cx, "session.agents.column.agent"),
        slot + 1
    )
}

fn child_index(c: &mut Cursors, agent: &str) -> Option<usize> {
    agent.starts_with("child-").then(|| {
        // Only overlays expire. A child's number stays assigned for the app session.
        let next = c.children.len();
        *c.children.entry(agent.to_owned()).or_insert(next)
    })
}

pub fn show(event: CursorEvent, cx: &mut App) {
    let Some(_) = cx.try_global::<Cursors>() else {
        return;
    };
    let CursorEvent {
        agent,
        x,
        y,
        action,
    } = event;
    if !x.is_finite()
        || !y.is_finite()
        || x.abs() > 1e6
        || y.abs() > 1e6
        || agent.is_empty()
        || agent.len() > 128
        || !agent
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return;
    }
    let c = cx.global_mut::<Cursors>();
    if !c.seen.contains(&agent) {
        c.seen.insert(0, agent.clone());
        c.seen.truncate(16);
    }
    if let Some(pending) = c.active.get(&agent) {
        // Preserve short plans without letting stale feedback fall far behind input.
        let mut pending = pending.borrow_mut();
        if pending.len() == 4 {
            pending.pop_front();
        }
        pending.push_back(CursorEvent {
            agent,
            x,
            y,
            action,
        });
        return;
    }
    if c.active.len() >= MAX_OVERLAYS {
        return;
    }
    let Some(mut surface) = Surface::new() else {
        return;
    };
    let pending = Rc::new(RefCell::new(VecDeque::new()));
    c.active.insert(agent.clone(), pending.clone());
    let child = child_index(c, &agent);
    let label = child.map(|slot| (slot, child_name(slot, cx)));
    cx.spawn(async move |cx| {
        let badge = if let Some((slot, name)) = label {
            Some(
                cx.background_executor()
                    .spawn(async move { Arc::new(badge::Badge::new(slot, &name)) })
                    .await,
            )
        } else {
            None
        };
        let mut pointer = Pointer {
            start: Instant::now(),
            from: (x, y),
            to: (x, y),
            action,
        };
        let mut landed = false;
        loop {
            if landed && let Some(next) = pending.borrow_mut().pop_front() {
                pointer = Pointer {
                    start: Instant::now(),
                    from: pointer.to,
                    to: (next.x, next.y),
                    action: next.action,
                };
                landed = false;
            }
            let (prefs, sprite) = cx.read_global::<Cursors, _>(|c, _| {
                let id = c.prefs.agents.get(&agent).unwrap_or(&c.prefs.selected);
                let entries = &c.library.entries;
                let sprite = entries
                    .get(id)
                    .or_else(|| entries.get("petal"))
                    .map(|entry| entry.sprite.clone());
                (c.prefs.clone(), sprite)
            });
            let travel = if pointer.from == pointer.to {
                0.
            } else {
                0.15 / prefs.speed
            };
            let time = pointer.start.elapsed().as_secs_f32() - travel;
            if time >= 1.6 {
                break;
            }
            if let Some(sprite) = sprite {
                let action = if time < 0. {
                    Action::Move
                } else if time > 0.85 {
                    Action::Idle
                } else {
                    pointer.action
                };
                let speed = prefs.speed;
                // Shader readback must never stall input or the GPUI window thread.
                let badge = badge.clone();
                let frame = cx
                    .background_executor()
                    .spawn(async move {
                        let frame = sprite.frame(&prefs, action, time.max(0.));
                        if let Some(badge) = badge {
                            badge.apply(frame)
                        } else {
                            frame
                        }
                    })
                    .await;
                landed = time >= 0.06;
                let (x, y) = pointer.position(speed);
                surface.show(x, y, &frame);
            }
            cx.background_executor()
                .timer(Duration::from_millis(32))
                .await;
        }
        cx.update(|cx| {
            cx.global_mut::<Cursors>().active.remove(&agent);
        });
    })
    .detach();
}
