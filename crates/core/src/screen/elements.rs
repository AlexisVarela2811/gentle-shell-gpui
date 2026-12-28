//! A window as numbered text: which of its Accessibility elements an agent
//! is told about, how each reads, which number it keeps from one reading to
//! the next, and what changed between two. `features/screen` reads the
//! elements; this module never sees a secure field's value.
//!
//! An element is known by its place under its (listed) parent, its role and
//! identifier (and Chromium's number for it, on a page), and its label: never by its value, which typing changes.
//! Where that names more than one element, none of them can be acted on by
//! number ([`Numbering::find`]).

use std::hash::{Hash as _, Hasher as _};

use serde::{Deserialize, Serialize};

use super::{TITLE_BAR, is_control, is_text_input};

/// The most elements an answer lists.
const LISTED: usize = 500;
/// The most characters of a label or a value a line shows.
const SHOWN: usize = 200;

/// One Accessibility element as read, in tree order (a parent before its
/// children, one branch after another).
#[derive(Debug, Clone, Default)]
pub struct Node {
    /// Its parent's index among the nodes.
    pub parent: Option<usize>,
    pub role: String,
    pub subrole: String,
    /// The app's own name for it (`AXIdentifier`), often empty.
    pub identifier: String,
    /// Chromium's number for it on its page (`ChromeAXNodeId`), or empty.
    pub web: String,
    /// What names it; for a static text, its words.
    pub label: String,
    pub value: String,
    pub on_screen: bool,
    pub disabled: bool,
    pub focused: bool,
    pub selected: bool,
}

/// Whether an element's value may be read: never a password's, nor one of
/// an element that didn't say whether it is one (`subrole` is `None`).
pub fn may_read_value(role: &str, subrole: Option<&str>) -> bool {
    role != SECURE && subrole.is_some_and(|s| s != SECURE)
}

/// Whether an element and what is in it are left out: scroll bars (`scroll`
/// takes the area) and columns (their cells are the rows' too).
pub fn is_skipped(role: &str) -> bool {
    ["AXScrollBar", "AXColumn"].contains(&role)
}

const SECURE: &str = "AXSecureTextField";
const TEXT: &str = "AXStaticText";
const ROW: &str = "AXRow";

/// Roles worth a line without a label, besides controls and text inputs.
const ADJUSTABLE: [&str; 5] = [
    "AXSlider",
    "AXIncrementor",
    "AXColorWell",
    "AXDateField",
    "AXTimeField",
];

/// What tells an element from its siblings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Name {
    role: String,
    subrole: String,
    identifier: String,
    web: String,
    label: String,
}

impl Name {
    /// The same but for the label.
    fn like(&self, other: &Self) -> bool {
        self.role == other.role
            && self.subrole == other.subrole
            && self.identifier == other.identifier
            && self.web == other.web
    }

    /// Whether it is known without its label: by an identifier the app gave
    /// it, or as the page itself, titled after what it shows, where what is
    /// in it has Chromium's numbers. Those alone name nothing: another page
    /// may count from the start again.
    fn may_be_relabelled(&self) -> bool {
        !self.identifier.is_empty() || (self.role == "AXWebArea" && !self.web.is_empty())
    }

    /// `button "Save"`.
    fn words(&self) -> String {
        // These say more than their role (a button, a text field).
        let telling = TITLE_BAR.contains(&self.subrole.as_str())
            || [SECURE, "AXSearchField", "AXSwitch", "AXToggle"].contains(&self.subrole.as_str());
        let role = match self.role.as_str() {
            _ if telling => words(&self.subrole),
            TEXT => "text".into(),
            role => words(role),
        };
        if self.label.is_empty() {
            role
        } else {
            format!("{role} {}", quoted(&self.label))
        }
    }
}

/// An element the answer lists.
#[derive(Debug, Clone)]
pub struct Listed {
    /// Its index among the nodes.
    pub node: usize,
    /// Its closest listed parent's index among the listed.
    parent: Option<usize>,
    depth: usize,
    name: Name,
    /// Its line, without its number.
    line: String,
    /// Its label, value and states, whole (a line cuts long ones).
    mark: u64,
}

