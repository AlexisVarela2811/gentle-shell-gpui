//! Reading a window's Accessibility elements (`gentle-screen elements`):
//! what is on screen in it, in tree order, for `gentle_core::screen::elements`
//! to list and number. Several attributes come in one message to the app;
//! a password field's value is never asked for.

use std::time::{Duration, Instant};

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use gentle_core::screen::elements::{Node, is_bare, is_skipped, list, may_read_value, visible};
use gentle_core::screen::{Window, is_control, is_text_input};

use super::{
    AX_ERROR, AXUIElementCopyMultipleAttributeValues, AXValueGetValue, Element, Outcome,
    ask_for_tree, frame_of, sent,
};

/// What bounds a reading: elements visited, depth, and time (each message
/// to a busy app may take up to a second).
const VISITED: usize = 4000;
const DEPTH: usize = 100;
const TIME: Duration = Duration::from_secs(3);
/// How long a web app gets to build its tree once asked.
const WEB_TREE: Duration = Duration::from_secs(2);
/// How long an element gets to take the focus.
const FOCUS: Duration = Duration::from_millis(500);

pub struct Reading {
    pub nodes: Vec<Node>,
    /// A bound, or an app too busy to answer, left some out.
    pub truncated: bool,
    /// Each node's element and the middle of what shows of it, relative to
    /// the window.
    places: Vec<Place>,
}

/// An element input can act on, and its point in the window.
#[derive(Clone)]
pub struct Place {
    element: Element,
    point: (f64, f64),
}

impl Reading {
    pub fn place(&self, node: usize) -> Option<Place> {
        self.places.get(node).cloned()
    }
}

impl Place {
    pub(super) fn element(&self) -> &Element {
        &self.element
    }

    pub fn point(&self) -> (f64, f64) {
        self.point
    }