/// The nodes an answer lists, and whether it left some out for being too
/// many: those on screen that have a label or can be used. A table row
/// takes its first words as its label, so what repeats in every row (a
/// Delete button) can be told apart.
pub fn list(nodes: &[Node]) -> (Vec<Listed>, bool) {
    let mut listed = list_all(nodes);
    let cut = listed.len() > LISTED;
    listed.truncate(LISTED);
    (listed, cut)
}

/// All of them, for [`Numbering::find`]: a look-alike past the answer's end
/// counts too.
pub fn list_all(nodes: &[Node]) -> Vec<Listed> {
    // An icon font's letters (private use) say nothing.
    let icon = |s: &str| s.chars().all(|c| ('\u{e000}'..='\u{f8ff}').contains(&c));
    let mut labels: Vec<&str> = nodes
        .iter()
        .map(|n| {
            Some(n.label.trim())
                .filter(|l| !icon(l))
                .unwrap_or_default()
        })
        .collect();
    for (n, node) in nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.role == TEXT && n.on_screen)
    {
        let row = std::iter::successors(node.parent, |p| nodes[*p].parent)
            .find(|p| nodes[*p].role == ROW);
        if let Some(row) = row
            && labels[row].is_empty()
        {
            labels[row] = labels[n];
        }
    }
    let mut listed: Vec<Listed> = Vec::new();
    // For each node, the listed element its children go under.
    let mut under: Vec<Option<usize>> = Vec::with_capacity(nodes.len());
    for (n, node) in nodes.iter().enumerate() {
        let parent = node.parent.and_then(|p| under[p]);
        let role = node.role.as_str();
        let used = is_control(role) || is_text_input(role) || ADJUSTABLE.contains(&role);
        // A button's or a link's own words come as a text inside it too.
        let repeated = role == TEXT && parent.is_some_and(|p| listed[p].name.label == labels[n]);
        if !node.on_screen || repeated || (labels[n].is_empty() && (!used || role == TEXT)) {
            under.push(parent);
            continue;
        }
        let name = Name {
            role: node.role.clone(),
            subrole: node.subrole.clone(),
            identifier: node.identifier.clone(),
            web: node.web.clone(),
            label: labels[n].to_string(),
        };
        let toggle = ["AXCheckBox", "AXRadioButton"].contains(&role)
            || ["AXSwitch", "AXToggle"].contains(&node.subrole.as_str());
        let value = match node.value.as_str() {
            _ if !may_read_value(role, Some(&node.subrole)) || role == TEXT || toggle => "",
            value => value,
        };
        let states: Vec<&str> = [
            (toggle && node.value == "1", "checked"),
            (toggle && node.value == "2", "mixed"),
            (node.selected, "selected"),
            (node.focused, "focused"),
            // A caption often is, and it says nothing.
            (node.disabled && role != TEXT, "disabled"),
        ]
        .into_iter()
        .filter_map(|(on, state)| on.then_some(state))
        .collect();
        let mut line = name.words();
        if !value.is_empty() {
            line += &format!(" = {}", quoted(value));
        }
        for state in &states {
            line += &format!(" {state}");
        }
        let mut mark = std::hash::DefaultHasher::new();
        (&name.label, value, &states).hash(&mut mark);
        under.push(Some(listed.len()));
        listed.push(Listed {
            node: n,
            parent,
            depth: parent.map_or(0, |p| listed[p].depth + 1),
            name,
            line,
            mark: mark.finish(),
        });
    }
    listed
}

/// Whether so little of a window is listed that its picture says more:
/// nothing to use besides the title bar, and at most a text or two.
pub fn is_bare(listed: &[Listed]) -> bool {
    let inside = || {
        listed
            .iter()
            .filter(|el| !TITLE_BAR.contains(&el.name.subrole.as_str()))
    };
    inside().count() < 3
        && !inside().any(|el| is_control(&el.name.role) || is_text_input(&el.name.role))
}

/// Whether an element on screen has `text` in its label or value
/// (case-insensitive).
pub fn shows(nodes: &[Node], text: &str) -> bool {
    let text = text.to_lowercase();
    let has = |s: &str| s.to_lowercase().contains(&text);
    nodes.iter().any(|n| {
        n.on_screen
            && (has(&n.label) || (may_read_value(&n.role, Some(&n.subrole)) && has(&n.value)))
    })
}

/// The lines of an answer, each under its parent.
pub fn outline(listed: &[Listed], numbers: &[u32]) -> String {
    let lines: Vec<String> = listed
        .iter()
        .zip(numbers)
        .map(|(el, n)| format!("{}{n} {}", "  ".repeat(el.depth), el.line))
        .collect();
    lines.join("\n")
}

/// The numbers of one window's elements, as its last answer gave them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Numbering {
    /// The process whose window it is.
    pub pid: u32,
    /// The next number nothing had yet.
    next: u32,
    known: Vec<Known>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    number: u32,
    parent: Option<u32>,
    name: Name,
    mark: u64,
}

impl Numbering {
    pub fn new(pid: u32) -> Self {
        Self {
            pid,
            next: 1,
            known: Vec::new(),
        }
    }

    /// Number a new reading: what was there keeps its number, the rest get
    /// new ones, never a number used before. Also what changed since the
    /// last reading, a line each. A reading cut short (`truncated`) doesn't
    /// say what it lacks is gone, and keeps its number for when it's back.
    pub fn number(&mut self, now: &[Listed], truncated: bool) -> (Vec<u32>, String) {
        let same = self.same(now);
        let mut numbers: Vec<u32> = Vec::with_capacity(now.len());
        let mut known: Vec<Known> = Vec::with_capacity(now.len());
        let mut lines = Vec::new();
        for (el, same) in now.iter().zip(&same) {
            let before = same.map(|(k, _)| &self.known[k]);
            let number = before.map_or(self.next, |k| k.number);
            match before {
                None => {
                    self.next += 1;
                    lines.push(format!("+ {number} {}", el.line));
                }
                Some(k) if k.mark != el.mark => lines.push(format!("~ {number} {}", el.line)),
                Some(_) => {}
            }
            known.push(Known {
                number,
                parent: el.parent.map(|p| numbers[p]),
                name: el.name.clone(),
                mark: el.mark,
            });
            numbers.push(number);
        }
        let missing = self
            .known
            .iter()
            .enumerate()
            .filter(|(k, _)| !same.iter().flatten().any(|(found, _)| found == k))
            .map(|(_, known)| known);
        if truncated {
            known.extend(missing.take(LISTED).cloned());
        } else {
            let went = missing.map(|k| format!("- {} {}", k.number, k.name.words()));
            lines.splice(0..0, went);
        }
        self.known = known;
        (numbers, lines.join("\n"))
    }

    /// The element of `now` ([`list_all`] of a whole reading) that `number`
    /// named in the last answer, only when nothing else could be it.
    pub fn find<'a>(&self, number: u32, now: &'a [Listed]) -> Option<&'a Listed> {
        let same = self.same(now);
        let at = same.iter().position(
            |s| matches!(s, Some((k, certain)) if *certain && self.known[*k].number == number),
        )?;
        now.get(at)
    }

    /// For each element of `now`, the known one it is, and whether that is
    /// certain. Looked for under the same parent, by role, identifier and
    /// label; some may have a new label ([`Name::may_be_relabelled`]).
    /// Several alike keep their numbers in order so an answer doesn't call
    /// them new each time, but are never certain, nor is anything in them.
    fn same(&self, now: &[Listed]) -> Vec<Option<(usize, bool)>> {
        let mut same: Vec<Option<(usize, bool)>> = Vec::with_capacity(now.len());
        for (n, el) in now.iter().enumerate() {
            let parent = match el.parent {
                None => Some((None, true)),
                Some(p) => same[p].map(|(k, certain)| (Some(self.known[k].number), certain)),
            };
            let Some((parent, certain)) = parent else {
                same.push(None);
                continue;
            };
            let like: Vec<usize> = (0..now.len())
                .filter(|i| now[*i].parent == el.parent && now[*i].name.like(&el.name))
                .collect();
            let known_like: Vec<usize> = (0..self.known.len())
                .filter(|k| self.known[*k].parent == parent && self.known[*k].name.like(&el.name))
                .collect();
            let label = &el.name.label;
            let twins: Vec<usize> = like
                .iter()
                .copied()
                .filter(|i| now[*i].name.label == *label)
                .collect();
            let known_twins: Vec<usize> = known_like
                .iter()
                .copied()
                .filter(|k| self.known[*k].name.label == *label)
                .collect();
            same.push(match (twins.len(), known_twins.len()) {
                (1, 1) => Some((known_twins[0], certain)),
                (1, 0)
                    if like.len() == 1 && known_like.len() == 1 && el.name.may_be_relabelled() =>
                {
                    Some((known_like[0], certain))
                }
                (2.., 2..) => twins
                    .iter()
                    .position(|i| *i == n)
                    .and_then(|at| known_twins.get(at))
                    .map(|k| (*k, false)),
                _ => None,
            });
        }
        same
    }
}