    /// Give it the keyboard focus, unless it has it (asking again could
    /// select its text): an error when it doesn't take it, so what follows
    /// never types somewhere else.
    pub fn focus(&self) -> Result<(), String> {
        let focused = || {
            self.element
                .get("AXFocused")
                .and_then(|v| v.downcast::<CFBoolean>())
                .is_some_and(bool::from)
        };
        if focused() {
            return Ok(());
        }
        let refused =
            || "the element didn't take the keyboard focus; nothing was typed".to_string();
        let on = CFBoolean::true_value().as_CFType();
        if !self.element.settable("AXFocused")
            || sent(self.element.set("AXFocused", &on)) != Outcome::Sent
        {
            return Err(refused());
        }
        // Keys go to the app's main window: of several, make it this one. It
        // may come over other windows; the user's front app stays.
        if !focused()
            && let Some(window) = self.element.get("AXWindow").map(Element)
        {
            window.set("AXMain", &on);
        }
        let until = Instant::now() + FOCUS;
        while !focused() {
            if Instant::now() >= until {
                return Err(refused());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

/// The elements of window `w`. A web app with next to none is asked to
/// build its tree, and read until it has.
pub fn read(w: &Window) -> Result<Reading, String> {
    let app = Element::app(w.pid);
    let window = window_of(&app, w)?;
    let mut reading = walk(&window, w);
    let bare = |reading: &Reading| is_bare(&list(&reading.nodes).0);
    if bare(&reading) && ask_for_tree(&app) {
        let until = Instant::now() + WEB_TREE;
        while bare(&reading) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
            reading = walk(&window, w);
        }
    }
    Ok(reading)
}

/// `w` among its app's windows: by its frame, and its title when several
/// share it (two documents exactly over each other).
fn window_of(app: &Element, w: &Window) -> Result<Element, String> {
    let mut found = app.elements("AXWindows");
    found.retain(|e| e.is_window(w));
    if found.len() > 1 {
        found.retain(|e| e.text("AXTitle").unwrap_or_default() == w.title);
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err("this window gives no accessible elements: use its screenshot".into()),
        _ => Err("another window of the app has the same place and title: move one, or use its screenshot".into()),
    }
}

/// What is asked of every element at once.
const ATTRIBUTES: [&str; 14] = [
    "AXRole",
    "AXSubrole",
    "AXIdentifier",
    "ChromeAXNodeId",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXHelp",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXSelected",
    "AXChildren",
];

/// Depth first through what is in `window`, a parent before its children.
fn walk(window: &Element, w: &Window) -> Reading {
    let names: Vec<CFString> = ATTRIBUTES.iter().map(|a| CFString::new(a)).collect();
    let names = CFArray::from_CFTypes(&names);
    let title = window.text("AXTitle").filter(|t| !t.trim().is_empty());
    let started = Instant::now();
    let mut reading = Reading {
        nodes: Vec::new(),
        truncated: false,
        places: Vec::new(),
    };
    // -25204 (kAXErrorCannotComplete): too busy to say, not empty.
    let busy = |value: &Result<CFType, i32>| matches!(value, Err(-25204));
    let children = CFArray::from_CFTypes(&[CFString::new("AXChildren")]);
    let children = window.several(&children).map(|mut all| all.remove(0));
    let children = children.unwrap_or_else(Err);
    reading.truncated = busy(&children);
    let mut visited = 0;
    let frame = (w.x, w.y, w.width, w.height);
    let mut stack: Vec<(Element, Option<usize>, _, usize)> = children
        .as_ref()
        .map(list_of)
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|el| (el, None, frame, 0))
        .collect();
    while let Some((el, parent, clip, depth)) = stack.pop() {
        if visited == VISITED || started.elapsed() > TIME {
            reading.truncated = true;
            break;
        }
        visited += 1;
        let values = match el.several(&names) {
            Ok(values) => values,
            Err(code) => {
                // kAXErrorCannotComplete: the app is too busy. Anything else
                // is an element that just went.
                reading.truncated |= code == -25204;
                continue;
            }
        };
        // Without its place or name it can't be told from one like it.
        reading.truncated |= values.iter().any(busy);
        let value = |attr: &str| {
            let at = ATTRIBUTES.iter().position(|a| *a == attr)?;
            values.get(at)?.as_ref().ok()
        };
        let text = |attr: &str| {
            value(attr)
                .and_then(|v| v.downcast::<CFString>())
                .map(|s| s.to_string())
                .filter(|s| !s.trim().is_empty())
        };
        let is = |attr: &str| {
            value(attr)
                .and_then(|v| v.downcast::<CFBoolean>())
                .map(bool::from)
        };
        let role = text("AXRole").unwrap_or_default();
        if is_skipped(&role) {
            continue;
        }
        // No subrole is an answer (NoValue, AttributeUnsupported); any other
        // error leaves unknown whether it's a password field.
        let subrole = match &values[1] {
            Ok(_) => Some(text("AXSubrole").unwrap_or_default()),
            Err(-25212 | -25205) => Some(String::new()),
            Err(_) => None,
        };
        let open = may_read_value(&role, subrole.as_deref());
        let frame = value("AXPosition")
            .zip(value("AXSize"))
            .and_then(|(p, s)| frame_of(p, s));
        let shown = frame.and_then(|frame| visible(frame, clip));
        let empty = frame.is_none_or(|(.., width, height)| width <= 0. || height <= 0.);
        let mut children = Vec::new();
        // What has a size and is out of sight has nothing in sight in it.
        if open && (shown.is_some() || empty) {
            children = value("AXChildren").map(list_of).unwrap_or_default();
            // A long table answers only what shows of it.
            if ["AXTable", "AXOutline", "AXList"].contains(&role.as_str()) {
                let rows = el.elements("AXVisibleRows");
                if !rows.is_empty() {
                    children = el
                        .get("AXHeader")
                        .map(Element)
                        .into_iter()
                        .chain(rows)
                        .collect();
                }
            }
        }
        let used = is_control(&role) || is_text_input(&role);
        // Not known to be a password field: closed like one, but said.
        reading.truncated |=
            subrole.is_none() && value("AXChildren").is_some_and(|c| !list_of(c).is_empty());
        let content = if open && shown.is_some() && (used || children.is_empty()) {
            el.get("AXValue")
                .and_then(|v| plain(&v))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mut label = text("AXTitle").or_else(|| text("AXDescription"));
        if role == "AXStaticText" && !content.trim().is_empty() {
            label = Some(content.clone());
        }
        if label.is_none() && used && shown.is_some() {
            // A form's label beside its field.
            label = el.get("AXTitleUIElement").map(Element).and_then(|title| {
                let own = ["AXValue", "AXTitle"].iter().find_map(|a| title.text(a));
                own.filter(|_| title.role() == "AXStaticText")
            });
        }
        // A web app's outer group repeats the window's title, which changes
        // with what it shows.
        let titled = role == "AXGroup" && title.is_some() && label == title;
        let label = label
            .or_else(|| text("AXPlaceholderValue"))
            .or_else(|| text("AXHelp"))
            .filter(|_| !titled)
            .unwrap_or_default();
        let clip = match shown {
            Some(shown) if role == "AXScrollArea" => shown,
            _ => clip,
        };
        let node = reading.nodes.len();
        if depth == DEPTH {
            reading.truncated |= !children.is_empty();
        } else {
            let below = children.into_iter().rev();
            stack.extend(below.map(|child| (child, Some(node), clip, depth + 1)));
        }
        let point = shown.map_or((0., 0.), |(x, y, width, height)| {
            (x + width / 2. - w.x, y + height / 2. - w.y)
        });
        reading.places.push(Place { element: el, point });
        reading.nodes.push(Node {
            parent,
            role,
            subrole: subrole.unwrap_or_default(),
            identifier: text("AXIdentifier").unwrap_or_default(),
            web: value("ChromeAXNodeId").and_then(plain).unwrap_or_default(),
            label,
            value: content,
            on_screen: shown.is_some(),
            disabled: is("AXEnabled") == Some(false),
            focused: is("AXFocused") == Some(true),
            selected: is("AXSelected") == Some(true),
        });
    }
    reading
}

impl Element {
    /// The attributes `names`, each with its value or why it has none.
    fn several(&self, names: &CFArray<CFString>) -> Result<Vec<Result<CFType, i32>>, i32> {
        let mut out: CFArrayRef = std::ptr::null();
        // SAFETY: a live element, a list of names and an out pointer for a
        // Copy result; with no options an attribute without a value comes
        // as an AXValue holding its error.
        let code = unsafe {
            AXUIElementCopyMultipleAttributeValues(
                self.0.as_CFTypeRef(),
                names.as_concrete_TypeRef(),
                0,
                &mut out,
            )
        };
        if code != 0 || out.is_null() {
            return Err(code);
        }
        // SAFETY: a Copy result holding CF objects, owned from here.
        let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(out) };
        if values.len() != names.len() {
            return Err(0);
        }
        Ok(values
            .iter()
            .map(|value| {
                let mut error = 0i32;
                // SAFETY: only an AXValue is asked for its error, an i32.
                let failed = unsafe {
                    value.type_of() == AXValueGetTypeID()
                        && AXValueGetValue(value.as_CFTypeRef(), AX_ERROR, (&raw mut error).cast())
                };
                if failed {
                    Err(error)
                } else {
                    Ok(value.clone())
                }
            })
            .collect())
    }
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXValueGetTypeID() -> usize;
}

/// The elements in an attribute that holds a list of them.
fn list_of(value: &CFType) -> Vec<Element> {
    value
        .downcast::<CFArray>()
        .map(|list| {
            // SAFETY: AXChildren holds AXUIElements.
            let list: CFArray<CFType> =
                unsafe { CFArray::wrap_under_get_rule(list.as_concrete_TypeRef()) };
            list.iter().map(|e| Element(e.clone())).collect()
        })
        .unwrap_or_default()
}

/// A text, number or yes/no value as text.
fn plain(value: &CFType) -> Option<String> {
    if let Some(text) = value.downcast::<CFString>() {
        return Some(text.to_string());
    }
    if let Some(on) = value.downcast::<CFBoolean>() {
        return Some(u8::from(bool::from(on)).to_string());
    }
    value
        .downcast::<CFNumber>()?
        .to_f64()
        .map(|n| n.to_string())
}