/// `AXPopUpButton` as `pop up button`.
fn words(role: &str) -> String {
    let mut out = String::new();
    for c in role.strip_prefix("AX").unwrap_or(role).chars() {
        if c.is_uppercase() && !out.is_empty() {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// `text` on one line, in quotes, cut when long.
fn quoted(text: &str) -> String {
    let mut shown: String = text.chars().take(SHOWN).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    serde_json::Value::from(shown).to_string()
}

/// The part of `frame` inside `clip` (x, y, width, height), if any.
pub fn visible(
    frame: (f64, f64, f64, f64),
    clip: (f64, f64, f64, f64),
) -> Option<(f64, f64, f64, f64)> {
    let (x, y) = (frame.0.max(clip.0), frame.1.max(clip.1));
    let width = (frame.0 + frame.2).min(clip.0 + clip.2) - x;
    let height = (frame.1 + frame.3).min(clip.1 + clip.3) - y;
    (width > 0. && height > 0.).then_some((x, y, width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(parent: Option<usize>, role: &str, label: &str) -> Node {
        Node {
            parent,
            role: role.into(),
            label: label.into(),
            on_screen: true,
            ..Default::default()
        }
    }

    fn listed(nodes: &[Node]) -> Vec<Listed> {
        list(nodes).0
    }

    fn read(numbering: &mut Numbering, nodes: &[Node]) -> (String, String) {
        let now = listed(nodes);
        let (numbers, changes) = numbering.number(&now, false);
        (outline(&now, &numbers), changes)
    }

    /// The label of what `number` finds in `nodes`.
    fn found(numbering: &Numbering, number: u32, nodes: &[Node]) -> Option<String> {
        let now = listed(nodes);
        numbering
            .find(number, &now)
            .map(|el| nodes[el.node].label.clone())
    }

    #[test]
    fn an_outline_has_what_can_be_read_or_used_indented_by_nesting() {
        let mut nodes = vec![
            node(None, "AXGroup", ""),
            node(Some(0), "AXToolbar", "Main"),
            node(Some(1), "AXGroup", ""),
            node(Some(2), "AXButton", "Save"),
            // The button's own words, again.
            node(Some(3), "AXStaticText", "Save"),
            node(Some(0), "AXTextField", "Name"),
            node(Some(0), "AXCheckBox", "Bold"),
            node(Some(0), "AXPopUpButton", ""),
            node(Some(0), "AXStaticText", "Say \"hi\"\nnow"),
            node(Some(0), "AXStaticText", ""),
            node(Some(0), "AXImage", ""),
            node(Some(0), "AXButton", "Below the fold"),
        ];
        nodes[3].disabled = true;
        nodes[5].value = "Ana".into();
        nodes[5].focused = true;
        nodes[6].value = "1".into();
        nodes[6].selected = true;
        nodes[8].disabled = true;
        nodes[11].on_screen = false;
        let (text, _) = read(&mut Numbering::new(1), &nodes);
        assert_eq!(
            text,
            "1 toolbar \"Main\"\n  2 button \"Save\" disabled\n3 text field \"Name\" = \"Ana\" focused\n4 check box \"Bold\" checked selected\n5 pop up button\n6 text \"Say \\\"hi\\\"\\nnow\""
        );
    }

    #[test]
    fn title_bar_buttons_and_special_fields_say_what_they_are() {
        let mut nodes = vec![node(None, "AXButton", ""), node(None, "AXTextField", "")];
        nodes[0].subrole = "AXCloseButton".into();
        nodes[1].subrole = "AXSearchField".into();
        let (text, _) = read(&mut Numbering::new(1), &nodes);
        assert_eq!(text, "1 close button\n2 search field");
    }

    #[test]
    fn a_password_is_never_read_answered_nor_found() {
        assert!(!may_read_value("AXTextField", Some("AXSecureTextField")));
        assert!(!may_read_value("AXSecureTextField", Some("")));
        // It didn't answer whether it's one.
        assert!(!may_read_value("AXTextField", None));
        assert!(may_read_value("AXTextField", Some("")));
        let mut nodes = vec![node(None, "AXTextField", "Password")];
        nodes[0].subrole = "AXSecureTextField".into();
        nodes[0].value = "hunter2".into();
        let mut numbering = Numbering::new(1);
        let (text, _) = read(&mut numbering, &nodes);
        assert_eq!(text, "1 secure text field \"Password\"");
        assert!(!shows(&nodes, "hunter2"));
        // Not even that it changed.
        nodes[0].value = "hunter3".into();
        assert_eq!(read(&mut numbering, &nodes).1, "");
    }

    #[test]
    fn long_text_is_cut_and_a_change_past_the_cut_still_counts() {
        let mut nodes = vec![node(None, "AXTextArea", "")];
        nodes[0].value = "ñ".repeat(300);
        let mut numbering = Numbering::new(1);
        let line = format!("1 text area = \"{}…\"", "ñ".repeat(SHOWN));
        assert_eq!(read(&mut numbering, &nodes).0, line);
        // What is kept on disk has no value.
        assert!(!serde_json::to_string(&numbering).unwrap().contains('ñ'));
        nodes[0].value.push('!');
        assert_eq!(read(&mut numbering, &nodes).1, format!("~ {line}"));
    }

    #[test]
    fn too_many_elements_are_cut_and_said() {
        let nodes = |n: usize| -> Vec<Node> {
            (0..n)
                .map(|i| node(None, "AXButton", &i.to_string()))
                .collect()
        };
        let (all, cut) = list(&nodes(LISTED));
        assert_eq!((all.len(), cut), (LISTED, false));
        let (some, cut) = list(&nodes(LISTED + 1));
        assert_eq!((some.len(), cut), (LISTED, true));
    }

    #[test]
    fn a_look_alike_past_the_answers_end_still_makes_a_number_uncertain() {
        let mut nodes = vec![node(None, "AXButton", "Go")];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &nodes);
        nodes.extend((0..LISTED).map(|i| node(None, "AXButton", &i.to_string())));
        assert!(numbering.find(1, &list_all(&nodes)).is_some());
        nodes.push(node(None, "AXButton", "Go"));
        assert!(numbering.find(1, &list_all(&nodes)).is_none());
    }

    #[test]
    fn a_window_with_almost_nothing_listed_is_bare() {
        let mut nodes = vec![
            node(None, "AXButton", ""),
            node(None, "AXStaticText", "Game"),
        ];
        nodes[0].subrole = "AXCloseButton".into();
        assert!(is_bare(&listed(&[])));
        assert!(is_bare(&listed(&nodes)));
        nodes.push(node(None, "AXTextArea", ""));
        assert!(!is_bare(&listed(&nodes)));
    }

    #[test]
    fn numbers_stay_when_values_change_and_siblings_appear() {
        let mut nodes = vec![
            node(None, "AXTextField", "Name"),
            node(None, "AXButton", "Save"),
        ];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &nodes);
        nodes[0].value = "Ana".into();
        nodes.insert(1, node(None, "AXButton", "Clear"));
        assert_eq!(found(&numbering, 2, &nodes).as_deref(), Some("Save"));
        let (text, changes) = read(&mut numbering, &nodes);
        assert_eq!(
            text,
            "1 text field \"Name\" = \"Ana\"\n3 button \"Clear\"\n2 button \"Save\""
        );
        assert_eq!(
            changes,
            "~ 1 text field \"Name\" = \"Ana\"\n+ 3 button \"Clear\""
        );
        // Nothing did.
        assert_eq!(read(&mut numbering, &nodes).1, "");
    }

    #[test]
    fn a_number_that_went_is_never_used_again() {
        let one = [node(None, "AXButton", "One")];
        let two = [node(None, "AXButton", "Two")];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &one);
        assert_eq!(found(&numbering, 1, &two), None);
        assert_eq!(
            read(&mut numbering, &two).1,
            "- 1 button \"One\"\n+ 2 button \"Two\""
        );
        // Stored between commands.
        let stored = serde_json::to_string(&numbering).unwrap();
        let mut numbering: Numbering = serde_json::from_str(&stored).unwrap();
        // Back, as something new.
        read(&mut numbering, &one);
        assert_eq!(found(&numbering, 1, &one), None);
        assert_eq!(found(&numbering, 3, &one).as_deref(), Some("One"));
    }

    #[test]
    fn an_identifier_keeps_the_number_when_the_label_changes() {
        let mut nodes = vec![node(None, "AXButton", "Play")];
        nodes[0].identifier = "play".into();
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &nodes);
        nodes[0].label = "Pause".into();
        assert_eq!(found(&numbering, 1, &nodes).as_deref(), Some("Pause"));
        assert_eq!(read(&mut numbering, &nodes).1, "~ 1 button \"Pause\"");
        // One that others share doesn't name it.
        nodes.push(node(None, "AXButton", "Stop"));
        nodes[1].identifier = "play".into();
        read(&mut numbering, &nodes);
        nodes[0].label = "Play".into();
        assert_eq!(found(&numbering, 1, &nodes), None);
    }

    #[test]
    fn elements_that_look_alike_are_never_acted_on() {
        let twins = [node(None, "AXButton", "Go"), node(None, "AXButton", "Go")];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &twins);
        // Listed the same each time, but no number is certain.
        assert_eq!(read(&mut numbering, &twins).1, "");
        assert_eq!(found(&numbering, 1, &twins), None);
        // One went: which one is unknown, so neither number is it.
        let one = &twins[..1];
        assert_eq!(found(&numbering, 1, one), None);
        assert_eq!(found(&numbering, 2, one), None);
        read(&mut numbering, one);
        assert_eq!(found(&numbering, 3, one).as_deref(), Some("Go"));
        // One came: 3 could be either.
        assert_eq!(found(&numbering, 3, &twins), None);
        // Nor what is inside one of several alike.
        let inside = [
            node(None, "AXGroup", "Card"),
            node(Some(0), "AXButton", "Open"),
            node(None, "AXGroup", "Card"),
            node(Some(2), "AXButton", "Close"),
        ];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &inside);
        assert_eq!(found(&numbering, 2, &inside), None);
    }

    #[test]
    fn a_web_page_numbers_its_own_look_alikes() {
        // VS Code has two tab groups of the same name.
        let web = |parent, role: &str, label: &str, web: &str| Node {
            web: web.into(),
            ..node(parent, role, label)
        };
        let mut nodes = vec![
            web(None, "AXWebArea", "a.txt", "1"),
            web(Some(0), "AXTabGroup", "Views", "173"),
            web(Some(1), "AXRadioButton", "Search", "181"),
            web(Some(0), "AXTabGroup", "Views", "611"),
            web(Some(3), "AXRadioButton", "Search", "615"),
        ];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &nodes);
        let at = |numbering: &Numbering, number, nodes: &[Node]| {
            numbering.find(number, &listed(nodes)).map(|el| el.node)
        };
        assert_eq!(at(&numbering, 3, &nodes), Some(2));
        assert_eq!(at(&numbering, 5, &nodes), Some(4));
        // The page's title changes with the open file: it's the same page.
        nodes[0].label = "b.txt".into();
        assert_eq!(at(&numbering, 3, &nodes), Some(2));
        assert_eq!(read(&mut numbering, &nodes).1, "~ 1 web area \"b.txt\"");
        // Another page may count from the start again: the label must agree
        // too, and so must the number.
        nodes[2].label = "Delete".into();
        assert_eq!(at(&numbering, 3, &nodes), None);
        nodes[2].label = "Search".into();
        nodes[2].web = "900".into();
        assert_eq!(at(&numbering, 3, &nodes), None);
        // Without Chromium's numbers, a new title is another page.
        let mut plain = vec![
            node(None, "AXWebArea", "Ana"),
            node(Some(0), "AXButton", "Delete"),
        ];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &plain);
        plain[0].label = "Bo".into();
        assert_eq!(at(&numbering, 2, &plain), None);
    }

    #[test]
    fn an_icon_drawn_as_a_letter_is_no_label() {
        let nodes = [
            node(None, "AXButton", "\u{ea76}"),
            node(Some(0), "AXStaticText", "\u{ea76}"),
            node(None, "AXStaticText", "\u{ea76} Saved"),
        ];
        let (text, _) = read(&mut Numbering::new(1), &nodes);
        assert_eq!(text, "1 button\n2 text \"\u{ea76} Saved\"");
    }

    #[test]
    fn what_repeats_in_every_row_is_told_apart_by_the_row() {
        let row = |at: usize, who: &str| {
            [
                node(None, "AXRow", ""),
                node(Some(at), "AXCell", ""),
                node(Some(at + 1), "AXStaticText", who),
                node(Some(at + 1), "AXButton", "Delete"),
            ]
        };
        let nodes = [row(0, "Ana"), row(4, "Bo")].concat();
        let mut numbering = Numbering::new(1);
        assert_eq!(
            read(&mut numbering, &nodes).0,
            "1 row \"Ana\"\n  2 button \"Delete\"\n3 row \"Bo\"\n  4 button \"Delete\""
        );
        // An icon before the words doesn't name the row.
        let mut icon = row(0, "\u{ea7b}").to_vec();
        icon.push(node(Some(1), "AXStaticText", "Ana"));
        assert!(
            read(&mut Numbering::new(1), &icon)
                .0
                .starts_with("1 row \"Ana\"")
        );
        // Ana went and Bo took her place.
        let left = row(0, "Bo");
        assert_eq!(found(&numbering, 2, &left), None);
        assert_eq!(found(&numbering, 4, &left).as_deref(), Some("Delete"));
    }

    #[test]
    fn a_reading_cut_short_calls_nothing_gone() {
        let nodes = [node(None, "AXButton", "One"), node(None, "AXButton", "Two")];
        let mut numbering = Numbering::new(1);
        read(&mut numbering, &nodes);
        let (_, changes) = numbering.number(&listed(&nodes[..1]), true);
        assert_eq!(changes, "");
        let again = read(&mut numbering, &nodes);
        assert_eq!(
            again,
            ("1 button \"One\"\n2 button \"Two\"".into(), String::new())
        );
    }

    #[test]
    fn text_is_found_in_labels_and_values_whatever_its_case() {
        let mut nodes = vec![node(None, "AXTextArea", "Notes")];
        nodes[0].value = "All SAVED now".into();
        assert!(shows(&nodes, "saved") && shows(&nodes, "note"));
        assert!(!shows(&nodes, "lost"));
        nodes[0].on_screen = false;
        assert!(!shows(&nodes, "saved"));
    }

    #[test]
    fn only_the_part_inside_the_window_is_visible() {
        let window = (10., 10., 100., 100.);
        assert_eq!(
            visible((0., 0., 30., 500.), window),
            Some((10., 10., 20., 100.))
        );
        assert_eq!(visible((110., 10., 5., 5.), window), None);
        assert_eq!(visible((20., 20., 0., 5.), window), None);
    }
}
