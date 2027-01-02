//! The Command center's model: every open session and its state, the ordered
//! list of the ones that need the user, and the map: a box per machine with
//! its open sessions as cards, what it folds, and where each thing goes.

use crate::remote_machines::SshAddress;
use crate::tab_attention::{RowStatus, TabStatus, row_status};
use crate::tools::TodoTask;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;

/// The options that ask for the user's own words when chosen, each of a tool
/// of Gentle Shell's: `CUSTOM_ROW_LABEL` of `ask_user_question` and
/// `CUSTOM_RESPONSE_LABEL` of `ask_user_choice`.
pub const OWN_WORDS: [&str; 2] = ["Type something.", "Type your answer"];

/// The one of `options` that asks for the user's own words.
pub fn own_words(options: &[String]) -> Option<&str> {
    let mut options = options.iter().map(String::as_str);
    options.find(|option| OWN_WORDS.contains(option))
}

/// The context panel's width beside the map, in px at 100 %.
pub const PANEL_WIDTH: f32 = 400.;

/// The least width that leaves the map a box with its cards.
const MAP_MIN_WIDTH: f32 = 480.;

/// Whether the context panel fits beside the map in a screen `width` px wide
/// at 100 %; else they share one column.
pub fn panel_beside(width: f32) -> bool {
    width >= PANEL_WIDTH + MAP_MIN_WIDTH
}

/// The cards side by side in a box at most, and how many it may have before
/// the sessions that need nobody fold: as many in a narrow window.
const COLUMNS_MOST: usize = 3;
const CARDS_MOST: usize = 12;

/// The map's measures, px at 100 %. Where everything goes is known without
/// drawing it, so only what is in sight is.
///
/// A card is as wide as this at least; between two there is room for what one
/// session tells the other.
const CARD_MIN_WIDTH: f32 = 184.;
const COLUMN_GAP: f32 = 54.;
const ROW_GAP: f32 = 16.;
/// The room on the left for the line that joins the message with each box.
pub const SPINE: f32 = 27.;
/// Where the line from the message field goes down, and how far under a box's
/// top it goes in.
pub const SPINE_LINE: f32 = 8.;
pub const SPINE_IN: f32 = 22.;
const BOX_GAP: f32 = 27.;
const BOX_PAD: f32 = 12.;
/// A box's top, with its machine's name.
pub const BOX_HEAD: f32 = 44.;
const FOLD_GAP: f32 = 8.;
const FOLD_LINE: f32 = 24.;
const PILL: f32 = 28.;
const PILL_GAP: f32 = 6.;
const PILL_MIN_WIDTH: f32 = 170.;
/// A session's card: its name over its project and state, and what its tasks
/// add under them.
pub const CARD_HEAD: f32 = 52.;
pub const CARD_TASKS: f32 = 32.;
pub const CARD_SAYS: f32 = 22.;
/// What hangs from it: a card for each subagent and the line that shows the
/// rest, how far under the one before, and how far in they and the line that
/// joins them to their session are.
pub const SUBAGENT: f32 = 44.;
pub const MORE: f32 = 24.;
pub const HANG_GAP: f32 = 8.;
const HANG_IN: f32 = 26.;
const HANG_LINE: f32 = 13.;
/// How round that line turns to each one.
pub const HANG_TURN: f32 = 7.;

/// A session shows this many subagents before the rest are a count.
pub const SUBAGENTS_SHOWN: usize = 3;

/// What a session is doing, in the order a folded line counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SessionState {
    NeedsYou,
    Failed,
    Working,
    /// Its own turn is over, and it has subagents running.
    SubagentsWork,
    /// Its agent isn't up yet, and a message waits for it.
    Starting,
    /// A run finished and the user hasn't seen it.
    DoneUnseen,
    Idle,
    /// What it does isn't known: its tab wasn't opened since the app started,
    /// or its machine is out of reach.
    Unopened,
    Asleep,
}

/// A session's state: the sidebar row's ([`row_status`]), and asleep or idle
/// when that has nothing to report. One whose turn is over isn't done while
/// it has `running_subagents`, nor quiet while a `message_waits` for its agent.
pub fn session_state(
    needs_you: bool,
    running: bool,
    failed: bool,
    done_unseen: bool,
    asleep: bool,
    running_subagents: usize,
    message_waits: bool,
) -> SessionState {
    match row_status(needs_you, running, failed, done_unseen) {
        Some(RowStatus::Tab(TabStatus::NeedsYou)) => SessionState::NeedsYou,
        Some(RowStatus::Tab(TabStatus::Running)) => SessionState::Working,
        Some(RowStatus::Failed) => SessionState::Failed,
        _ if running_subagents > 0 => SessionState::SubagentsWork,
        _ if message_waits => SessionState::Starting,
        Some(RowStatus::Tab(TabStatus::DoneUnseen)) => SessionState::DoneUnseen,
        None if asleep => SessionState::Asleep,
        None => SessionState::Idle,
    }
}

/// A machine or a workspace. Two that share a name are still two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    /// What tells it from any other.
    pub id: String,
    /// What it is called ([`tell_apart`] adds to it when another one is
    /// called the same).
    pub name: String,
    /// Where it is, for when its name isn't enough: an address, or the folder
    /// it is in. Empty when there is nothing to say.
    pub at: String,
    /// A machine's system as Rust names it (`"linux"`), when known.
    pub os: Option<String>,
}

impl Site {
    /// The workspace `id`, or just a folder, called `name` and at `path`.
    pub fn folder(id: String, name: String, path: &str) -> Self {
        let path = crate::paths::normalize(path);
        let at = match path.rsplit_once('/') {
            Some(("", _)) => "/",
            Some((parent, _)) => parent,
            None => "",
        };
        Self {
            id,
            name,
            at: at.to_string(),
            os: None,
        }
    }
}

/// An open session, under the key the app knows it by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionEntry<K> {
    pub key: K,
    pub title: String,
    /// The machine it runs on; `None` is this computer.
    pub machine: Option<Site>,
    pub workspace: Site,
    pub state: SessionState,
    /// Why it failed, when it did.
    pub failure: Option<String>,
    pub running_subagents: usize,
    /// All its subagents, the running ones included.
    pub subagents: usize,
    /// When its question arrived: a later question has a higher value.
    /// `None` when unknown.
    pub asked_at: Option<u64>,
    /// Since when it waits for an answer, in Unix milliseconds, only when
    /// that is known.
    pub since: Option<u64>,
    /// What else a search finds it by, while there is one: what it asks and
    /// what its subagents are about.
    pub about: Vec<String>,
}

impl<K> SessionEntry<K> {
    /// Whether a search for `query` finds it by itself: by its name, where it
    /// is or what it is [about](Self::about).
    pub fn found_by(&self, query: &str) -> bool {
        let machine = self.machine.as_ref().map(|machine| &machine.name);
        let about = self.about.iter().chain(machine);
        let mut said = about.chain([&self.title, &self.workspace.name]);
        said.any(|said| finds(query, said))
    }
}

/// Whether `text` has what a search for `query` looks for, whatever its case
/// and accents.
pub fn finds(query: &str, text: &str) -> bool {
    plain(text).contains(&plain(query.trim()))
}

/// How many sessions there are in each state that has any. One whose
/// subagents work, works.
pub fn totals<'a, K: 'a>(
    sessions: impl IntoIterator<Item = &'a SessionEntry<K>>,
) -> BTreeMap<SessionState, usize> {
    let mut totals = BTreeMap::new();
    for session in sessions {
        let state = match session.state {
            SessionState::SubagentsWork => SessionState::Working,
            state => state,
        };
        *totals.entry(state).or_default() += 1;
    }
    totals
}

/// How long something waited at `now`, both in Unix milliseconds: a count
/// and the text of its unit. None under a minute.
pub fn waited(now: u64, since: u64) -> Option<(u64, &'static str)> {
    let minutes = now.saturating_sub(since) / 60_000;
    match minutes {
        0 => None,
        1..60 => Some((minutes, "command_center.waited.minutes")),
        60..1440 => Some((minutes / 60, "command_center.waited.hours")),
        _ => Some((minutes / 1440, "command_center.waited.days")),
    }
}

/// Adds to the name of every machine that shares it with another, and of
/// every workspace that shares it with another of its machine, the end of
/// where it is that no other has: `api (client-a)`, `box (me@studio)`.
/// `here` are the workspaces of this computer, also the ones with no session.
pub fn tell_apart<K>(sessions: &mut [SessionEntry<K>], here: &mut [Site]) {
    let machines = sessions.iter_mut().filter_map(|s| s.machine.as_mut());
    tell_sites_apart(machines.collect());
    let mut workspaces: BTreeMap<Option<String>, Vec<&mut Site>> = BTreeMap::new();
    workspaces.insert(None, here.iter_mut().collect());
    for session in sessions {
        let machine = session.machine.as_ref().map(|machine| machine.id.clone());
        let of_machine = workspaces.entry(machine).or_default();
        of_machine.push(&mut session.workspace);
    }
    workspaces.into_values().for_each(tell_sites_apart);
}

/// The same for `sites` alone.
pub fn tell_sites_apart(sites: Vec<&mut Site>) {
    // Where each one called the same is, by its id.
    let mut called: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    for site in &sites {
        let alike = called.entry(site.name.clone()).or_default();
        alike.insert(site.id.clone(), site.at.clone());
    }
    for site in sites {
        let alike = &called[&site.name];
        if alike.len() > 1 && !site.at.is_empty() {
            let others = alike.iter().filter(|(id, _)| **id != site.id);
            let others: Vec<&str> = others.map(|(_, at)| at.as_str()).collect();
            site.name = format!("{} ({})", site.name, own_end(&site.at, &others));
        }
    }
}

/// The shortest end of `at`, by its parts, that none of the `others` has;
/// all of it when there is none.
fn own_end<'a>(at: &'a str, others: &[&str]) -> &'a str {
    let ends = |at: &'a str| at.rmatch_indices('/').map(move |(ix, _)| &at[ix + 1..]);
    ends(at)
        .find(|end| {
            let has = |other: &&str| {
                let rest = other.strip_suffix(end);
                rest.is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            };
            !end.is_empty() && !others.iter().any(has)
        })
        .unwrap_or(at)
}

/// The sessions that need the user, in the order to answer them.
#[derive(Clone, Debug)]
pub struct ForYou<K> {
    waiting: Vec<Waiting<K>>,
    /// The questions put off, in the order they were. One that arrived at a
    /// known time stays while its session is away, for it may come back.
    put_off: Vec<Waiting<K>>,
}

#[derive(Clone, Debug, PartialEq)]
struct Waiting<K> {
    key: K,
    asked_at: Option<u64>,
}

impl<K> Default for ForYou<K> {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            put_off: Vec::new(),
        }
    }
}

impl<K: Clone + PartialEq> ForYou<K> {
    /// Follows the open sessions: oldest question first, then the ones with
    /// an unknown arrival in the order given, then the ones put off. A new
    /// question takes a session out of the put off ones.
    pub fn update(&mut self, sessions: &[SessionEntry<K>]) {
        let asking = sessions
            .iter()
            .filter(|session| session.state == SessionState::NeedsYou);
        let mut waiting: Vec<_> = asking
            .map(|session| Waiting {
                key: session.key.clone(),
                asked_at: session.asked_at,
            })
            .collect();
        self.put_off
            .retain(|old| match waiting.iter().find(|new| new.key == old.key) {
                Some(new) => new == old,
                None => old.asked_at.is_some(),
            });
        waiting.sort_by_key(|new| {
            let later = self.put_off.iter().position(|old| old == new);
            (later, new.asked_at.is_none(), new.asked_at)
        });
        self.waiting = waiting;
    }

    /// Moves a session to the end until it asks something new.
    pub fn later(&mut self, key: &K) {
        if let Some(place) = self.place(key) {
            let waiting = self.waiting.remove(place);
            self.put_off.retain(|old| old.key != *key);
            self.put_off.push(waiting.clone());
            self.waiting.push(waiting);
        }
    }

    /// Undoes [`Self::later`]: `key` has again its place among the
    /// `sessions`.
    pub fn undo_later(&mut self, key: &K, sessions: &[SessionEntry<K>]) {
        self.put_off.retain(|old| old.key != *key);
        self.update(sessions);
    }

    /// The session `from` goes by `to` now.
    pub fn rekey(&mut self, from: &K, to: &K) {
        for waiting in self.waiting.iter_mut().chain(&mut self.put_off) {
            if waiting.key == *from {
                waiting.key = to.clone();
            }
        }
    }

    /// The session `key` exists no more: nothing is put off of it.
    pub fn forget(&mut self, key: &K) {
        self.put_off.retain(|waiting| waiting.key != *key);
    }

    /// The sessions put off, also while they are away.
    pub fn put_off(&self) -> impl Iterator<Item = &K> {
        self.put_off.iter().map(|waiting| &waiting.key)
    }

    /// The sessions in order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.waiting.iter().map(|waiting| &waiting.key)
    }

    /// A session's number, from 1; `None` when it doesn't need the user.
    pub fn number(&self, key: &K) -> Option<usize> {
        self.place(key).map(|place| place + 1)
    }

    /// The session to open after answering `key`: the one behind it, or the
    /// first one from the end of the list or when `key` already left it.
    pub fn next_after(&self, key: &K) -> Option<&K> {
        self.after(key).next()
    }

    /// The other sessions from the one behind `key` on, round to the ones
    /// ahead of it.
    pub fn after<'a, 'k>(&'a self, key: &'k K) -> impl Iterator<Item = &'a K> + use<'a, 'k, K> {
        let place = self.number(key).unwrap_or(0);
        let ahead = self.keys().take(place);
        let others = self.keys().skip(place).chain(ahead);
        others.filter(move |&other| other != key)
    }

    fn place(&self, key: &K) -> Option<usize> {
        self.waiting.iter().position(|waiting| waiting.key == *key)
    }
}

/// A machine and its sessions, as the map shows them.
#[derive(Debug, PartialEq, Eq)]
pub struct MachineBox<'a, K> {
    /// The machine; `None` is this computer.
    pub site: Option<&'a Site>,
    /// How many sessions it has, or how many of them a search finds.
    pub sessions: usize,
    /// The cards, row after row. A blank keeps the others in their place.
    pub cards: Vec<Option<&'a SessionEntry<K>>>,
    /// How many sessions its line folds in each state, and whether they show
    /// under it now, as `pills`.
    pub folded: BTreeMap<SessionState, usize>,
    pub expanded: bool,
    pub pills: Vec<Option<&'a SessionEntry<K>>>,
}

/// `text` as a search compares it: in lower case and with no accents, whether
/// they are part of a letter or a mark after it. Covers the Latin, Greek and
/// Cyrillic letters.
pub(crate) fn plain(text: &str) -> String {
    const LETTERS: &[(char, &str)] = &[
        ('a', "àáâãäåāăąǎạảấầẩẫậắằẳẵặ"),
        ('c', "çćĉċč"),
        ('d', "ď"),
        ('e', "èéêëēĕėęěẹẻẽếềểễệ"),
        ('g', "ĝğġģǧ"),
        ('h', "ĥ"),
        ('i', "ìíîïĩīĭįǐỉị"),
        ('j', "ĵ"),
        ('k', "ķ"),
        ('l', "ĺļľ"),
        ('n', "ñńņň"),
        ('o', "òóôõöōŏőơǒọỏốồổỗộớờởỡợ"),
        ('r', "ŕŗř"),
        ('s', "śŝşšș"),
        ('t', "ţťț"),
        ('u', "ùúûüũūŭůűųưǔụủứừửữự"),
        ('w', "ŵ"),
        ('y', "ýÿŷỳỵỷỹ"),
        ('z', "źżž"),
        ('α', "ά"),
        ('ε', "έ"),
        ('η', "ή"),
        ('ι', "ίϊΐ"),
        ('ο', "ό"),
        ('υ', "ύϋΰ"),
        ('ω', "ώ"),
        ('г', "ѓ"),
        ('е', "ёѐ"),
        ('и', "йѝ"),
        ('і', "ї"),
        ('к', "ќ"),
        ('у', "ў"),
    ];
    let marks = '\u{300}'..='\u{36f}';
    text.to_lowercase()
        .chars()
        .filter(|letter| !marks.contains(letter))
        .map(|letter| {
            let mut letters = LETTERS.iter().filter(|_| !letter.is_ascii());
            let found = letters.find(|(_, accented)| accented.contains(letter));
            found.map_or(letter, |(plain, _)| *plain)
        })
        .collect()
}

/// `text` in one line of at most `most` letters: what is over them is neither
/// drawn nor read out.
pub fn one_line(text: &str, most: usize) -> String {
    let words = text.split_whitespace().enumerate();
    let mut letters = words.flat_map(|(ix, word)| {
        let space = (ix > 0).then_some(' ');
        space.into_iter().chain(word.chars())
    });
    let mut line: String = letters.by_ref().take(most).collect();
    if letters.next().is_some() {
        line.push('…');
    }
    line
}

/// Which sessions with nothing going on take the room for cards first; `None`
/// for the ones that always have one, and the ones that never do.
fn turn(state: SessionState) -> Option<u8> {
    match state {
        SessionState::DoneUnseen => Some(0),
        SessionState::Idle => Some(1),
        SessionState::Unopened => Some(2),
        _ => None,
    }
}

/// `text` without its Markdown marks, to read it in a line. An underscore
/// inside a word is part of it.
pub fn without_marks(text: &str) -> String {
    use regex::Regex;
    use std::sync::LazyLock;
    static MARKS: LazyLock<[(Regex, &str); 6]> = LazyLock::new(|| {
        let new = |pattern| Regex::new(pattern).expect("a valid pattern");
        [
            // What begins a line, and the bars of a table.
            (new(r"(?m)^[ \t]*(?:(?:>|#{1,6}|[-*+])[ \t]+)+"), ""),
            (new(r"(?m)^[ \t]*\||\|[ \t]*$"), ""),
            (new(r"!?\[([^\]]*)\]\([^)]*\)"), "$1"),
            (new(r"\*\*|~~|`"), ""),
            (new(r"\*(\S(?:[^*\n]*\S)?)\*"), "$1"),
            (new(r"(^|[\s(])_(\S[^_\n]*)_($|[\s).,;:!?])"), "$1$2$3"),
        ]
    });
    // Fences, rules and the line under a table's head.
    static BARE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^[ \t]*(?:```.*|~~~.*|[-*_|: \t]{3,})$").expect("a valid pattern")
    });
    let mut plain = BARE.replace_all(text, "").into_owned();
    for (mark, with) in MARKS.iter() {
        plain = mark.replace_all(&plain, *with).into_owned();
    }
    plain
}

/// Something of the map, to find it again once something changed. A machine
/// goes by its id; `None` is this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Spot<K> {
    Machine(Option<String>),
    Session(K),
    /// The line of what a machine folds.
    Folded(Option<String>),
}

/// How much of a session's subagents shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subagents {
    /// Not even how many: the minimal view.
    Gone,
    /// Only how many they are.
    Hidden,
    /// A few, and a count of the rest.
    Few,
    All,
}

/// What the user unfolded in the map, and where it last showed each session.
#[derive(Debug)]
pub struct Folds<K> {
    expanded: HashSet<Option<String>>,
    every_subagent: HashSet<K>,
    /// The sessions whose subagents the user folded away.
    no_subagents: HashSet<K>,
    slots: HashMap<Option<String>, Slots<K>>,
    /// The sessions that wrote to each other.
    tied: HashSet<K>,
}

/// The sessions of a machine in the order they show.
#[derive(Debug)]
struct Slots<K> {
    cards: Vec<Option<K>>,
    pills: Vec<Option<K>>,
    /// The cards past [`CARDS_MOST`], wherever they show.
    past: Vec<K>,
}

impl<K> Default for Slots<K> {
    fn default() -> Self {
        Self {
            cards: Vec::new(),
            pills: Vec::new(),
            past: Vec::new(),
        }
    }
}

impl<K> Default for Folds<K> {
    fn default() -> Self {
        Self {
            expanded: HashSet::new(),
            every_subagent: HashSet::new(),
            no_subagents: HashSet::new(),
            slots: HashMap::new(),
            tied: HashSet::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Folds<K> {
    /// Unfold or fold what `machine` folds.
    pub fn toggle(&mut self, machine: &Option<String>) {
        if !self.expanded.remove(machine) {
            self.expanded.insert(machine.clone());
        }
    }

    /// What the line under the subagents of `key` does: show them when they are
    /// hidden, else every one, or a count of the ones over a few.
    pub fn toggle_subagents(&mut self, key: &K) {
        if !self.no_subagents.remove(key) && !self.every_subagent.remove(key) {
            self.every_subagent.insert(key.clone());
        }
    }

    /// Hide the subagents of `key`, or show them as they were.
    pub fn hide_subagents(&mut self, key: &K) {
        if !self.no_subagents.remove(key) {
            self.no_subagents.insert(key.clone());
        }
    }

    /// The sessions that wrote to each other, which always have a card.
    pub fn tie(&mut self, tied: impl IntoIterator<Item = K>) {
        self.tied = tied.into_iter().collect();
    }

    /// Whether the user unfolded what `machine` folds.
    pub fn expanded(&self, machine: &Option<String>) -> bool {
        self.expanded.contains(machine)
    }

    pub fn subagents(&self, key: &K) -> Subagents {
        if self.no_subagents.contains(key) {
            Subagents::Hidden
        } else if self.every_subagent.contains(key) {
            Subagents::All
        } else {
            Subagents::Few
        }
    }

    /// The boxes of the map: this computer first, then the machines by name.
    /// The sessions that need the user, failed, are at work, wrote to each
    /// other or are `chosen` have a card. The ones finished unseen, the idle
    /// ones and the ones not opened yet too, in that order, up to
    /// [`CARDS_MOST`] in all, the ones there already first. Being chosen takes
    /// no other's card; loading may take one not opened yet's. The ones asleep
    /// fold. A `held` one stays where it is, card or pill, whatever it does,
    /// and so do the others of its box: the place one leaves goes to the next
    /// one that comes, or closes once none is held.
    ///
    /// A `query` shows the sessions it finds as cards, and nothing else; it
    /// leaves the map as it was. A blank one is none.
    pub fn boxes<'a>(
        &mut self,
        sessions: &'a [SessionEntry<K>],
        query: &str,
        chosen: Option<&K>,
        held: &[K],
    ) -> Vec<MachineBox<'a, K>> {
        let query = query.trim();
        let mut machines: Vec<(Option<&Site>, Vec<&SessionEntry<K>>)> = Vec::new();
        for session in sessions {
            if !query.is_empty() && !session.found_by(query) {
                continue;
            }
            let site = session.machine.as_ref();
            let id = site.map(|site| &site.id);
            match machines
                .iter_mut()
                .find(|(other, _)| other.map(|site| &site.id) == id)
            {
                Some((_, sessions)) => sessions.push(session),
                None => machines.push((site, vec![session])),
            }
        }
        // By name as people read it; the id keeps apart two machines that
        // have the same one.
        machines
            .sort_by_cached_key(|(site, _)| site.map(|site| (site.name.to_lowercase(), &site.id)));
        let boxes = machines.into_iter().map(|(site, sessions)| {
            if query.is_empty() {
                return self.machine_box(site, sessions, chosen, held);
            }
            MachineBox {
                site,
                sessions: sessions.len(),
                cards: sessions.into_iter().map(Some).collect(),
                folded: BTreeMap::new(),
                expanded: false,
                pills: Vec::new(),
            }
        });
        boxes.collect()
    }

    fn machine_box<'a>(
        &mut self,
        site: Option<&'a Site>,
        sessions: Vec<&'a SessionEntry<K>>,
        chosen: Option<&K>,
        held: &[K],
    ) -> MachineBox<'a, K> {
        let id = site.map(|site| site.id.clone());
        let expanded = self.expanded.contains(&id);
        let slots = self.slots.entry(id).or_default();
        let count = sessions.len();
        let slot = |slots: &[Option<K>], key: &K| {
            let mut slots = slots.iter();
            slots.position(|slot| slot.as_ref() == Some(key))
        };
        // Past the most cards there may be, these have one more.
        let stays = |cards: &[Option<K>], key: &K| {
            chosen == Some(key) || held.contains(key) && slot(cards, key).is_some()
        };
        let (mut cards, mut alone, mut folded) = (Vec::new(), Vec::new(), Vec::new());
        for (ix, session) in sessions.into_iter().enumerate() {
            let key = &session.key;
            let asleep = session.state == SessionState::Asleep;
            if held.contains(key) && slot(&slots.pills, key).is_some() {
                folded.push(session);
            } else if self.tied.contains(key) || !(asleep || turn(session.state).is_some()) {
                cards.push((ix, session));
            } else if asleep && !stays(&slots.cards, key) {
                folded.push(session);
            } else {
                alone.push((ix, session));
            }
        }
        alone.sort_by_cached_key(|(_, session)| {
            // One past the most may be in the place another left.
            let place =
                slot(&slots.cards, &session.key).filter(|_| !slots.past.contains(&session.key));
            let turn = turn(session.state).unwrap_or(u8::MAX);
            (turn, place.unwrap_or(usize::MAX))
        });
        let room = CARDS_MOST.saturating_sub(cards.len());
        let past = alone.split_off(room.min(alone.len()));
        cards.extend(alone);
        slots.past.clear();
        for (ix, session) in past {
            if stays(&slots.cards, &session.key) {
                slots.past.push(session.key.clone());
                cards.push((ix, session));
            } else {
                folded.push(session);
            }
        }
        folded.sort_by_key(|session| session.state);
        // The new ones come in the order the app has them.
        cards.sort_by_key(|(ix, _)| *ix);
        let cards = cards.into_iter().map(|(_, session)| session).collect();
        let counts = totals(folded.iter().copied());
        // Folded, they lose their places.
        if !expanded {
            folded.clear();
        }
        MachineBox {
            site,
            sessions: count,
            cards: settle(&mut slots.cards, cards, held),
            folded: counts,
            expanded,
            pills: settle(&mut slots.pills, folded, held),
        }
    }
}

/// Gives each of `sessions` its place: the one it had in `slots`; else the
/// first one free, or the end. A place nobody takes closes, unless one of
/// them is `held`.
fn settle<'a, K: Clone + Eq + Hash>(
    slots: &mut Vec<Option<K>>,
    sessions: Vec<&'a SessionEntry<K>>,
    held: &[K],
) -> Vec<Option<&'a SessionEntry<K>>> {
    let mut places: HashMap<&K, usize> = HashMap::new();
    for (place, key) in slots.iter().enumerate() {
        places.extend(key.as_ref().map(|key| (key, place)));
    }
    let mut settled = vec![None; slots.len()];
    let mut new = Vec::new();
    for session in sessions {
        match places.get(&session.key) {
            Some(place) => settled[*place] = Some(session),
            None => new.push(session),
        }
    }
    let mut new = new.into_iter();
    for free in settled.iter_mut().filter(|slot| slot.is_none()) {
        *free = new.next();
    }
    settled.extend(new.map(Some));
    let is_held = |slot: &Option<&SessionEntry<K>>| slot.is_some_and(|s| held.contains(&s.key));
    if settled.iter().any(is_held) {
        let last = settled.iter().rposition(Option::is_some);
        settled.truncate(last.map_or(0, |last| last + 1));
    } else {
        settled.retain(Option::is_some);
    }
    let keys = settled.iter();
    *slots = keys
        .map(|slot| slot.map(|session| session.key.clone()))
        .collect();
    settled
}

/// Where something goes, px at 100 %.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

/// Something the map shows, and where.
#[derive(Debug, PartialEq)]
pub struct Item<'a, K> {
    pub spot: Spot<K>,
    pub holds: Holds<'a, K>,
    pub place: Place,
    /// How far under `place` what hangs from it goes.
    pub hangs: f32,
}

/// What a session's card has besides its name and its state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Carries {
    /// It has a list of tasks.
    pub tasks: bool,
    /// It says in words who it wrote to, or who wrote to it.
    pub says: bool,
    /// It says what came of its last notice.
    pub notice: bool,
    /// The [`subagent_lines`] that hang from it, and whether the last one
    /// [`subagents_fold`].
    pub lines: usize,
    pub folds: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Holds<'a, K> {
    /// A box's head: its machine (`None` is this computer) and how many
    /// sessions there are in it.
    Machine {
        site: Option<&'a Site>,
        sessions: usize,
    },
    Card(&'a SessionEntry<K>),
    Folded {
        counts: BTreeMap<SessionState, usize>,
        expanded: bool,
    },
    Pill(&'a SessionEntry<K>),
}

/// The map as laid out: what it shows, from top to bottom and from left to
/// right, the boxes behind it and how tall it all is.
#[derive(Debug, PartialEq)]
pub struct Layout<'a, K> {
    pub items: Vec<Item<'a, K>>,
    pub boxes: Vec<Place>,
    pub height: f32,
}

/// How many cards go side by side in a map this wide.
pub fn columns(width: f32) -> usize {
    let room = width - SPINE - 2. * BOX_PAD;
    across(room, CARD_MIN_WIDTH, COLUMN_GAP).min(COLUMNS_MOST)
}

/// How many things at least `least` wide go side by side, `gap` apart.
fn across(room: f32, least: f32, gap: f32) -> usize {
    (((room + gap) / (least + gap)) as usize).max(1)
}

/// Puts the `boxes` in a map `width` wide, one under the other. The cards of
/// a row are as tall as the tallest one, so what hangs from them, by what each
/// one `carries`, starts at the same height.
pub fn lay_out<'a, K: Clone>(
    boxes: &[MachineBox<'a, K>],
    width: f32,
    carries: impl Fn(&SessionEntry<K>) -> Carries,
) -> Layout<'a, K> {
    let columns = columns(width);
    let left = if columns > 1 { SPINE } else { 0. };
    let (inside, room) = (left + BOX_PAD, width - left - 2. * BOX_PAD);
    // The `ix`th of `count` things side by side.
    let cell = |ix: usize, count: usize, gap: f32, top: f32, height: f32| {
        let width = (room - (count - 1) as f32 * gap) / count as f32;
        Place {
            left: inside + ix as f32 * (width + gap),
            top,
            width,
            height,
        }
    };
    let mut map = Layout {
        items: Vec::new(),
        boxes: Vec::new(),
        height: 0.,
    };
    let mut top = 0.;
    for machine in boxes {
        let id = machine.site.map(|site| site.id.clone());
        let from = top;
        map.items.push(Item {
            spot: Spot::Machine(id.clone()),
            holds: Holds::Machine {
                site: machine.site,
                sessions: machine.sessions,
            },
            place: cell(0, 1, 0., top, BOX_HEAD),
            hangs: 0.,
        });
        top += BOX_HEAD;
        for (row, cards) in machine.cards.chunks(columns).enumerate() {
            if row > 0 {
                top += ROW_GAP;
            }
            let sessions = cards.iter().enumerate();
            let sessions =
                sessions.filter_map(|(ix, card)| Some((ix, (*card)?, carries((*card)?))));
            let sessions: Vec<_> = sessions.collect();
            let tasks = sessions.iter().any(|(.., carries)| carries.tasks);
            let says = sessions.iter().any(|(.., carries)| carries.says);
            let notice = sessions.iter().any(|(.., carries)| carries.notice);
            let room = |has: bool, room: f32| if has { room } else { 0. };
            let height = CARD_HEAD + room(tasks, CARD_TASKS);
            let height = height + room(says, CARD_SAYS) + room(notice, CARD_SAYS);
            let mut under: f32 = 0.;
            for (ix, session, carries) in sessions {
                let hangs = hanging(carries);
                under = under.max(hangs);
                map.items.push(Item {
                    spot: Spot::Session(session.key.clone()),
                    holds: Holds::Card(session),
                    place: cell(ix, columns, COLUMN_GAP, top, height),
                    hangs,
                });
            }
            top += height + under;
        }
        if !machine.folded.is_empty() {
            if !machine.cards.is_empty() {
                top += FOLD_GAP;
            }
            map.items.push(Item {
                spot: Spot::Folded(id),
                holds: Holds::Folded {
                    counts: machine.folded.clone(),
                    expanded: machine.expanded,
                },
                place: cell(0, 1, 0., top, FOLD_LINE),
                hangs: 0.,
            });
            top += FOLD_LINE;
        }
        let pills_across = across(room, PILL_MIN_WIDTH, PILL_GAP);
        for pills in machine.pills.chunks(pills_across) {
            top += PILL_GAP;
            for (ix, pill) in pills.iter().enumerate() {
                map.items.extend(pill.map(|session| Item {
                    spot: Spot::Session(session.key.clone()),
                    holds: Holds::Pill(session),
                    place: cell(ix, pills_across, PILL_GAP, top, PILL),
                    hangs: 0.,
                }));
            }
            top += PILL;
        }
        top += BOX_PAD;
        map.boxes.push(Place {
            left,
            top: from,
            width: width - left,
            height: top - from,
        });
        map.height = top;
        top += BOX_GAP;
    }
    map
}

/// Where the map had everything when something of it changed, or the user
/// folded or unfolded it: it goes from there to where it goes now.
#[derive(Debug)]
pub struct Before<K> {
    /// Each thing, its place and how far under it what hangs from it went.
    pub items: Vec<(Spot<K>, Place, f32)>,
    pub boxes: Vec<Place>,
    pub height: f32,
    /// What was pressed, if anything: what wasn't there comes out of it.
    pub pressed: Option<Spot<K>>,
}

impl<K: PartialEq> Before<K> {
    /// Whether `spot` was on the map.
    pub fn had(&self, spot: &Spot<K>) -> bool {
        self.items.iter().any(|(was, ..)| was == spot)
    }

    /// Puts `map` at that part (0 to 1) of the way to where it goes.
    pub fn on_the_way(&self, map: &mut Layout<K>, part: f32) {
        let go = |to: &mut f32, from: f32| *to = from + (*to - from) * part;
        let at = |spot: &Spot<K>| self.items.iter().find(|(was, ..)| was == spot);
        let out_of = self.pressed.as_ref().and_then(at);
        let out_of = out_of.map(|(_, place, _)| place.top);
        for item in &mut map.items {
            if let Some((_, place, hangs)) = at(&item.spot) {
                go(&mut item.place.left, place.left);
                go(&mut item.place.top, place.top);
                go(&mut item.place.width, place.width);
                go(&mut item.place.height, place.height);
                go(&mut item.hangs, *hangs);
            } else if let Some(top) = out_of {
                go(&mut item.place.top, top);
            }
        }
        for (machine, was) in map.boxes.iter_mut().zip(&self.boxes) {
            go(&mut machine.top, was.top);
            go(&mut machine.height, was.height);
        }
        go(&mut map.height, self.height);
    }
}

/// Of `places`, in reading order, the one under `from` or over it: the
/// nearest one of the next row that way.
pub fn next_row(places: &[Place], from: usize, down: bool) -> Option<usize> {
    let at = places[from];
    let rows = places.iter().enumerate();
    let rows = rows.filter(|(_, place)| match down {
        true => place.top > at.top,
        false => place.top < at.top,
    });
    let tops = rows.clone().map(|(_, place)| place.top);
    let row = tops.reduce(if down { f32::min } else { f32::max })?;
    let far = |place: &Place| (place.left - at.left).abs();
    rows.filter(|(_, place)| place.top == row)
        .min_by(|(_, one), (_, other)| far(one).total_cmp(&far(other)))
        .map(|(ix, _)| ix)
}

/// Which of a session's subagents show, launched as they come, the last one
/// first. When only a few do, the ones that `matter` stay before the others.
pub fn subagents_shown(matter: &[bool], showing: Subagents) -> Vec<usize> {
    let mut shown: Vec<usize> = (0..matter.len()).rev().collect();
    match showing {
        Subagents::Gone | Subagents::Hidden => shown.clear(),
        Subagents::Few => {
            shown.sort_by_key(|&ix| !matter[ix]);
            shown.truncate(SUBAGENTS_SHOWN);
            shown.sort_unstable_by(|one, other| other.cmp(one));
        }
        Subagents::All => {}
    }
    shown
}

/// The order a list tells a session's subagents in, launched as they come:
/// the ones at work or waiting (`active`), and then the last launched.
pub fn subagents_listed(active: &[bool]) -> Vec<usize> {
    let mut listed: Vec<usize> = (0..active.len()).rev().collect();
    listed.sort_by_key(|&ix| !active[ix]);
    listed
}

/// How many lines `count` subagents take, the one that shows the rest or
/// hides them again included.
pub fn subagent_lines(count: usize, showing: Subagents) -> usize {
    match showing {
        Subagents::Gone => 0,
        Subagents::Hidden => count.min(1),
        _ if count <= SUBAGENTS_SHOWN => count,
        Subagents::All => count + 1,
        Subagents::Few => SUBAGENTS_SHOWN + 1,
    }
}

/// Whether the last of those lines shows the rest or hides them again.
pub fn subagents_fold(count: usize, showing: Subagents) -> bool {
    match showing {
        Subagents::Gone => false,
        Subagents::Hidden => count > 0,
        _ => count > SUBAGENTS_SHOWN,
    }
}

/// What a session's subagents are called: the agent they run, and a number
/// that tells apart the ones that run the same, in the order they were
/// launched. It never changes and is never used again, whichever of them go.
#[derive(Debug, Default)]
pub struct AgentNumbers {
    /// The ones heard of, by id: their place among all, and their number.
    launched: HashMap<String, (usize, usize)>,
    /// How many ran each agent.
    agents: HashMap<String, usize>,
}

/// What Gentle Shell's own agents have before their job.
const OWN_AGENT: &str = "gentle-ai-";

/// What people call an `agent`: `Worker` for `gentle-ai-worker`.
fn agent_name(agent: &str) -> String {
    let job = agent.strip_prefix(OWN_AGENT);
    let name = job.filter(|job| !job.is_empty()).unwrap_or(agent);
    let mut letters = name.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

/// An `agent` where its session's agents are shown: one of Gentle Shell's own
/// by its job (`Verify` for `gentle-ai-verify`), any other as it is called.
pub fn shown_agent(agent: &str) -> String {
    if agent.starts_with(OWN_AGENT) {
        agent_name(agent)
    } else {
        agent.to_string()
    }
}

impl AgentNumbers {
    /// The subagents listed now: id, agent, and when each was launched, if
    /// that is known.
    pub fn see<'a>(&mut self, listed: impl IntoIterator<Item = (&'a str, &'a str, Option<u64>)>) {
        let mut listed: Vec<_> = listed.into_iter().collect();
        listed.sort_by_key(|(.., launched)| launched.unwrap_or(u64::MAX));
        for (id, agent, _) in listed {
            let place = self.launched.len();
            if !self.launched.contains_key(id) {
                let count = self.agents.entry(agent.to_string()).or_default();
                *count += 1;
                self.launched.insert(id.to_string(), (place, *count));
            }
        }
    }

    /// The place of the subagent `id` among all of them, as launched.
    pub fn place(&self, id: &str) -> usize {
        self.launched
            .get(id)
            .map_or(usize::MAX, |(place, _)| *place)
    }

    /// What people read of the subagent `id`, which runs `agent`: `Worker 2`.
    /// An agent of the user's that would read as another one says which it is:
    /// `Worker 2 (worker)`.
    pub fn name(&self, id: &str, agent: &str) -> String {
        let name = agent_name(agent);
        let mut others = self.agents.keys().filter(|other| *other != agent);
        let alike = !agent.starts_with(OWN_AGENT) && others.any(|other| agent_name(other) == name);
        let name = self.numbered(id, agent, name);
        if alike {
            format!("{name} ({agent})")
        } else {
            name
        }
    }

    /// The `agent` as its session knows it: `gentle-ai-worker 2`.
    pub fn real_name(&self, id: &str, agent: &str) -> String {
        self.numbered(id, agent, agent.to_string())
    }

    /// `name` with the number of `id`, once more than one ran `agent`.
    fn numbered(&self, id: &str, agent: &str, name: String) -> String {
        match self.launched.get(id) {
            Some((_, number)) if self.agents.get(agent).is_some_and(|count| *count > 1) => {
                format!("{name} {number}")
            }
            _ => name,
        }
    }
}

/// The room what hangs from a card takes under it.
fn hanging(carries: Carries) -> f32 {
    let last = carries.lines.checked_sub(1);
    last.map_or(0., |last| {
        let last = subagent_place(Place::default(), last, carries.folds);
        last.top + last.height
    })
}

/// Where a line of its subagents goes under the card at `card`: a card of its
/// own, or the line that `folds` them.
pub fn subagent_place(card: Place, line: usize, folds: bool) -> Place {
    Place {
        left: card.left + HANG_IN,
        top: card.top + card.height + HANG_GAP + line as f32 * (SUBAGENT + HANG_GAP),
        width: card.width - HANG_IN,
        height: if folds { MORE } else { SUBAGENT },
    }
}

/// The way from the card at `card` to that line of its subagents: down the
/// left and then right to its middle, turning by [`HANG_TURN`]. It starts
/// where the one before turned, so all of them are one line with branches.
pub fn subagent_line(card: Place, line: usize, folds: bool) -> Place {
    let middle = |line, folds| {
        let place = subagent_place(card, line, folds);
        place.top + place.height / 2.
    };
    let before = line.checked_sub(1);
    let top = before.map_or(card.top + card.height, |line| {
        middle(line, false) - HANG_TURN
    });
    Place {
        left: card.left + HANG_LINE,
        top,
        width: HANG_IN - HANG_LINE,
        height: middle(line, folds) - top,
    }
}

/// A session's to-do, as its card and its panel tell it. The dropped tasks
/// aren't part of it.
#[derive(Debug, PartialEq, Eq)]
pub struct ToDo<'a> {
    pub tasks: Vec<&'a TodoTask>,
    pub done: usize,
    /// The one under way.
    pub now: Option<usize>,
}

impl<'a> ToDo<'a> {
    /// None when there is nothing to tell.
    pub fn of(tasks: &'a [TodoTask]) -> Option<Self> {
        let tasks: Vec<_> = tasks
            .iter()
            .filter(|task| task.status != "dropped")
            .collect();
        (!tasks.is_empty()).then(|| Self {
            done: tasks.iter().filter(|task| task.status == "done").count(),
            now: tasks.iter().position(|task| task.status == "in_progress"),
            tasks,
        })
    }

    /// The ones a list of `most` shows: around the one under way, else the
    /// first one left to do.
    pub fn around(&self, most: usize) -> Range<usize> {
        let count = self.tasks.len();
        let left = || self.tasks.iter().position(|task| task.status != "done");
        let present = self.now.or_else(left).unwrap_or(count);
        // With the two before it.
        let from = present.saturating_sub(2).min(count.saturating_sub(most));
        from..count.min(from + most)
    }
}

/// What a message is, for its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// What a subagent is launched for.
    Task,
    Message,
    /// To what a subagent asked.
    Reply,
    Question,
    Result,
    Failure,
}

/// Who writes or gets a message, seen from the session whose events tell it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// That session.
    Itself,
    /// Its subagent, by its id.
    Subagent(String),
    /// Another session, by its Pi id, and what it is called when it says so.
    Other { id: String, name: Option<String> },
    /// A session of a linked machine, by what each is called there; the
    /// machine as the intercom names it ([`crate::intercom::plain_machine`]
    /// is what people read). Which session it is, only its `activation` says,
    /// what its machine calls it while it runs, or the message's id, once that
    /// end tells it too.
    Linked {
        machine: String,
        session: Option<String>,
        activation: Option<String>,
    },
}

/// A message that really went from one to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Letter {
    /// What both ends know it by, when they do.
    pub id: Option<String>,
    pub from: End,
    pub to: End,
    pub said: Said,
    pub text: String,
}

/// The most letters of a message that a light, an arrow and the last line
/// have.
pub const LETTER_MOST: usize = 160;

/// The kind of what Gentle Shell puts in a session's conversation when
/// another one writes to it.
pub(crate) const ORCHESTRATOR_MESSAGE: &str = "gentle-agents.orchestrator-message";

/// The tool that Claude's own sessions write to each other with, and to their
/// subagents: only the details of the first say who got it.
pub(crate) const CLAUDE_SENDS: &str = "SendMessage";

impl Letter {
    fn new(from: End, to: End, said: Said, text: &str) -> Self {
        Self {
            id: None,
            from,
            to,
            said,
            text: one_line(&without_marks(text), LETTER_MOST),
        }
    }

    fn known(self, id: Option<&str>) -> Self {
        let id = id.map(str::to_owned);
        Self { id, ..self }
    }

    /// What a message Gentle Shell put in a session's conversation tells: a
    /// subagent asked or told it something, or ended, or another session
    /// wrote to it. None for any other.
    pub fn received(kind: &str, details: &Value, text: &str) -> Option<Self> {
        let about = &details["gentleAgents"];
        let part = |key: &str| about[key].as_str();
        match kind {
            "gentle-agents.result" => ending(about, text),
            "gentle-agents.message" => {
                let from = End::Subagent(part("taskId")?.into());
                if part("kind") == Some("query") {
                    let asked = text
                        .split_once("\nQuestion: ")
                        .map_or(text, |(_, asked)| asked);
                    let letter = Self::new(from, End::Itself, Said::Question, asked);
                    return Some(letter.known(part("requestId")));
                }
                Some(Self::new(from, End::Itself, Said::Message, text))
            }
            ORCHESTRATOR_MESSAGE => {
                let said = part("message")?;
                let (from, id) = match linked(about, answered_to(&about["remote"])) {
                    Some(from) => (from, about["remote"]["messageId"].as_str()),
                    None => (other(about, "sender")?, part("correlationId")),
                };
                let letter = Self::new(from, End::Itself, Said::Message, said);
                Some(letter.known(id))
            }
            _ => None,
        }
    }
}

/// The session at that `side` of a message between two.
pub(crate) fn other(about: &Value, side: &str) -> Option<End> {
    let part = |key: &str| about[format!("{side}{key}")].as_str();
    let name = part("Label").map(str::trim);
    Some(End::Other {
        id: part("SessionId")?.to_owned(),
        name: name.filter(|name| !name.is_empty()).map(str::to_owned),
    })
}

/// The session of another machine that a message `about` goes to, by the
/// `activationId` it names, or comes from, by [`answered_to`].
pub(crate) fn linked(about: &Value, activation: Option<&str>) -> Option<End> {
    let remote = &about["remote"];
    let machine = remote["machine"].as_str()?;
    let label = about["recipientLabel"].as_str().unwrap_or_default();
    let session = label.strip_prefix(machine);
    let session = session.and_then(|label| label.strip_prefix(" / "));
    // Without a name there, it is called by its id.
    let session = session.filter(|session| Some(*session) != remote["activationId"].as_str());
    Some(End::Linked {
        machine: machine.to_owned(),
        session: session.map(str::to_owned),
        activation: activation.map(str::to_owned),
    })
}

/// The activation of who wrote a message that came from another machine: there
/// `activationId` is the one that got it. None when nobody can answer it.
fn answered_to(remote: &Value) -> Option<&str> {
    let (machine, activation) = remote["replyTo"].as_str()?.split_once('/')?;
    (remote["machine"] == machine).then_some(activation)
}

/// What a subagent said as it ended, or what it asks: none while it works.
fn ending(about: &Value, text: &str) -> Option<Letter> {
    let task = about["taskId"].as_str()?;
    let (said, text, id) = match about["status"].as_str()? {
        "completed" => {
            // After the line that says which one it is.
            let answer = text
                .split_once(").\n\n")
                .or(text.split_once(" finished.\n\n"));
            let answer = answer.map_or(text, |(_, answer)| answer);
            (Said::Result, answer, Some(task))
        }
        "failed" | "cancelled" | "timed_out" => {
            let why = about["error"].as_str().unwrap_or(text);
            (Said::Failure, why, Some(task))
        }
        _ => {
            let asked = about["question"].as_str()?;
            (Said::Question, asked, about["requestId"].as_str())
        }
    };
    let from = End::Subagent(task.to_owned());
    Some(Letter::new(from, End::Itself, said, text).known(id))
}

/// The tools that write to somebody, or read what a subagent answered.
/// `orchestrator_consult` isn't one: it
/// reads what another session published, and that one gets nothing.
pub fn writes(tool: &str) -> bool {
    launches(tool)
        || matches!(
            tool,
            "subagent_result"
                | "subagent_send_message"
                | "subagent_reply"
                | "orchestrator_send_message"
                | CLAUDE_SENDS
        )
}

/// Where each `ssh` that a shell `command` runs goes, once each and as
/// written there: nothing else of the command. Only a plain `ssh`, or
/// `tailscale ssh`, that begins a command counts, and one that doesn't say plainly where it goes is left
/// out.
pub fn ssh_destinations(command: &str) -> Vec<String> {
    let mut found = Vec::new();
    for words in shell_commands(command) {
        found.extend(ssh_destination(&words).filter(|to| !found.contains(to)));
    }
    found
}

/// The ids after each `gentle-shell-server rpc` in a shell `command`, once
/// each, whether they are the words of a shell or the texts of a script's list:
/// a machine's session, when it lists one with that id.
pub fn rpc_sessions(command: &str) -> Vec<String> {
    let mut found = Vec::new();
    for rest in command.split("gentle-shell-server").skip(1) {
        let mut words = rest.split(|letter: char| {
            letter.is_whitespace() || matches!(letter, '\'' | '"' | ',' | '\\')
        });
        // Something sets it apart from what follows.
        if words.next() != Some("") {
            continue;
        }
        let mut words = words.filter(|word| !word.is_empty());
        if words.next() != Some("rpc") {
            continue;
        }
        // The shell may go on right after it.
        let id = words.next().unwrap_or_default();
        let end = id.find(|letter: char| !letter.is_ascii_alphanumeric());
        let id = id[..end.unwrap_or(id.len())].to_owned();
        let hex = |byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f');
        if id.len() == 16 && id.bytes().all(hex) && !found.contains(&id) {
            found.push(id);
        }
    }
    found
}

/// A word of a shell command. One that isn't `plain` has quotes, or something
/// the shell puts there.
#[derive(Default)]
struct Word {
    text: String,
    plain: bool,
}

/// The words of each command of `text`, as far as they can be told without a
/// shell: up to a text that goes with a command (`<<`) or a quote left open.
/// What a command runs to write another one (`$(…)`) ends it.
fn shell_commands(text: &str) -> Vec<Vec<Word>> {
    let mut commands = vec![Vec::new()];
    let mut word: Option<Word> = None;
    let (mut cut, mut here_text) = (false, false);
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        if letter == '\\' && letters.next_if_eq(&'\n').is_some() {
            continue;
        }
        let ends = matches!(letter, '\n' | ';' | '&' | '|');
        if ends || letter.is_whitespace() {
            let words = commands.last_mut().expect("there is one");
            words.extend(word.take().filter(|_| !cut));
            if letter == '\n' && here_text {
                return commands;
            }
            if ends {
                commands.push(Vec::new());
                cut = false;
            }
            continue;
        }
        if letter == '#' && word.is_none() {
            while letters.next_if(|letter| *letter != '\n').is_some() {}
            continue;
        }
        let word = word.get_or_insert(Word {
            text: String::new(),
            plain: true,
        });
        word.plain &= !"\\'\"$`(){*?~<>".contains(letter);
        match letter {
            '\\' => word.text.extend(letters.next()),
            '\'' | '"' => loop {
                match letters.next() {
                    // Left open: it isn't known what it runs.
                    None => return commands,
                    Some(end) if end == letter => break,
                    Some('\\') if letter == '"' => word.text.extend(letters.next()),
                    Some(inside) => word.text.push(inside),
                }
            },
            '(' | ')' | '`' => {
                let words = commands.last_mut().expect("there is one");
                words.extend((!cut).then(|| std::mem::take(word)));
                cut = true;
            }
            _ => {
                here_text |= letter == '<' && letters.peek() == Some(&'<');
                word.text.push(letter);
            }
        }
    }
    let words = commands.last_mut().expect("there is one");
    words.extend(word.filter(|_| !cut));
    commands
}

/// Where the command of these `words` goes, when it is an `ssh` that connects.
fn ssh_destination(words: &[Word]) -> Option<String> {
    let mut words = words.iter();
    let plain = |word: &Word| word.plain.then(|| word.text.clone());
    let mut runs = plain(words.next()?)?;
    if runs == "tailscale" {
        runs = plain(words.next()?)?;
    }
    if runs != "ssh" {
        return None;
    }
    let to = loop {
        let word = plain(words.next()?)?;
        if word == "--" {
            break plain(words.next()?)?;
        }
        let Some(flags) = word.strip_prefix('-') else {
            break word;
        };
        let mut flags = flags.chars();
        while let Some(flag) = flags.next() {
            match flag {
                '4' | '6' | 'A' | 'a' | 'C' | 'f' | 'g' | 'K' | 'k' | 'M' | 'N' | 'n' | 'q'
                | 's' | 'T' | 't' | 'v' | 'X' | 'x' | 'Y' | 'y' => {}
                'B' | 'b' | 'c' | 'D' | 'E' | 'e' | 'I' | 'i' | 'J' | 'L' | 'l' | 'm' | 'o'
                | 'P' | 'p' | 'R' | 'S' | 'W' | 'w' => {
                    let value = match flags.as_str() {
                        "" => &words.next()?.text,
                        rest => rest,
                    };
                    let value = value.trim_start().to_ascii_lowercase();
                    // With this one it goes somewhere else.
                    if flag == 'o' && (value.starts_with("hostname") || value.contains('$')) {
                        return None;
                    }
                    break;
                }
                // It doesn't connect, or isn't known.
                _ => return None,
            }
        }
    };
    let address = SshAddress::parse(&to).ok()?;
    let user = address.destination.strip_suffix(address.host())?;
    // A password may come with the user.
    (!user.contains(':')).then_some(to)
}

fn launches(tool: &str) -> bool {
    matches!(tool, "subagent_run" | "subagent_continue")
}

/// The subagents a session is launching: they are known by what they are told
/// before by who they are.
#[derive(Debug, Default)]
pub struct Launches(Vec<Launch>);

#[derive(Debug)]
struct Launch {
    call: String,
    agent: String,
    task: String,
    /// Which one it was, once the call says it.
    id: Option<String>,
    /// The ones there before it.
    before: Vec<String>,
}

impl Launch {
    fn letter(&self, id: &str) -> Letter {
        let to = End::Subagent(id.to_owned());
        Letter::new(End::Itself, to, Said::Task, &self.task)
    }
}

impl Launches {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The backend went: nothing more is known of them.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The tool `call` started, with the subagents there now, each with its
    /// agent.
    pub fn started(&mut self, call: &str, tool: &str, args: &Value, now: &[(String, String)]) {
        let part = |key: &str| args[key].as_str().map(str::to_owned);
        if !launches(tool) {
            return;
        }
        // One that goes on is a new one of the same agent.
        let same = || {
            let task = args["task_id"].as_str()?;
            now.iter().find(|(id, _)| id == task)
        };
        let agent = part("agent").or_else(|| Some(same()?.1.clone()));
        if let (Some(agent), Some(task)) = (agent, part("task").or_else(|| part("prompt"))) {
            self.0.push(Launch {
                call: call.to_owned(),
                agent,
                task,
                id: None,
                before: now.iter().map(|(id, _)| id.clone()).collect(),
            });
        }
    }

    /// The subagents there now: what the new ones were told.
    pub fn listed(&mut self, now: &[(String, String)]) -> Vec<Letter> {
        let mut taken: Vec<String> = self.0.iter().filter_map(|one| one.id.clone()).collect();
        let mut told = Vec::new();
        self.0.retain(|launch| {
            let new = |(id, agent): &&(String, String)| match &launch.id {
                Some(known) => id == known,
                None => {
                    *agent == launch.agent && !launch.before.contains(id) && !taken.contains(id)
                }
            };
            let Some((id, _)) = now.iter().find(new) else {
                return true;
            };
            taken.push(id.clone());
            told.push(launch.letter(id));
            false
        });
        for launch in &mut self.0 {
            launch.before.extend(taken.iter().cloned());
        }
        told
    }

    /// What the tool `call` told, now that it ended: nothing when it failed.
    pub fn ended(
        &mut self,
        call: &str,
        tool: &str,
        args: &Value,
        failed: bool,
        details: &Value,
        text: &str,
    ) -> Vec<Letter> {
        let about = &details["gentleAgents"];
        if launches(tool) || tool == "subagent_result" {
            let ends = ending(about, text);
            let launch = self.0.iter().position(|launch| launch.call == call);
            let task = launch.and_then(|ix| match about["taskId"].as_str() {
                // Still at work: it is told once it is there.
                Some(id) if ends.is_none() => {
                    self.0[ix].id = Some(id.to_owned());
                    None
                }
                id => {
                    let launch = self.0.remove(ix);
                    Some(launch.letter(id?))
                }
            });
            return task.into_iter().chain(ends).collect();
        }
        let part = |key: &str| args[key].as_str();
        let letter = || {
            let (said, to, id) = match tool {
                "subagent_send_message" => (Said::Message, None, None),
                "subagent_reply" => (Said::Reply, None, None),
                "orchestrator_send_message" | CLAUDE_SENDS => {
                    let remote = &about["remote"];
                    let (to, id) = match linked(about, remote["activationId"].as_str()) {
                        // The one outside is only this session's when the
                        // other machine gave none.
                        Some(to) => (to, &remote["messageId"]),
                        None => (other(about, "recipient")?, &about["messageId"]),
                    };
                    (Said::Message, Some(to), id.as_str())
                }
                _ => return None,
            };
            let to = to.or_else(|| Some(End::Subagent(part("task_id")?.to_owned())))?;
            Some(Letter::new(End::Itself, to, said, part("message")?).known(id))
        };
        let sent = !failed && details["error"].is_null();
        sent.then(letter).flatten().into_iter().collect()
    }
}

/// Who writes or gets a message, on the map.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Party<K> {
    You,
    Session(K),
    Subagent(K, String),
    /// A session of the machine with this [`Site::id`], which one can't be told:
    /// its box stands for it.
    Machine(String),
    /// A session that isn't on the map.
    Away,
}

/// A message on the map. The names are the ones each had then: they may be
/// gone when it is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message<K> {
    pub from: Party<K>,
    pub to: Party<K>,
    pub names: (String, String),
    pub said: Said,
    pub text: String,
}

/// How long a light travels, how long who gets it shines and what the traffic
/// brings takes to come in or to go, and how long what a light says is read
/// once it is there, in milliseconds.
pub const TRAVEL: u64 = 700;
pub const ARRIVAL: u64 = 220;
/// How long an arrow takes to go from who wrote to who got it, in milliseconds.
pub const GROWS: u64 = 320;
pub const STAYS: u64 = 6000;
/// How long the trail of a light stays once it is there, and then takes to
/// clear, in milliseconds; and how much of the way its soft edge takes.
pub const LINGERS: u64 = 1400;
pub const CLEARS: u64 = 900;
const EDGE: f32 = 0.3;
/// How far inside a card a light comes out of it, or goes into it, px at
/// 100 %.
const INTO: f32 = 44.;
/// How many lights go at once, but for the ones of a notice to many, and how
/// long one waits for its turn, or for who gets it to be on the map, before it
/// is only written.
const AT_ONCE: usize = 4;
const WAITS: u64 = 2000;
/// The messages between sessions remembered, to know the ones that both ends
/// tell, and the pairs whose last one is, to know what answers it.
const REMEMBERED: usize = 64;

impl<K: PartialEq> Message<K> {
    /// Whether `other` goes between the same two, either way.
    pub fn along(&self, other: &Self) -> bool {
        self.goes_as(&other.from, &other.names.0, &other.to, &other.names.1)
            || self.goes_as(&other.to, &other.names.1, &other.from, &other.names.0)
    }

    /// Only their names tell apart the sessions that aren't on the map.
    fn goes_as(&self, from: &Party<K>, writes: &str, to: &Party<K>, gets: &str) -> bool {
        let same = |one: &Party<K>, name: &str, other: &Party<K>, called: &str| {
            one == other && (*one != Party::Away || name == called)
        };
        same(&self.from, &self.names.0, from, writes) && same(&self.to, &self.names.1, to, gets)
    }

    /// Whether `other` goes the same way.
    fn after(&self, other: &Self) -> bool {
        self.goes_as(&other.from, &other.names.0, &other.to, &other.names.1)
    }

    /// Between two sessions, one of them on the map.
    fn between_sessions(&self) -> bool {
        use Party::{Away, Machine, Session};
        matches!(
            (&self.from, &self.to),
            (Session(_), Session(_) | Machine(_) | Away) | (Machine(_) | Away, Session(_))
        )
    }

    /// Whether both are sessions of the map.
    fn between_two(&self) -> bool {
        matches!(
            (&self.from, &self.to),
            (Party::Session(_), Party::Session(_))
        )
    }

    /// Whether a machine's box stands for one of them.
    fn with_a_machine(&self) -> bool {
        matches!(self.from, Party::Machine(_)) || matches!(self.to, Party::Machine(_))
    }

    /// Whether a subagent writes it or gets it.
    pub fn with_a_subagent(&self) -> bool {
        matches!(self.from, Party::Subagent(..)) || matches!(self.to, Party::Subagent(..))
    }
}

/// How much of what began at `since` came in, or went, at `now`, from 0 to 1.
fn passed(since: u64, now: u64) -> f32 {
    part_of(ARRIVAL, since, now)
}

/// The same of what takes `long`.
fn part_of(long: u64, since: u64, now: u64) -> f32 {
    (now.saturating_sub(since) as f32 / long as f32).min(1.)
}

/// From 0 to 1, slow at both ends.
fn smooth(part: f32) -> f32 {
    let part = part.clamp(0., 1.);
    part * part * (3. - 2. * part)
}

/// How much of its way a light went in that `part` of its time, and back.
fn pace(part: f32) -> f32 {
    match part < 0.5 {
        true => 2. * part * part,
        false => 1. - 2. * (1. - part) * (1. - part),
    }
}

fn paced(on: f32) -> f32 {
    match on < 0.5 {
        true => (on / 2.).sqrt(),
        false => 1. - ((1. - on) / 2.).sqrt(),
    }
}

/// A message that goes, and the trail it leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Light<K> {
    /// The last one of the `count` that go together.
    pub message: Message<K>,
    count: usize,
    /// When it left, or since when it waits.
    since: u64,
}

impl<K: PartialEq> Light<K> {
    /// How much of the time it takes passed at `now`, from 0 to 1.
    pub fn travelled(&self, now: u64) -> f32 {
        (now.saturating_sub(self.since) as f32 / TRAVEL as f32).min(1.)
    }

    /// How much of its way it went at `now`, from 0 to 1.
    pub fn went(&self, now: u64) -> f32 {
        pace(self.travelled(now))
    }

    /// How much is left of the shine of who got it, from 1 to 0; none until
    /// it went that much of the way, `enters`, and once it is over.
    pub fn shine(&self, now: u64, enters: f32) -> Option<f32> {
        let crosses = self.since + (TRAVEL as f32 * paced(enters)) as u64;
        let over = now.checked_sub(crosses)?;
        (over < ARRIVAL).then_some(1. - over as f32 / ARRIVAL as f32)
    }

    /// How much there is of its trail at that part of its way, `on`, from 0 to
    /// 1: all of it as far as it went, until it clears from who wrote to who
    /// got it.
    pub fn trail(&self, now: u64, on: f32) -> f32 {
        if !self.trails() || on > self.went(now) {
            return 0.;
        }
        match now.checked_sub(self.clears()) {
            None => 1.,
            Some(over) => {
                let edge = (1. + EDGE) * smooth(over as f32 / CLEARS as f32) - EDGE;
                smooth((on - edge) / EDGE)
            }
        }
    }

    /// Whether what it leaves is still whole: all there is of it when nothing
    /// moves.
    pub fn lingers(&self, now: u64) -> bool {
        now < self.clears()
    }

    /// The others go by a line that is there.
    fn trails(&self) -> bool {
        self.message.between_sessions()
    }

    fn arrives(&self) -> u64 {
        self.since + TRAVEL
    }

    fn clears(&self) -> u64 {
        self.arrives() + LINGERS
    }

    /// Whether it goes, or who got it shines: nothing else goes on its line.
    pub fn moves(&self, now: u64) -> bool {
        now < self.arrives() + ARRIVAL
    }

    fn ends(&self) -> u64 {
        self.clears() + if self.trails() { CLEARS } else { 0 }
    }
}

/// What a message says over who got it, or a notice to many over who wrote it;
/// or in a list, with the others there are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note<K> {
    /// What tells it apart from the others.
    pub id: u64,
    /// The last one it says.
    pub message: Message<K>,
    /// How many came together.
    pub count: usize,
    /// How many sessions got the notice it is.
    pub told: usize,
    /// When the last one it says does.
    arrives: u64,
    /// When it comes in, in the list: a notice, with its first one.
    comes: u64,
    /// The same over the card: as it arrives, or before, when it takes the
    /// place of another one that is there.
    over: u64,
    /// Over the card, until another one takes its place; in the list, unless
    /// another one says it for it.
    on_card: bool,
    in_list: bool,
    /// When it was read, and begins to go.
    read: u64,
    /// The pointer is on it: it doesn't go.
    held: bool,
    /// Its notice is over: what who sent it writes next is another one.
    over_with: bool,
}

impl<K: PartialEq> Note<K> {
    /// Who it is over.
    pub fn on(&self) -> &Party<K> {
        match self.told {
            1 => &self.message.to,
            _ => &self.message.from,
        }
    }

    /// How much of it came in at `now`, from 0 to 1; none until it arrives.
    pub fn comes(&self, now: u64) -> Option<f32> {
        (now >= self.arrives).then(|| passed(self.comes, now))
    }

    /// The same, over the card.
    pub fn comes_over(&self, now: u64) -> Option<f32> {
        (now >= self.arrives).then(|| passed(self.over, now))
    }

    /// How much of it went, from 0 to 1, once it was read.
    pub fn goes(&self, now: u64) -> f32 {
        if self.held {
            return 0.;
        }
        passed(self.read, now)
    }

    fn up(&self, now: u64) -> bool {
        self.held || now < self.read
    }

    /// It goes, whatever it was waiting for.
    fn leave(&mut self, now: u64) {
        (self.read, self.held) = (self.read.min(now), false);
    }
}

/// Who got a message, and what it was called.
type Who<K> = (Party<K>, String);

/// What a session writes to others, one message after the other.
#[derive(Debug)]
struct Notice<K> {
    from: Party<K>,
    /// Who got it, by all each one is known by.
    to: Vec<Vec<Who<K>>>,
    /// While it is up, what comes next is of the same one.
    until: u64,
    /// What it says, and whether so far it only answers one.
    text: String,
    answers: bool,
}

impl<K: PartialEq> Notice<K> {
    /// Which of them `who` is.
    fn told(&self, who: &Who<K>) -> Option<usize> {
        let same =
            |one: &Who<K>| one.0 == who.0 && (matches!(who.0, Party::Session(_)) || one.1 == who.1);
        self.to.iter().position(|names| names.iter().any(same))
    }
}

/// What joins two sessions that wrote to each other: the last message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tie<K> {
    pub message: Message<K>,
    /// Which one of all the messages it was, for who wrote it and for who got
    /// it: between two machines each one tells it in its time.
    at: (u64, u64),
    /// Since when it goes that way in the exchange of each one, or when it
    /// went.
    since: (u64, u64),
    /// When the two were joined: with it, the ways of the others stay.
    joined: u64,
    /// One of the last [`PAIRS`].
    last: bool,
}

impl<K: PartialEq> Tie<K> {
    /// How much of its arrow is drawn at `now`, from 0 to 1, for `of`, who was
    /// chosen at `chosen`.
    pub fn grown(&self, of: &Party<K>, chosen: u64, now: u64) -> f32 {
        let since = self.end(of, self.since).unwrap_or_default();
        part_of(GROWS, since.max(chosen), now)
    }

    /// What is of `who`, one of its ends.
    fn end(&self, who: &Party<K>, (wrote, got): (u64, u64)) -> Option<u64> {
        match (self.message.from == *who, self.message.to == *who) {
            (true, _) => Some(wrote),
            (_, true) => Some(got),
            _ => None,
        }
    }
}

/// Where an exchange of a session began: with a message that isn't an answer,
/// of the user or of another one. The last one it has is the one it is in.
#[derive(Debug)]
struct Start<K> {
    of: Party<K>,
    /// Which one of all the messages it was, and when.
    at: u64,
    since: u64,
}

/// A message between two machines that only one end told.
#[derive(Debug)]
struct Half<K> {
    id: String,
    message: Message<K>,
    lit: bool,
    /// Which one of all the messages it was.
    at: u64,
}

/// What the sessions tell each other, as the map shows it.
#[derive(Debug)]
pub struct Traffic<K> {
    /// What the last message said, also the one no light took.
    pub latest: Option<Message<K>>,
    /// The one it took the place of, and when.
    before: Option<Message<K>>,
    told: u64,
    /// The last one between each two sessions that wrote to each other, of the
    /// last [`REMEMBERED`]; one may not be on the map.
    between: Vec<Tie<K>>,
    /// The ones that go away.
    pub gone: Vec<Tie<K>>,
    /// The last one between each two, also of the ones not tied any more.
    last: Vec<Message<K>>,
    known: Vec<String>,
    /// How many messages there have been, and which ones began an exchange, the
    /// first ones first.
    count: u64,
    starts: Vec<Start<K>>,
    halves: Vec<Half<K>>,
    lights: Vec<Light<K>>,
    waiting: Vec<Light<K>>,
    notes: Vec<Note<K>>,
    /// How many there have been.
    told_notes: u64,
    notices: Vec<Notice<K>>,
}

impl<K> Default for Traffic<K> {
    fn default() -> Self {
        Self {
            latest: None,
            before: None,
            told: 0,
            between: Vec::new(),
            gone: Vec::new(),
            last: Vec::new(),
            known: Vec::new(),
            count: 0,
            starts: Vec::new(),
            halves: Vec::new(),
            lights: Vec::new(),
            waiting: Vec::new(),
            notes: Vec::new(),
            told_notes: 0,
            notices: Vec::new(),
        }
    }
}

/// How many pairs of sessions that wrote to each other stay on the map with
/// none of them chosen.
pub const PAIRS: usize = 6;

impl<K: Clone + PartialEq> Traffic<K> {
    /// A `message` went at `now`, known by `id` when both ends tell it: once
    /// is enough. A light goes with it when the map is `seen`.
    pub fn tell(&mut self, message: Message<K>, id: Option<String>, seen: bool, now: u64) {
        self.count += 1;
        self.tell_at(message, id, (self.count, self.count), seen, now);
    }

    /// The same, with [which one](Tie::at) it was for each end.
    fn tell_at(
        &mut self,
        mut message: Message<K>,
        id: Option<String>,
        at: (u64, u64),
        seen: bool,
        now: u64,
    ) {
        if let Some(id) = id {
            if self.known.contains(&id) {
                return;
            }
            self.known.push(id);
            let old = self.known.len().saturating_sub(REMEMBERED);
            self.known.drain(..old);
        }
        message.said = self.said(&message);
        self.before = self.latest.replace(message.clone());
        self.told = now;
        if message.between_sessions() {
            self.last.retain(|last| !last.along(&message));
            self.last.push(message.clone());
            let old = self.last.len().saturating_sub(REMEMBERED);
            self.last.drain(..old);
            let mut before = self.between.iter();
            let before = before.position(|tie| tie.message.along(&message));
            let before = before.map(|ix| self.between.remove(ix));
            let mut tie = Tie {
                message: message.clone(),
                at,
                since: (now, now),
                joined: before.as_ref().map_or(now, |before| before.joined),
                last: true,
            };
            match before {
                // The arrow of who still has it stays as it is.
                Some(before) if message.after(&before.message) => {
                    if before.at.0 >= self.began(&message.from) {
                        tie.since.0 = before.since.0;
                    }
                    if before.at.1 >= self.began(&message.to) {
                        tie.since.1 = before.since.1;
                    }
                }
                Some(before) => self.goes_away(before, now),
                None => {}
            }
            self.between.push(tie);
        }
        let asks = message.between_sessions() && message.said == Said::Message;
        if asks && matches!(message.to, Party::Session(_)) {
            self.begins(&message.to, at.1, now);
        }
        if !seen {
            self.forget(now);
            return;
        }
        self.notice(&message, now);
        let goes = self.lights.iter();
        let goes = goes.filter(|light| light.moves(now) && light.message.along(&message));
        let mut ahead = goes.count();
        let mut last = None;
        for (ix, light) in self.waiting.iter().enumerate() {
            if light.message.along(&message) {
                (ahead, last) = (ahead + 1, Some(ix));
            }
        }
        // What waits behind another on its line goes with what comes after.
        let joins = last.filter(|ix| ahead > 1 && message.after(&self.waiting[*ix].message));
        match joins {
            Some(ix) => {
                let light = &mut self.waiting[ix];
                (light.message, light.since) = (message, now);
                light.count += 1;
            }
            None => self.waiting.push(Light {
                message,
                count: 1,
                since: now,
            }),
        }
        self.forget(now);
    }

    /// What `message` is: between two sessions nothing else says that one
    /// answers the other.
    fn said(&self, message: &Message<K>) -> Said {
        let last = self.last.iter().find(|last| last.along(message));
        let replies = last.is_some_and(|last| {
            let back = last.from != message.from;
            back == (last.said != Said::Reply)
        });
        match message.said {
            Said::Message if replies => Said::Reply,
            said => said,
        }
    }

    /// The conversation of `to` has a new message of the user: what it writes
    /// from here on is another notice and another exchange.
    pub fn turn(&mut self, to: &Party<K>, now: u64) {
        self.count += 1;
        self.close_notice(to);
        self.begins(to, self.count, now);
    }

    /// The message `at` begins an exchange of `of`, once.
    fn begins(&mut self, of: &Party<K>, at: u64, now: u64) {
        if self.starts_of(of).any(|start| start.at == at) {
            return;
        }
        self.starts.push(Start {
            of: of.clone(),
            at,
            since: now,
        });
        self.starts.sort_by_key(|start| start.at);
        // Only the halves that are remembered may still take theirs back.
        let mut over = self.starts_of(of).count().saturating_sub(REMEMBERED + 1);
        self.starts.retain(|start| {
            let goes = over > 0 && start.of == *of;
            over -= usize::from(goes);
            !goes
        });
    }

    /// The messages that began an exchange of `of`, the last one first.
    fn starts_of(&self, of: &Party<K>) -> impl Iterator<Item = &Start<K>> {
        self.starts
            .iter()
            .rev()
            .filter(move |start| start.of == *of)
    }

    /// The message that began the last exchange of `of`.
    fn began(&self, of: &Party<K>) -> u64 {
        self.starts_of(of).next().map_or(0, |start| start.at)
    }

    /// What joins `of` to the others in its last exchange, the first ones
    /// joined first.
    pub fn exchange(&self, of: &Party<K>) -> Vec<&Tie<K>> {
        let began = self.began(of);
        let mut ties = self.ties();
        ties.retain(|tie| tie.end(of, tie.at).is_some_and(|at| at >= began));
        ties
    }

    /// What goes away from the exchange of `of`, as another one takes its place
    /// or another exchange begins, and how much of it is gone at `now`, from 0
    /// to 1.
    pub fn leaves(&self, of: &Party<K>, now: u64) -> Vec<(&Tie<K>, f32)> {
        let mut starts = self.starts_of(of);
        let last = starts.next();
        let (began, went) = last.map_or((0, 1.), |last| (last.at, passed(last.since, now)));
        let before = starts.next().map_or(0, |start| start.at);
        let from = if went < 1. { before } else { began };
        let at = |tie: &Tie<K>| tie.end(of, tie.at);
        let gone = self.gone.iter();
        let gone = gone.filter(|tie| at(tie).is_some_and(|at| at >= from));
        let gone = gone.map(|tie| (tie, passed(tie.since.0, now)));
        let over = self.between.iter();
        let over = over.filter(|tie| at(tie).is_some_and(|at| (from..began).contains(&at)));
        let leaves = gone.chain(over.map(|tie| (tie, went)));
        leaves.filter(|(_, gone)| *gone < 1.).collect()
    }

    /// What a session writes to different ones while what it wrote before is
    /// up is one notice, which a single note over it says, until the user
    /// writes to it ([`Self::turn`]).
    fn notice(&mut self, message: &Message<K>, now: u64) {
        if !message.between_sessions() || !matches!(message.from, Party::Session(_)) {
            return;
        }
        let from = |note: &Note<K>| note.message.from == message.from && !note.over_with;
        let up = self.notes.iter().any(|note| from(note) && note.up(now));
        self.notices
            .retain(|notice| now < notice.until || (up && notice.from == message.from));
        // What answers one is told to others too only when it says the same.
        let answers = message.said == Said::Reply;
        let apart = |notice: &Notice<K>| {
            notice.from == message.from
                && (answers || notice.answers)
                && notice.text != message.text
        };
        if let Some(ix) = self.notices.iter().position(apart) {
            if answers && !self.notices[ix].answers {
                return;
            }
            self.close_notice(&message.from);
        }
        let mut notices = self.notices.iter();
        let ix = notices.position(|notice| notice.from == message.from);
        let ix = ix.unwrap_or_else(|| {
            self.notices.push(Notice {
                from: message.from.clone(),
                to: Vec::new(),
                until: now,
                text: String::new(),
                answers,
            });
            self.notices.len() - 1
        });
        let notice = &mut self.notices[ix];
        let read = now + TRAVEL + STAYS;
        notice.until = read;
        notice.text.clone_from(&message.text);
        notice.answers &= answers;
        let who = |message: &Message<K>| (message.to.clone(), message.names.1.clone());
        if notice.told(&who(message)).is_none() {
            notice.to.push(vec![who(message)]);
        }
        let told = notice.to.len();
        if told == 1 {
            return;
        }
        // The note of the first one, over who got it, goes: in the list it is
        // the one of them all.
        let mut first: Option<(u64, u64)> = None;
        for note in &mut self.notes {
            let its = note.told == 1 && from(note) && notice.told(&who(&note.message)).is_some();
            if !its || !note.in_list {
                continue;
            }
            if note.arrives <= now && note.up(now) {
                let this = (note.comes, note.id);
                first = Some(first.map_or(this, |first| first.min(this)));
            }
            self.told_notes += 1;
            (note.id, note.in_list) = (self.told_notes, false);
            note.on_card &= note.arrives <= now;
            note.leave(now);
        }
        self.notes.retain(|note| note.in_list || note.on_card);
        let mut notes = self.notes.iter();
        let there = notes.position(|note| note.told > 1 && from(note) && note.up(now));
        let Some(ix) = there else {
            let note = self.note(message.clone(), (1, told), (now, read), now);
            if let Some(first) = first {
                (note.comes, note.id) = first;
            }
            return;
        };
        if !self.notes[ix].on_card {
            self.notes[ix].over = self.takes_place(&message.from, now, now);
        }
        let note = &mut self.notes[ix];
        (note.message, note.told) = (message.clone(), told);
        (note.arrives, note.read, note.on_card) = (now, read, true);
    }

    /// What `from` writes next is another notice, with a note of its own.
    fn close_notice(&mut self, from: &Party<K>) {
        self.notices.retain(|notice| notice.from != *from);
        let notes = self.notes.iter_mut();
        let notes = notes.filter(|note| note.message.from == *from);
        notes.for_each(|note| note.over_with = true);
    }

    /// When what `arrives` over `on` came in: before, with the note that is
    /// there, which waits for it and only changes.
    fn takes_place(&mut self, on: &Party<K>, arrives: u64, now: u64) -> u64 {
        let mut over = arrives;
        for before in &mut self.notes {
            if before.on_card && before.on() == on && before.up(now) {
                before.read = before.read.max(arrives);
                over = before.over.min(arrives);
            }
        }
        over
    }

    /// Whether `message` is of a notice to many: its note is over who wrote.
    fn to_many(&self, message: &Message<K>) -> bool {
        let who = (message.to.clone(), message.names.1.clone());
        let mut notices = self.notices.iter();
        notices.any(|notice| {
            notice.from == message.from && notice.to.len() > 1 && notice.told(&who).is_some()
        })
    }

    /// What `message` says `arrives`, and is there until it is `read`.
    fn note(
        &mut self,
        message: Message<K>,
        (count, told): (usize, usize),
        (arrives, read): (u64, u64),
        now: u64,
    ) -> &mut Note<K> {
        self.told_notes += 1;
        let mut note = Note {
            id: self.told_notes,
            message,
            count,
            told,
            arrives,
            comes: arrives,
            over: arrives,
            on_card: true,
            in_list: true,
            read,
            held: false,
            over_with: false,
        };
        note.over = self.takes_place(note.on(), arrives, now);
        self.notes.push(note);
        let last = self.notes.len() - 1;
        &mut self.notes[last]
    }

    /// The pointer is on the note `on`, or on none: that one stays until it
    /// leaves.
    pub fn hold(&mut self, on: Option<u64>, now: u64) {
        for note in &mut self.notes {
            let held = on == Some(note.id) && note.up(now);
            if note.held && !held {
                note.read = note.read.max(now);
            }
            note.held = held;
        }
    }

    /// The last message that `is` the one its agent refused, at `now`, didn't
    /// arrive after all: nothing says so any more. A light on its way is gone,
    /// and what it says by who got it goes as if it was read.
    pub fn unsaid(&mut self, is: impl Fn(&Message<K>) -> bool, now: u64) {
        self.latest.take_if(|told| is(told));
        if let Some(ix) = self.waiting.iter().rposition(|light| is(&light.message)) {
            self.waiting.remove(ix);
            return;
        }
        if let Some(ix) = self.lights.iter().rposition(|light| is(&light.message))
            && self.lights[ix].arrives() > now
        {
            self.lights.remove(ix);
        }
        if let Some(ix) = self.notes.iter().rposition(|note| is(&note.message)) {
            if self.notes[ix].arrives > now {
                self.notes.remove(ix);
            } else {
                self.notes[ix].leave(now);
            }
        }
    }

    fn goes_away(&mut self, tie: Tie<K>, now: u64) {
        let since = (now, now);
        self.gone.push(Tie { since, ..tie });
    }

    /// What the last message took the place of, if anything, and how much it
    /// came in at `now`, from 0 to 1.
    pub fn told(&self, now: u64) -> (Option<&Message<K>>, f32) {
        (self.before.as_ref(), passed(self.told, now))
    }

    /// One end, on the map, told a message between two machines; `id` is what
    /// the other end tells it by. When it says exactly who that one is, it is
    /// the whole message. Else that end is away, or only its machine is known:
    /// until it tells it too, the message goes to the machine's box, or is
    /// only written without one. It is lit once.
    pub fn tell_end(&mut self, end: Message<K>, id: Option<String>, seen: bool, now: u64) {
        let lit = seen && (end.between_two() || end.with_a_machine());
        self.tell_half(end, id, (seen, lit), now);
    }

    /// The same of two sessions of this machine, when this end can't tell which
    /// one the other is: the light goes at once, as the other may never tell.
    pub fn tell_unsure(&mut self, end: Message<K>, id: Option<String>, seen: bool, now: u64) {
        self.tell_half(end, id, (seen, seen), now);
    }

    fn tell_half(
        &mut self,
        mut end: Message<K>,
        id: Option<String>,
        (seen, lit): (bool, bool),
        now: u64,
    ) {
        let exact = end.between_two();
        let Some(id) = id else {
            return self.tell(end, None, lit, now);
        };
        if self.known.contains(&id) {
            return;
        }
        let wrote = |end: &Message<K>| !matches!(end.to, Party::Session(_));
        let Some(ix) = self.halves.iter().position(|half| half.id == id) else {
            if exact {
                return self.tell(end, Some(id), lit, now);
            }
            // As it is remembered: the other end looks for it.
            end.said = self.said(&end);
            self.halves.push(Half {
                id,
                message: end.clone(),
                lit,
                at: self.count + 1,
            });
            let old = self.halves.len().saturating_sub(REMEMBERED);
            self.halves.drain(..old);
            return self.tell(end, None, lit, now);
        };
        let wrote_before = wrote(&self.halves[ix].message);
        if !exact && wrote_before == wrote(&end) {
            return;
        }
        let half = self.halves.remove(ix);
        let (before, lit) = (half.message, half.lit);
        self.count += 1;
        let at = match wrote_before {
            true => (half.at, self.count),
            false => (self.count, half.at),
        };
        self.last.retain(|last| *last != before);
        if let Some(ix) = self.between.iter().position(|tie| tie.message == before) {
            let tie = self.between.remove(ix);
            self.goes_away(tie, now);
        }
        let (from, to) = if wrote_before {
            (before.clone(), end)
        } else {
            (end, before.clone())
        };
        let mut whole = Message {
            to: to.to,
            names: (from.names.0.clone(), to.names.1),
            ..from.clone()
        };
        whole.said = self.said(&whole);
        if whole.said == Said::Reply {
            // It is known now that it answers: it began no exchange.
            self.starts.retain(|start| start.at != half.at);
        }
        // A light on its way goes on to where it went.
        let lights = self.lights.iter_mut().map(|light| &mut light.message);
        let lights = lights.filter(|said| **said == before);
        lights.for_each(|light| light.said = whole.said);
        if seen && lit && before.from != whole.from {
            // It is known now who wrote what its note says.
            let notes = self.notes.iter_mut().map(|note| &mut note.message);
            let waiting = self.waiting.iter_mut().map(|light| &mut light.message);
            let said = notes.chain(waiting).filter(|said| **said == before);
            said.for_each(|said| *said = whole.clone());
            self.notice(&whole, now);
        }
        self.tell_at(whole.clone(), Some(id), at, seen && !lit, now);
        // Either way it is called, it is one of those who got the notice.
        let [there, here] = [&from, &whole].map(|end| (end.to.clone(), end.names.1.clone()));
        let mut notices = self.notices.iter_mut();
        let Some(notice) = notices.find(|notice| notice.from == whole.from) else {
            return;
        };
        for (one, other) in [(&there, &here), (&here, &there)] {
            if notice.told(other).is_none()
                && let Some(ix) = notice.told(one)
            {
                notice.to[ix].push(other.clone());
            }
        }
    }

    /// Past [`PAIRS`], the oldest aren't of the last ones any more, but for
    /// the ones whose light is still to arrive. Past [`REMEMBERED`], they are
    /// tied no more.
    fn forget(&mut self, now: u64) {
        // One end just told takes nobody's place: its other end may make it a
        // message of a pair that is tied.
        let last = self.between.last();
        let half = last.is_some_and(|last| {
            let mut halves = self.halves.iter();
            halves.any(|half| half.message == last.message)
        });
        let most = PAIRS + usize::from(half);
        let going = self.lights.iter().filter(|light| light.moves(now));
        let going: Vec<_> = going.chain(&self.waiting).collect();
        let mut over = self.last_pairs().count().saturating_sub(most);
        for tie in self.between.iter_mut().filter(|tie| tie.last) {
            let along = |light: &&Light<K>| light.message.along(&tie.message);
            if over > 0 && !going.iter().any(along) {
                (tie.last, over) = (false, over - 1);
            }
        }
        let mut over = self.between.len().saturating_sub(REMEMBERED);
        let gone = self.between.extract_if(.., |tie| {
            let goes = over > 0 && !tie.last;
            over -= usize::from(goes);
            goes
        });
        let gone: Vec<_> = gone.collect();
        for tie in gone {
            self.goes_away(tie, now);
        }
        self.gone.retain(|tie| passed(tie.since.0, now) < 1.);
    }

    /// The ones whose turn came leave, when the map has who writes and who
    /// gets them (`found`), and the ones read go.
    pub fn step(&mut self, now: u64, found: impl Fn(&Message<K>) -> bool) {
        self.lights.retain(|light| now < light.ends());
        self.notes.retain(|note| note.goes(now) < 1.);
        // Over each one there is the last one that arrived.
        self.notes.sort_by_key(|note| note.arrives);
        let mut notes = &mut self.notes[..];
        while let Some((note, before)) = notes.split_last_mut() {
            let before_it = before.iter_mut().filter(|before| before.on() == note.on());
            if note.arrives <= now {
                before_it.for_each(|before| before.on_card = false);
            }
            notes = before;
        }
        self.notes.retain(|note| note.in_list || note.on_card);
        self.waiting.retain(|light| now < light.since + WAITS);
        let mut waiting: Vec<Light<K>> = Vec::new();
        for light in std::mem::take(&mut self.waiting) {
            let many = self.to_many(&light.message);
            let going = self.lights.iter().filter(|light| light.moves(now));
            let going: Vec<_> = going.map(|light| light.message.clone()).collect();
            let mut taken = going
                .iter()
                .chain(waiting.iter().map(|light| &light.message));
            let taken = taken.any(|other| other.along(&light.message));
            // The ones of a notice to many leave as they are sent.
            let turn = many || going.iter().filter(|one| !self.to_many(one)).count() < AT_ONCE;
            if turn && !taken && found(&light.message) {
                if !many {
                    let arrives = now + TRAVEL;
                    let when = (arrives, arrives + STAYS);
                    self.note(light.message.clone(), (light.count, 1), when, now);
                }
                self.lights.push(Light {
                    since: now,
                    ..light
                });
            } else {
                waiting.push(light);
            }
        }
        self.waiting = waiting;
        self.forget(now);
    }

    /// What joins the last [`PAIRS`] that wrote to each other, the last one at
    /// the end.
    pub fn last_pairs(&self) -> impl Iterator<Item = &Tie<K>> {
        self.between.iter().filter(|tie| tie.last)
    }

    /// The sessions go by what `now` gives for them, when it does.
    pub fn rekey(&mut self, now: impl Fn(&K) -> Option<K>) {
        let mut changed = false;
        let mut rekey = |party: &mut Party<K>| {
            if let Party::Session(key) | Party::Subagent(key, _) = party
                && let Some(now) = now(key)
            {
                (*key, changed) = (now, true);
            }
        };
        let ties = self.between.iter_mut().chain(&mut self.gone);
        let ties = ties.map(|tie| &mut tie.message);
        let lights = self.lights.iter_mut().chain(&mut self.waiting);
        let lights = lights.map(|light| &mut light.message);
        let notes = self.notes.iter_mut().map(|note| &mut note.message);
        let halves = self.halves.iter_mut().map(|half| &mut half.message);
        let messages = self.latest.iter_mut().chain(&mut self.before);
        let messages = messages.chain(&mut self.last).chain(halves);
        for message in messages.chain(ties).chain(lights).chain(notes) {
            rekey(&mut message.from);
            rekey(&mut message.to);
        }
        for notice in &mut self.notices {
            rekey(&mut notice.from);
            let to = notice.to.iter_mut().flatten();
            to.for_each(|(who, _)| rekey(who));
        }
        for start in &mut self.starts {
            rekey(&mut start.of);
        }
        if !changed {
            return;
        }
        // One that already wrote or heard by its new name too is one session:
        // its last message with each other one holds.
        for ix in (0..self.between.len()).rev() {
            let mut after = self.between[ix + 1..].iter();
            if after.any(|tie| tie.message.along(&self.between[ix].message)) {
                self.between.remove(ix);
            }
        }
        for ix in (0..self.last.len()).rev() {
            let mut after = self.last[ix + 1..].iter();
            if after.any(|last| last.along(&self.last[ix])) {
                self.last.remove(ix);
            }
        }
    }

    /// What joins the sessions that wrote to each other, the first ones joined
    /// first.
    pub fn ties(&self) -> Vec<&Tie<K>> {
        let mut ties: Vec<_> = self.between.iter().collect();
        ties.sort_by_key(|tie| tie.joined);
        ties
    }

    /// The lights that go, and the ones whose trail is there.
    pub fn lights(&self) -> &[Light<K>] {
        &self.lights
    }

    /// What they say over the cards, also the ones still to arrive.
    pub fn over_cards(&self) -> Vec<&Note<K>> {
        self.notes.iter().filter(|note| note.on_card).collect()
    }

    /// The same in a list, the newest first: none takes the place of another,
    /// and each stays where it came.
    pub fn listed(&self) -> Vec<&Note<K>> {
        let mut notes: Vec<_> = self.notes.iter().filter(|note| note.in_list).collect();
        notes.sort_by_key(|note| std::cmp::Reverse((note.comes, note.id)));
        notes
    }

    /// The ones that arrived by `now` were read where they were: they go.
    pub fn quiet(&mut self, now: u64) {
        self.notes.retain(|note| note.arrives > now);
    }

    /// No subagent is on the map any more: what goes to one or comes from one
    /// has no way, so none of it waits or moves.
    pub fn without_subagents(&mut self) {
        let stays = |light: &Light<K>| !light.message.with_a_subagent();
        self.lights.retain(stays);
        self.waiting.retain(stays);
        self.notes.retain(|note| !note.message.with_a_subagent());
    }

    /// The map isn't seen any more: no light waits for it.
    pub fn unseen(&mut self) {
        self.lights.clear();
        self.waiting.clear();
        self.notes.clear();
        self.notices.clear();
    }

    /// Whether something moves at `now`, but for the arrows: they are only
    /// there with a session chosen.
    pub fn moves(&self, now: u64) -> bool {
        let mut lights = self.lights.iter();
        let clears = |light: &Light<K>| !light.lingers(now) && now < light.ends();
        let mut notes = self.notes.iter();
        lights.any(|light| light.moves(now) || clears(light))
            || notes.any(|note| {
                let mut comes = [note.comes(now), note.comes_over(now)]
                    .into_iter()
                    .flatten();
                comes.any(|came| came < 1.) || (!note.up(now) && note.goes(now) < 1.)
            })
            || (self.latest.is_some() && self.told(now).1 < 1.)
    }

    /// In how long something changes by itself, but for what moves.
    pub fn next(&self, now: u64) -> Option<u64> {
        let notes = self.notes.iter().filter(|note| !note.held);
        let read = notes.map(|note| match note.read > now {
            true => note.read,
            false => note.read + ARRIVAL,
        });
        let trails = self.lights.iter().map(|light| match light.lingers(now) {
            true => light.clears(),
            false => light.ends(),
        });
        let waits = self.waiting.iter().map(|light| light.since + WAITS);
        // The turn of the ones that wait comes as those that go arrive.
        let going = self.lights.iter().filter(|light| light.moves(now));
        let turns = going.map(|light| light.since + TRAVEL + ARRIVAL);
        let turns = turns.filter(|_| !self.waiting.is_empty());
        let next = read.chain(trails).chain(waits).chain(turns).min()?;
        Some(next.saturating_sub(now))
    }
}

/// How much of each note of a list shows, from 0 to 1, by how tall it is, how
/// much came and how much went, the newest first: the ones that fit in `room`,
/// and always that one. One with no room any more goes as the one that takes it
/// comes, and one that has it again comes as another goes.
pub fn shares(notes: &[(f32, f32, f32)], room: f32) -> Vec<f32> {
    let share = |ix: usize| {
        let (over, tall) = (&notes[..ix], notes[ix].0);
        let fits = |there: fn(&(f32, f32, f32)) -> bool| {
            let over = over.iter().filter(|note| there(note)).map(|note| note.0);
            over.sum::<f32>() + tall <= room
        };
        if ix == 0 || fits(|_| true) {
            1.
        } else if fits(|(_, came, _)| *came >= 1.) {
            let coming = over.iter().map(|(_, came, _)| *came);
            1. - coming.filter(|came| *came < 1.).fold(0., f32::max)
        } else if fits(|(.., went)| *went <= 0.) {
            let going = over.iter().map(|(.., went)| *went);
            going.filter(|went| *went > 0.).fold(1., f32::min)
        } else {
            0.
        }
    };
    (0..notes.len()).map(share).collect()
}

/// A point of the map, px at 100 %.
pub type At = (f32, f32);

/// How far over something a way goes along it: in the middle of the room over
/// a card, or over a pill.
fn over(to: &Place) -> f32 {
    let room = if to.height > PILL { ROW_GAP } else { PILL_GAP };
    to.top - room / 2.
}

/// The way from the message field to what is at `to` in the box `within`: down
/// the line that joins them, and then by the left of the box and over `to`.
pub fn way_from_you(within: Place, to: Place) -> Vec<At> {
    let down = within.left + BOX_PAD / 2.;
    let (above, middle) = (over(&to), to.left + to.width / 2.);
    let mut way = match within.left {
        0. => vec![(down, 0.)],
        _ => {
            let turn = within.top + SPINE_IN;
            vec![(SPINE_LINE, 0.), (SPINE_LINE, turn), (down, turn)]
        }
    };
    way.extend([(down, above), (middle, above), (middle, to.top)]);
    way
}

/// The way from a session's card to that line of its subagents, by the line
/// that joins them.
pub fn way_to_subagent(card: Place, line: usize, folds: bool) -> Vec<At> {
    let to = subagent_place(card, line, folds);
    let (down, middle) = (card.left + HANG_LINE, to.top + to.height / 2.);
    vec![
        (down, card.top + card.height),
        (down, middle),
        (to.left, middle),
    ]
}

/// How many straight pieces a curve is drawn with.
const CURVE: usize = 32;

/// The curve between two cards of a map `width` wide, the same one both ways.
/// In the same column, or between two that are side by side, it stays in the
/// room between the columns; farther, it rises over what is in between.
pub fn curve_between(from: Place, to: Place, width: f32) -> Vec<At> {
    let middle = |at: &Place| at.top + CARD_HEAD / 2.;
    let right = |at: &Place| at.left + at.width;
    let (start, end, one, other) = if (from.left - to.left).abs() < 1. {
        let tall = (middle(&to) - middle(&from)).abs();
        // By the right of the column, or by the left of the last one.
        let last = right(&from) + COLUMN_GAP > width;
        let (x, sign) = match last {
            true => (from.left, -1.),
            false => (right(&from), 1.),
        };
        // The farther they are, the farther out: one goes around the other.
        let room = if x < COLUMN_GAP { x } else { COLUMN_GAP - 6. };
        let out = x + sign * (tall / 10.).clamp(room.min(20.), room) / 0.75;
        let (start, end) = ((x, middle(&from)), (x, middle(&to)));
        (start, end, (out, start.1), (out, end.1))
    } else {
        let ahead = to.left > from.left;
        let (start, end) = match ahead {
            true => (right(&from), to.left),
            false => (from.left, right(&to)),
        };
        let far = (end - start).abs();
        let rises = if far > COLUMN_GAP + 1. {
            CARD_HEAD * 1.5
        } else {
            0.
        };
        let half = (end - start) / 2.;
        let (start, end) = ((start, middle(&from)), (end, middle(&to)));
        (
            start,
            end,
            (start.0 + half, start.1 - rises),
            (end.0 - half, end.1 - rises),
        )
    };
    bend([start, one, other, end])
}

/// How far an arc goes out of the straight line, at most.
const ARC: f32 = 90.;

/// The way of a light between two cards of a map `width` wide: an arc from one
/// to the other over whatever is in between, upwards, or to the side with more
/// room when one is under the other.
pub fn arc_between(from: Place, to: Place, width: f32) -> Vec<At> {
    let middle = |at: &Place| (at.left + at.width / 2., at.top + CARD_HEAD / 2.);
    let (start, end) = (middle(&from), middle(&to));
    let long = far(start, end).max(1.);
    let (x, y) = ((end.1 - start.1) / long, (start.0 - end.0) / long);
    let side = match y.abs() < 0.01 {
        true => x * (width / 2. - start.0),
        false => -y,
    };
    let sign = if side < 0. { -1. } else { 1. };
    let out = sign * (long * 0.25).min(ARC).min(start.1.min(end.1));
    let at = |ix: usize| {
        let on = ix as f32 / CURVE as f32;
        let bends = (on * std::f32::consts::PI).sin() * out;
        let along = |one: f32, other: f32| one + (other - one) * on;
        (
            (along(start.0, end.0) + x * bends).clamp(0., width),
            along(start.1, end.1) + y * bends,
        )
    };
    (0..=CURVE).map(at).collect()
}

/// The curve from a session's `card` to the edge of another machine's box,
/// `within`, over or under its own, in a map `width` wide: down, or up, the
/// room beside its column.
pub fn curve_to_box(card: Place, within: Place, width: f32) -> Vec<At> {
    let right = card.left + card.width;
    // The same side as between two of a column.
    let (x, sign) = match right + COLUMN_GAP > width {
        true => (card.left, -1.),
        false => (right, 1.),
    };
    // Not in the middle: the ones from the next column have the other side.
    let room = if x < COLUMN_GAP {
        x / 2.
    } else {
        COLUMN_GAP / 3.
    };
    let (out, from) = (x + sign * room, card.top + CARD_HEAD / 2.);
    let to = match within.top > card.top {
        true => within.top,
        false => within.top + within.height,
    };
    bend([(x, from), (out, from), (out, (from + to) / 2.), (out, to)])
}

/// The curve from the first point to the last one, that the other two draw to
/// them.
fn bend([start, one, other, end]: [At; 4]) -> Vec<At> {
    let at = |ix: usize| {
        let t = ix as f32 / CURVE as f32;
        let u = 1. - t;
        let along = |a: f32, b: f32, c: f32, d: f32| {
            u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d
        };
        (
            along(start.0, one.0, other.0, end.0),
            along(start.1, one.1, other.1, end.1),
        )
    };
    (0..=CURVE).map(at).collect()
}

/// The part of a `way` from `from` to `to`, from 0 to 1.
pub fn stretch(way: &[At], from: f32, to: f32) -> Vec<At> {
    let whole = length(way);
    let (from, to) = (from * whole, to * whole);
    let mut gone = 0.;
    let mut part = Vec::new();
    for ends in way.windows(2) {
        let long = far(ends[0], ends[1]);
        let at = |on: f32| {
            let on = if long > 0. {
                ((on - gone) / long).clamp(0., 1.)
            } else {
                0.
            };
            let along = |one: f32, other: f32| one + (other - one) * on;
            (along(ends[0].0, ends[1].0), along(ends[0].1, ends[1].1))
        };
        if from <= gone + long && to >= gone {
            part.extend([at(from), at(to)]);
        }
        gone += long;
    }
    part.dedup();
    part
}

/// How deep inside a card a point is, px: under 0, how far out of it.
fn deep((x, y): At, card: &Place) -> f32 {
    let across = (x - card.left).min(card.left + card.width - x);
    across.min((y - card.top).min(card.top + card.height - y))
}

/// How much of a light is seen at a point of its way, from 0 to 1: it comes
/// out of one of the `ends` and goes into the other little by little.
pub fn seen_at(at: At, ends: &[Place]) -> f32 {
    let into = ends.iter().map(|card| smooth(deep(at, card) / INTO));
    1. - into.fold(0., f32::max)
}

/// How much of a `way` there is, from 0 to 1, until it goes into the `card`
/// at its end.
pub fn enters(way: &[At], card: &Place) -> f32 {
    let crosses = way.windows(2).rposition(|ends| {
        let [out, within] = [ends[0], ends[1]].map(|at| deep(at, card));
        out <= 0. && within > 0.
    });
    let Some(ix) = crosses else {
        return 1.;
    };
    let [out, within] = [way[ix], way[ix + 1]].map(|at| deep(at, card));
    let last = far(way[ix], way[ix + 1]) * out / (out - within);
    (length(&way[..=ix]) + last) / length(way)
}

/// How long a `way` is.
pub fn length(way: &[At]) -> f32 {
    way.windows(2).map(|ends| far(ends[0], ends[1])).sum()
}

fn far(one: At, other: At) -> f32 {
    (one.0 - other.0).hypot(one.1 - other.1)
}

/// The part of a `way` that is seen between `top` and `bottom`: a light leaves
/// from the edge, or stops there, when its ends aren't in sight.
pub fn in_sight(way: &[At], top: f32, bottom: f32) -> Vec<At> {
    let seen = |ends: &[At]| {
        let (one, other) = (ends[0].1, ends[1].1);
        one.max(other) >= top && one.min(other) <= bottom
    };
    let mut pieces = way.windows(2);
    let (Some(first), Some(last)) = (pieces.position(seen), way.windows(2).rposition(seen)) else {
        return Vec::new();
    };
    let ends = way[first..=last + 1].iter();
    let mut part: Vec<At> = ends.map(|(x, y)| (*x, y.clamp(top, bottom))).collect();
    part.dedup();
    part
}

/// How to keep something `at` its place on screen once its top is at `top` of
/// the map: the blank room over the map, needed when there is nothing to
/// scroll back to, and how far to scroll.
pub fn keep_in_place(at: f32, top: f32) -> (f32, f32) {
    ((at - top).max(0.), (top - at).max(0.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A machine or a workspace whose id is its name.
    fn site(name: &str) -> Site {
        Site {
            id: name.into(),
            name: name.into(),
            at: String::new(),
            os: None,
        }
    }

    fn session(key: u32, state: SessionState) -> SessionEntry<u32> {
        SessionEntry {
            key,
            title: format!("Session {key}"),
            machine: None,
            workspace: site("app"),
            state,
            failure: None,
            running_subagents: 0,
            subagents: 0,
            asked_at: None,
            since: None,
            about: Vec::new(),
        }
    }

    fn asking(key: u32, asked_at: Option<u64>) -> SessionEntry<u32> {
        SessionEntry {
            asked_at,
            ..session(key, SessionState::NeedsYou)
        }
    }

    fn at(key: u32, machine: Option<&str>, workspace: &str) -> SessionEntry<u32> {
        SessionEntry {
            machine: machine.map(site),
            workspace: site(workspace),
            ..session(key, SessionState::Idle)
        }
    }

    fn for_you(sessions: &[SessionEntry<u32>]) -> ForYou<u32> {
        let mut list = ForYou::default();
        list.update(sessions);
        list
    }

    fn order(list: &ForYou<u32>) -> Vec<u32> {
        list.keys().copied().collect()
    }

    /// The boxes of a map with three cards side by side: each machine, its
    /// cards (`_` for a blank), how many it folds and, unfolded, its pills.
    fn drawn(
        folds: &mut Folds<u32>,
        sessions: &[SessionEntry<u32>],
        chosen: Option<u32>,
        held: &[u32],
    ) -> Vec<String> {
        let boxes = folds.boxes(sessions, "", chosen.as_ref(), held);
        boxes.iter().map(said).collect()
    }

    fn said(machine: &MachineBox<u32>) -> String {
        let keys = |slots: &[Option<&SessionEntry<u32>>]| -> String {
            let key = |slot: &Option<&SessionEntry<u32>>| match slot {
                Some(session) => format!(" {}", session.key),
                None => " _".into(),
            };
            slots.iter().map(key).collect()
        };
        let name = machine.site.map_or("here", |site| site.name.as_str());
        let mut said = format!("{name}:{}", keys(&machine.cards));
        let folded: usize = machine.folded.values().sum();
        if folded > 0 {
            said = format!("{said} +{folded}");
        }
        if machine.expanded {
            said = format!("{said}:{}", keys(&machine.pills));
        }
        said
    }

    /// Those sessions in this state, on this computer.
    fn all<const N: usize>(state: SessionState) -> [SessionEntry<u32>; N] {
        std::array::from_fn(|ix| session(ix as u32 + 1, state))
    }

    fn found(sessions: &[SessionEntry<u32>], query: &str) -> Vec<String> {
        let boxes = Folds::default().boxes(sessions, query, None, &[]);
        boxes.iter().map(said).collect()
    }

    #[test]
    fn a_state_follows_the_rows_priority_then_asleep_then_idle() {
        use SessionState::*;
        let of = |needs_you, running, failed, done, asleep, subagents| {
            [false, true].map(|message_waits| {
                session_state(
                    needs_you,
                    running,
                    failed,
                    done,
                    asleep,
                    subagents,
                    message_waits,
                )
            })
        };
        assert_eq!(of(true, true, true, true, true, 1), [NeedsYou; 2]);
        assert_eq!(of(false, true, true, true, true, 1), [Working; 2]);
        assert_eq!(of(false, false, true, true, true, 1), [Failed; 2]);
        let done = |running| of(false, false, false, true, true, running);
        assert_eq!(done(0), [DoneUnseen, Starting]);
        assert_eq!(
            done(1),
            [SubagentsWork; 2],
            "its turn is over, not its work"
        );
        assert_eq!(of(false, false, false, false, true, 0), [Asleep, Starting]);
        let quiet = |running| of(false, false, false, false, false, running);
        assert_eq!((quiet(0), quiet(2)), ([Idle, Starting], [SubagentsWork; 2]));
    }

    #[test]
    fn two_places_with_one_name_say_what_tells_them_apart() {
        let machine = |name: &str, at: &str| Site {
            id: at.into(),
            name: name.into(),
            at: at.into(),
            os: None,
        };
        let folder = |path: &str| Site::folder(path.into(), "api".into(), path);
        let on = |machine: &Site, workspace: Site| SessionEntry {
            machine: Some(machine.clone()),
            workspace,
            ..session(0, SessionState::Idle)
        };
        let (one, two) = (machine("box", "ssh://me@a"), machine("box", "ssh://me@b"));
        let other = machine("studio", "ssh://me@c");
        let mut sessions = [
            on(&one, folder("/srv/a/web/api")),
            on(&one, folder("/srv/b/web/api")),
            on(&one, folder("/srv/c/api")),
            on(&one, folder("/api")),
            on(&one, folder("/srv/c/api")),
            // Alone in its machine.
            on(&two, folder("C:\\work\\api")),
            on(&other, site("Other folders")),
        ];
        tell_apart(&mut sessions, &mut []);
        let names = sessions.each_ref().map(|session| {
            let machine = session.machine.as_ref().unwrap();
            (machine.name.as_str(), session.workspace.name.as_str())
        });
        assert_eq!(
            names,
            [
                ("box (me@a)", "api (a/web)"),
                ("box (me@a)", "api (b/web)"),
                ("box (me@a)", "api (c)"),
                ("box (me@a)", "api (/)"),
                ("box (me@a)", "api (c)"),
                ("box (me@b)", "api"),
                ("studio", "Other folders"),
            ]
        );
    }

    #[test]
    fn machines_with_one_name_have_their_own_box() {
        let box_at = |id: &str| Site {
            id: id.into(),
            ..site("box")
        };
        let sessions: Vec<_> = (1..=4)
            .map(|key| SessionEntry {
                machine: Some(box_at(if key < 3 { "one" } else { "two" })),
                ..session(key, SessionState::Asleep)
            })
            .collect();
        let mut folds = Folds::default();
        folds.toggle(&Some("two".into()));
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["box: +2", "box: +2: 3 4"]
        );
    }

    #[test]
    fn a_line_is_cut_by_its_letters() {
        assert_eq!(one_line("  two\n\n words ", 9), "two words");
        assert_eq!(one_line("two words", 5), "two w…");
        assert_eq!(one_line("漢字漢字", 3), "漢字漢…");
        assert_eq!(one_line(" ", 3), "");
    }

    #[test]
    fn the_oldest_question_comes_first_and_unknown_arrivals_last() {
        let list = for_you(&[
            asking(1, None),
            asking(2, Some(30)),
            session(3, SessionState::Working),
            asking(4, None),
            asking(5, Some(10)),
        ]);
        assert_eq!(order(&list), [5, 2, 1, 4]);
    }

    #[test]
    fn a_number_is_the_position_from_one() {
        let list = for_you(&[
            asking(1, Some(20)),
            asking(2, Some(10)),
            session(3, SessionState::Idle),
        ]);
        assert_eq!(
            [1, 2, 3].map(|key| list.number(&key)),
            [Some(2), Some(1), None]
        );
    }

    #[test]
    fn later_moves_a_session_to_the_end_and_it_stays_there() {
        let sessions = [asking(1, Some(10)), asking(2, Some(20)), asking(3, None)];
        let mut list = for_you(&sessions);
        list.later(&1);
        assert_eq!(order(&list), [2, 3, 1]);
        list.update(&sessions);
        assert_eq!(order(&list), [2, 3, 1]);
        // Put off after it, another one goes behind; again, the first does.
        list.later(&2);
        list.update(&sessions);
        assert_eq!(order(&list), [3, 1, 2]);
        list.later(&1);
        list.update(&sessions);
        assert_eq!(order(&list), [3, 2, 1]);
        // A question that arrives afterwards goes ahead of them.
        let mut more = sessions.to_vec();
        more.push(asking(4, Some(40)));
        list.update(&more);
        assert_eq!(order(&list), [4, 3, 2, 1]);
        list.undo_later(&1, &more);
        assert_eq!(order(&list), [1, 4, 3, 2]);
    }

    #[test]
    fn a_new_question_takes_its_own_place_after_later() {
        let mut list = for_you(&[
            asking(1, Some(10)),
            asking(2, Some(20)),
            asking(3, Some(40)),
        ]);
        list.later(&1);
        list.update(&[
            asking(1, Some(30)),
            asking(2, Some(20)),
            asking(3, Some(40)),
        ]);
        assert_eq!(order(&list), [2, 1, 3]);
    }

    #[test]
    fn a_session_that_needs_nothing_leaves_the_list_and_forgets_later() {
        let sessions = [asking(1, None), asking(2, None), asking(3, None)];
        let mut list = for_you(&sessions);
        list.later(&1);
        list.later(&2);
        // One works again and the other was closed.
        list.update(&[session(1, SessionState::Working), asking(3, None)]);
        assert_eq!(order(&list), [3]);
        list.update(&sessions);
        assert_eq!(order(&list), [1, 2, 3]);
    }

    /// A reconnection takes a question away and brings the same one back.
    #[test]
    fn later_outlives_a_question_that_goes_and_comes_back() {
        let sessions = [
            asking(1, Some(10)),
            asking(2, Some(20)),
            asking(3, Some(30)),
        ];
        let mut list = for_you(&sessions);
        list.later(&1);
        list.later(&2);
        for away in [&sessions[1..], &[session(1, SessionState::Idle)][..], &[]] {
            list.update(away);
            list.update(&sessions);
            assert_eq!(order(&list), [3, 1, 2]);
        }
    }

    /// Its tab got built: it is the same session under another key.
    #[test]
    fn a_session_keeps_its_place_under_its_new_key() {
        let sessions = [asking(1, Some(10)), asking(2, Some(20))];
        let mut list = for_you(&sessions);
        list.later(&1);
        list.rekey(&1, &9);
        assert_eq!(order(&list), [2, 9]);
        assert_eq!(list.put_off().collect::<Vec<_>>(), [&9]);
        let built = [asking(9, Some(10)), sessions[1].clone()];
        list.update(&built);
        assert_eq!(order(&list), [2, 9]);
        list.forget(&9);
        list.update(&built);
        assert_eq!(order(&list), [9, 2]);
    }

    #[test]
    fn answering_one_leads_to_the_one_behind_it() {
        let list = for_you(&[asking(1, Some(1)), asking(2, Some(2)), asking(3, Some(3))]);
        assert_eq!(list.next_after(&1), Some(&2));
        assert_eq!(list.next_after(&2), Some(&3));
        // From the end, and from one that already left, to the first.
        assert_eq!(list.next_after(&3), Some(&1));
        assert_eq!(list.next_after(&9), Some(&1));
        // The only one leads nowhere.
        assert_eq!(for_you(&[asking(1, None)]).next_after(&1), None);
        assert_eq!(for_you(&[]).next_after(&1), None);
    }

    #[test]
    fn the_panel_stands_beside_the_map_only_with_room_for_both() {
        assert!(!panel_beside(879.));
        assert!(panel_beside(880.));
    }

    #[test]
    fn a_box_per_machine_this_computer_first() {
        let on = |key, machine: Option<&str>| SessionEntry {
            state: SessionState::NeedsYou,
            ..at(key, machine, "app")
        };
        let sessions = [
            on(1, Some("studio")),
            on(2, None),
            on(3, Some("Laptop")),
            on(4, Some("Tower")),
            on(5, None),
            on(6, Some("studio")),
        ];
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 2 5", "Laptop: 3", "studio: 1 6", "Tower: 4"]
        );
        let boxes = folds.boxes(&sessions, "", None, &[]);
        assert_eq!(
            (boxes[2].site, boxes[2].sessions),
            (Some(&site("studio")), 2)
        );
        assert!(folds.boxes(&[], "", None, &[]).is_empty(), "no empty map");
    }

    #[test]
    fn the_ones_asleep_always_fold_and_the_others_have_a_card() {
        use SessionState::*;
        let states = [
            Idle, NeedsYou, Working, Failed, Unopened, DoneUnseen, Asleep,
        ];
        let sessions: Vec<_> = (1..)
            .zip(states)
            .map(|(key, state)| session(key, state))
            .collect();
        let boxes = Folds::default()
            .boxes(&sessions, "", None, &[])
            .iter()
            .map(|machine| (said(machine), machine.folded.clone()))
            .collect::<Vec<_>>();
        let folded = BTreeMap::from([(Asleep, 1)]);
        assert_eq!(boxes, [("here: 1 2 3 4 5 6 +1".into(), folded)]);
        assert_eq!(
            totals(&sessions),
            BTreeMap::from(states.map(|state| (state, 1)))
        );
        // Also when they are all it has, unless one is chosen.
        let asleep = all::<2>(Asleep);
        let mut folds = Folds::default();
        assert_eq!(drawn(&mut folds, &asleep, None, &[]), ["here: +2"]);
        assert_eq!(drawn(&mut folds, &asleep, Some(2), &[]), ["here: 2 +1"]);
    }

    /// They don't take turns at one card as another is chosen, and an app just
    /// opened, where none is loaded, shows them.
    #[test]
    fn an_open_session_has_its_card_loaded_or_not_chosen_or_not() {
        use SessionState::*;
        let mut sessions = all::<6>(Unopened);
        sessions[5].state = Asleep;
        let mut folds = Folds::default();
        for loaded in [None, Some(2), Some(4)] {
            if let Some(ix) = loaded {
                sessions[ix].state = Idle;
            }
            for chosen in [None, Some(3), Some(5)] {
                assert_eq!(
                    drawn(&mut folds, &sessions, chosen, &[]),
                    ["here: 1 2 3 4 5 +1"]
                );
            }
        }
        // With no room for all: first the ones with news, then the loaded ones.
        let mut sessions = all::<14>(Unopened);
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 12 +2"]
        );
        sessions[12].state = Idle;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 13 +2"]
        );
        for session in &mut sessions[..13] {
            session.state = Idle;
        }
        sessions[13].state = DoneUnseen;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 14 +2"]
        );
    }

    /// With many open, the chosen one takes nobody's card.
    #[test]
    fn a_folded_one_that_is_chosen_has_one_card_more() {
        let mut sessions = all::<26>(SessionState::Unopened);
        sessions[25].state = SessionState::Asleep;
        let mut folds = Folds::default();
        let twelve = "here: 1 2 3 4 5 6 7 8 9 10 11 12";
        for (chosen, held, shown) in [
            (None, &[][..], " +14"),
            (Some(20), &[], " 20 +13"),
            (Some(20), &[20], " 20 +13"),
            (Some(26), &[], " 26 +13"),
            (Some(3), &[], " +14"),
        ] {
            let shown = format!("{twelve}{shown}");
            assert_eq!(drawn(&mut folds, &sessions, chosen, held), [shown]);
        }
    }

    /// Nor later, in a place another left: it is still one more.
    #[test]
    fn a_folded_one_that_is_chosen_takes_no_card_from_a_free_place() {
        use SessionState::*;
        let mut sessions = all::<14>(Unopened);
        let mut folds = Folds::default();
        drawn(&mut folds, &sessions, None, &[]);
        sessions[0].state = Asleep;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[1]),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 12 13 +1"]
        );
        for _ in 0..3 {
            assert_eq!(
                drawn(&mut folds, &sessions, Some(14), &[]),
                ["here: 14 2 3 4 5 6 7 8 9 10 11 12 13 +1"]
            );
        }
        // Chosen no more, it is the one that folds.
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 2 3 4 5 6 7 8 9 10 11 12 13 +2"]
        );
    }

    #[test]
    fn one_at_work_has_a_card_however_many_there_are() {
        use SessionState::*;
        for state in [Working, SubagentsWork, Starting] {
            let mut sessions = all::<13>(DoneUnseen);
            let mut folds = Folds::default();
            assert_eq!(
                drawn(&mut folds, &sessions, None, &[]),
                ["here: 1 2 3 4 5 6 7 8 9 10 11 12 +1"]
            );
            // It takes the place of one that is over, which folds.
            sessions[12].state = state;
            assert_eq!(
                drawn(&mut folds, &sessions, None, &[]),
                ["here: 1 2 3 4 5 6 7 8 9 10 11 13 +1"]
            );
            assert_eq!(
                found(&all::<14>(state), ""),
                ["here: 1 2 3 4 5 6 7 8 9 10 11 12 13 14"]
            );
        }
    }

    #[test]
    fn past_twelve_the_ones_that_are_over_fold_the_newest_first() {
        use SessionState::*;
        let mut sessions = all::<14>(DoneUnseen);
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 12 +2"]
        );
        // One that comes back in finds the room taken; the ones there stay.
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 12 +2"]
        );
        sessions[0].state = Idle;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 13 2 3 4 5 6 7 8 9 10 11 12 +2"]
        );
        sessions[0].state = DoneUnseen;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 13 2 3 4 5 6 7 8 9 10 11 12 +2"]
        );
        // One that needs the user takes the place of the newest, and only that.
        sessions[13].state = NeedsYou;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 13 2 3 4 5 6 7 8 9 10 11 14 +2"]
        );
        // They never fold, however many there are.
        assert_eq!(
            found(&all::<15>(Failed), ""),
            ["here: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15"]
        );
    }

    #[test]
    fn a_card_keeps_its_place_whatever_the_others_do() {
        use SessionState::*;
        let mut sessions = all::<5>(Working);
        sessions[1].state = Asleep;
        let mut folds = Folds::default();
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 1 3 4 5 +1"]
        );
        for state in [NeedsYou, Failed, DoneUnseen, Working] {
            sessions[2].state = state;
            assert_eq!(
                drawn(&mut folds, &sessions, None, &[]),
                ["here: 1 3 4 5 +1"]
            );
        }
        // A new one goes last.
        sessions[1].state = NeedsYou;
        assert_eq!(drawn(&mut folds, &sessions, None, &[]), ["here: 1 3 4 5 2"]);
        // One leaves: the others close the gap, but not under the pointer.
        sessions[0].state = Asleep;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[4]),
            ["here: _ 3 4 5 2 +1"]
        );
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 3 4 5 2 +1"]
        );
        // The held one stays itself, quiet or not.
        sessions[3].state = Asleep;
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[4]),
            ["here: 3 4 5 2 +1"]
        );
        assert_eq!(drawn(&mut folds, &sessions, None, &[]), ["here: 3 5 2 +2"]);
    }

    #[test]
    fn a_wait_is_told_in_its_largest_unit() {
        let minute = 60_000;
        let after = |minutes| waited(minutes * minute + 7, 7).map(|(count, _)| count);
        assert_eq!(waited(7 + minute - 1, 7), None);
        assert_eq!(waited(0, 7), None, "a clock that is behind");
        assert_eq!([1, 59, 60, 1439].map(after), [1, 59, 1, 23].map(Some));
        assert_eq!(
            waited(3 * 1440 * minute, 0),
            Some((3, "command_center.waited.days"))
        );
    }

    #[test]
    fn a_text_loses_its_markdown_marks() {
        for (text, plain) in [
            ("# Done", "Done"),
            ("> - **All** of `a_b.rs`", "All of a_b.rs"),
            ("*one* and _two_, ~~three~~", "one and two, three"),
            (
                "2 * 3 * 4, a_b_c and 1. first",
                "2 * 3 * 4, a_b_c and 1. first",
            ),
            ("[the guide](https://a.b/c_d) ![x](y)", "the guide x"),
            ("```sh\ncargo test\n```\n\n---\nend", "cargo test end"),
            ("| a | b |\n|---|---|\n| 1 | 2 |", "a | b 1 | 2"),
        ] {
            assert_eq!(one_line(&without_marks(text), 99), plain);
        }
    }

    #[test]
    fn what_folds_opens_in_pills_and_stays_so() {
        use SessionState::*;
        // By what they do: the one with no room, and then the one asleep.
        let mut sessions = all::<14>(Idle);
        sessions[0].state = Asleep;
        let mut folds = Folds::default();
        folds.toggle(&None);
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 2 3 4 5 6 7 8 9 10 11 12 13 +2: 14 1"]
        );
        let mut sessions = all::<5>(Asleep);
        sessions[2].state = Failed;
        let mut folds = Folds::default();
        folds.toggle(&None);
        assert_eq!(
            drawn(&mut folds, &sessions, None, &[]),
            ["here: 3 +4: 1 2 4 5"]
        );
        // The one under the pointer stays a pill, chosen or not, and in place.
        sessions[1].state = Working;
        assert_eq!(
            drawn(&mut folds, &sessions, Some(5), &[5]),
            ["here: 3 2 +3: 1 _ 4 5"]
        );
        assert_eq!(
            drawn(&mut folds, &sessions, Some(5), &[]),
            ["here: 3 2 5 +2: 1 4"]
        );
        // A search only looks: after it all is as it was.
        folds.boxes(&sessions, "session 4", None, &[]);
        assert_eq!(
            drawn(&mut folds, &sessions, Some(5), &[]),
            ["here: 3 2 5 +2: 1 4"]
        );
        folds.toggle(&None);
        assert_eq!(drawn(&mut folds, &sessions, None, &[]), ["here: 3 2 +3"]);
    }

    #[test]
    fn as_many_cards_side_by_side_as_fit() {
        let three = SPINE + 2. * BOX_PAD + 3. * CARD_MIN_WIDTH + 2. * COLUMN_GAP;
        assert_eq!(columns(three), 3);
        assert_eq!(columns(three - 1.), 2);
        assert_eq!(columns(three - CARD_MIN_WIDTH - COLUMN_GAP - 1.), 1);
        assert_eq!((columns(0.), columns(9000.)), (1, 3));
    }

    #[test]
    fn a_map_has_a_place_for_each_thing() {
        let mut sessions = all::<9>(SessionState::NeedsYou);
        for session in &mut sessions[5..] {
            session.state = SessionState::Asleep;
        }
        sessions[1].subagents = 2;
        sessions[3].subagents = 4;
        sessions[8].machine = Some(site("box"));
        let mut folds = Folds::default();
        folds.toggle(&None);
        let width = 800.;
        let boxes = folds.boxes(&sessions, "", None, &[]);
        let map = lay_out(&boxes, width, |session| Carries {
            tasks: session.key == 3,
            lines: session.subagents,
            folds: session.key == 4,
            ..Default::default()
        });
        let spots: Vec<_> = map.items.iter().map(|item| item.spot.clone()).collect();
        let session = Spot::Session;
        assert_eq!(
            spots,
            [
                Spot::Machine(None),
                session(1),
                session(2),
                session(3),
                session(4),
                session(5),
                Spot::Folded(None),
                session(6),
                session(7),
                session(8),
                Spot::Machine(Some("box".into())),
                Spot::Folded(Some("box".into())),
            ]
        );
        let at: Vec<_> = map.items.iter().map(|item| item.place).collect();
        // Three across, as tall as the tallest one of their row.
        let tall = CARD_HEAD + CARD_TASKS;
        assert_eq!((at[1].top, at[1].height), (BOX_HEAD, tall));
        assert_eq!((at[3].top, at[3].height), (at[1].top, at[1].height));
        assert_eq!(at[2].left - at[1].left, at[1].width + COLUMN_GAP);
        let right = at[3].left + at[3].width;
        assert!((right - (width - BOX_PAD)).abs() < 0.01, "{right}");
        assert_eq!(at[4].left, at[1].left);
        // Under what hangs from the row over it.
        let two = 2. * (HANG_GAP + SUBAGENT);
        assert_eq!((map.items[1].hangs, map.items[2].hangs), (0., two));
        assert_eq!(at[4].top, at[1].top + tall + two + ROW_GAP);
        assert_eq!(at[4].height, CARD_HEAD);
        let four = 3. * (HANG_GAP + SUBAGENT) + HANG_GAP + MORE;
        assert_eq!(map.items[4].hangs, four);
        // Nothing over anything else, and all of it inside its box: the cards,
        // the ones of their subagents, and the lines to them.
        let mut at = at;
        let hung = [(at[2], 0, false), (at[2], 1, false)];
        let folds = [(at[4], 2, false), (at[4], 3, true)];
        let lines = hung.iter().chain(&folds);
        let lines: Vec<_> = lines
            .map(|&(card, line, folds)| {
                let (to, way) = (
                    subagent_place(card, line, folds),
                    subagent_line(card, line, folds),
                );
                assert_eq!(way.left + way.width, to.left, "it gets there");
                assert_eq!(way.top + way.height, to.top + to.height / 2.);
                (to, way)
            })
            .collect();
        assert_eq!(lines[0].1.top, at[2].top + at[2].height, "from its session");
        assert_eq!(
            lines[1].1.top,
            lines[0].1.top + lines[0].1.height - HANG_TURN,
            "and from there, on from the last turn"
        );
        at.extend(lines.iter().map(|(to, _)| *to));
        at.extend([lines[0].1, lines[3].1]);
        for (ix, one) in at.iter().enumerate() {
            let inside = |of: &Place| {
                one.left >= of.left
                    && one.top >= of.top
                    && one.left + one.width <= of.left + of.width + 0.01
                    && one.top + one.height <= of.top + of.height
            };
            assert_eq!(map.boxes.iter().filter(|of| inside(of)).count(), 1, "{ix}");
            for other in &at[ix + 1..] {
                let clear = |one: &Place, other: &Place| {
                    one.left + one.width <= other.left || one.top + one.height <= other.top
                };
                assert!(
                    clear(one, other) || clear(other, one),
                    "{ix}: {one:?} {other:?}"
                );
            }
        }
        assert_eq!(map.boxes[0].left, SPINE);
        assert_eq!(map.boxes[1].top, map.boxes[0].height + BOX_GAP);
        assert_eq!(map.height, map.boxes[1].top + map.boxes[1].height);
        // With one card across there is no line to leave room for.
        let narrow = lay_out(&boxes, 300., |_| Carries::default());
        assert_eq!((narrow.boxes[0].left, narrow.boxes[0].width), (0., 300.));
    }

    #[test]
    fn down_and_up_go_to_the_nearest_one_of_the_next_row() {
        let place = |left, top| Place {
            left,
            top,
            ..Place::default()
        };
        let places = [
            place(0., 0.),
            place(200., 0.),
            place(400., 0.),
            place(0., 90.),
            place(200., 90.),
            place(0., 200.),
        ];
        let go = |from, down| next_row(&places, from, down);
        assert_eq!((go(1, true), go(2, true)), (Some(4), Some(4)));
        assert_eq!((go(4, true), go(5, true)), (Some(5), None));
        assert_eq!((go(5, false), go(4, false)), (Some(3), Some(1)));
        assert_eq!(go(0, false), None);
    }

    #[test]
    fn many_subagents_shrink_to_the_ones_that_matter_and_a_count() {
        use Subagents::{All, Few, Gone, Hidden};
        // The last launched first.
        assert_eq!(subagents_shown(&[false; 3], Few), [2, 1, 0]);
        assert_eq!(subagents_shown(&[false; 9], Few), [8, 7, 6]);
        assert_eq!((subagent_lines(3, Few), subagents_fold(3, Few)), (3, false));
        assert_eq!((subagent_lines(4, Few), subagents_fold(4, Few)), (4, true));
        // An old one that matters stays, in its place.
        let running = [true, false, false, true, false, false];
        assert_eq!(subagents_shown(&running, Few), [5, 3, 0], "of six");
        assert_eq!(subagents_shown(&[true; 9], Few), [8, 7, 6]);
        assert_eq!(subagent_lines(6, Few), 4, "three and the count");
        assert_eq!(subagents_shown(&running, All), [5, 4, 3, 2, 1, 0]);
        assert_eq!(subagent_lines(6, All), 7, "and the way back");
        assert_eq!(subagent_lines(0, Few), 0);
        // Hidden, however few, one line counts them.
        assert!(subagents_shown(&running, Hidden).is_empty());
        for (count, line) in [(0, (0, false)), (1, (1, true)), (6, (1, true))] {
            let hidden = (subagent_lines(count, Hidden), subagents_fold(count, Hidden));
            assert_eq!(hidden, line, "{count}");
            // In the minimal view, not even that one.
            let gone = (subagent_lines(count, Gone), subagents_fold(count, Gone));
            assert_eq!(gone, (0, false), "{count}");
        }
        assert!(subagents_shown(&running, Gone).is_empty());

        let mut folds = Folds::default();
        assert_eq!(folds.subagents(&1), Few);
        folds.toggle_subagents(&1);
        assert_eq!((folds.subagents(&1), folds.subagents(&2)), (All, Few));
        // Shown again, they are as they were.
        folds.hide_subagents(&1);
        assert_eq!((folds.subagents(&1), folds.subagents(&2)), (Hidden, Few));
        folds.toggle_subagents(&1);
        assert_eq!(folds.subagents(&1), All);
        folds.toggle_subagents(&1);
        assert_eq!(folds.subagents(&1), Few);
    }

    #[test]
    fn only_gentle_shells_own_agents_are_shown_by_their_job() {
        for (agent, shown) in [
            ("gentle-ai-explore", "Explore"),
            ("gentle-ai-verify", "Verify"),
            ("gentle-ai-worker", "Worker"),
            ("gentle-ai-", "Gentle-ai-"),
            ("review-risk", "review-risk"),
            ("mine", "mine"),
            ("", ""),
        ] {
            assert_eq!(shown_agent(agent), shown);
        }
    }

    #[test]
    fn subagents_of_the_same_agent_are_numbered_as_they_were_launched() {
        let mut numbers = AgentNumbers::default();
        numbers.see([("a", "worker", Some(10)), ("v", "verify", Some(11))]);
        assert_eq!(numbers.name("a", "worker"), "Worker", "one alone has none");
        // Listed the newest first, as its session does.
        numbers.see([
            ("d", "worker", Some(40)),
            ("b", "worker", Some(20)),
            ("a", "worker", Some(10)),
            ("v", "verify", Some(11)),
        ]);
        let names = |numbers: &AgentNumbers| ["a", "b", "d"].map(|id| numbers.name(id, "worker"));
        assert_eq!(names(&numbers), ["Worker 1", "Worker 2", "Worker 3"]);
        assert_eq!(numbers.name("v", "verify"), "Verify");
        assert_eq!(
            ["a", "v", "b", "d"].map(|id| numbers.place(id)),
            [0, 1, 2, 3]
        );
        // The first two are gone, and an older one is heard of late: no number
        // changes or is used again.
        numbers.see([("d", "worker", Some(40)), ("late", "worker", Some(5))]);
        assert_eq!(names(&numbers), ["Worker 1", "Worker 2", "Worker 3"]);
        assert_eq!(numbers.name("late", "worker"), "Worker 4");
        assert_eq!((numbers.place("d"), numbers.place("late")), (3, 4));
        // With no time known, in the order they were heard of.
        numbers.see([("x", "verify", None), ("y", "verify", None)]);
        let verify = ["v", "x", "y"].map(|id| numbers.name(id, "verify"));
        assert_eq!(verify, ["Verify 1", "Verify 2", "Verify 3"]);
        assert_eq!(numbers.name("unheard", "verify"), "Verify");
    }

    #[test]
    fn a_subagent_is_called_as_people_do_and_no_other_agent_reads_the_same() {
        let mut numbers = AgentNumbers::default();
        numbers.see([
            ("a", "gentle-ai-worker", Some(1)),
            ("b", "gentle-ai-worker", Some(2)),
            ("c", "docs-writer", Some(3)),
            ("d", "gentle-ai-", Some(4)),
            ("e", "élan", Some(5)),
        ]);
        for (id, agent, name) in [
            ("a", "gentle-ai-worker", "Worker 1"),
            ("b", "gentle-ai-worker", "Worker 2"),
            ("c", "docs-writer", "Docs-writer"),
            ("d", "gentle-ai-", "Gentle-ai-"),
            ("e", "élan", "Élan"),
        ] {
            assert_eq!(numbers.name(id, agent), name);
        }
        assert_eq!(
            numbers.real_name("b", "gentle-ai-worker"),
            "gentle-ai-worker 2"
        );
        assert_eq!(numbers.real_name("c", "docs-writer"), "docs-writer");
        // The user's own worker says which one it is; Gentle Shell's stay.
        numbers.see([
            ("f", "worker", None),
            ("g", "worker", None),
            ("h", "Worker", None),
        ]);
        assert_eq!(numbers.name("a", "gentle-ai-worker"), "Worker 1");
        assert_eq!(numbers.name("f", "worker"), "Worker 1 (worker)");
        assert_eq!(numbers.name("g", "worker"), "Worker 2 (worker)");
        assert_eq!(numbers.name("h", "Worker"), "Worker (Worker)");
    }

    #[test]
    fn a_to_do_counts_what_is_not_dropped_and_opens_around_the_present() {
        let list = |states: &[&str]| -> Vec<TodoTask> {
            let states = states.iter().enumerate();
            let task = |(ix, status): (usize, &&str)| TodoTask {
                title: format!("Task {ix}"),
                status: status.to_string(),
                note: None,
            };
            states.map(task).collect()
        };
        assert_eq!(ToDo::of(&[]), None);
        assert_eq!(ToDo::of(&list(&["dropped"])), None);
        let tasks = list(&[
            "done",
            "dropped",
            "done",
            "in_progress",
            "blocked",
            "pending",
        ]);
        let to_do = ToDo::of(&tasks).unwrap();
        assert_eq!((to_do.done, to_do.tasks.len(), to_do.now), (2, 5, Some(2)));
        assert_eq!(to_do.tasks[2].title, "Task 3");
        assert_eq!(to_do.around(5), 0..5, "it fits");

        // Two before the present one, and the room it doesn't take at an end.
        let around = |now: usize, state: &str| {
            let mut states = vec!["done"; now];
            states.push(state);
            states.resize(20, "pending");
            ToDo::of(&list(&states)).unwrap().around(7)
        };
        assert_eq!(around(9, "in_progress"), 7..14);
        assert_eq!(around(0, "in_progress"), 0..7);
        assert_eq!(around(19, "in_progress"), 13..20);
        assert_eq!(around(9, "blocked"), 7..14, "the first one left to do");
        assert_eq!(ToDo::of(&list(&["done"; 20])).unwrap().around(7), 13..20);
    }

    #[test]
    fn a_row_stays_where_it_was_on_screen() {
        // A card opened above it: scroll past the new card.
        assert_eq!(keep_in_place(120., 200.), (0., 80.));
        // One closed above it, with nothing left to scroll back: room on top.
        assert_eq!(keep_in_place(120., 40.), (80., 0.));
        assert_eq!(keep_in_place(-10., 40.), (0., 50.));
    }

    #[test]
    fn a_search_finds_folded_sessions_by_what_they_are_about() {
        let mut sessions: Vec<_> = (1..=6)
            .map(|key| session(key, SessionState::Asleep))
            .collect();
        for session in &mut sessions[..4] {
            session.title = format!("Fix the Ícono {}", session.key);
        }
        sessions.push(SessionEntry {
            state: SessionState::Asleep,
            ..at(7, None, "web")
        });
        for query in ["  íCONO ", "icono", "I\u{301}cono"] {
            assert_eq!(found(&sessions, query), ["here: 1 2 3 4"]);
        }
        assert!(found(&sessions, "nothing").is_empty());
        assert_eq!(found(&sessions, "web"), ["here: 7"]);
        sessions[4].about = vec!["Where do we deploy?".into(), "Explore 1".into()];
        assert_eq!(found(&sessions, "deploy"), ["here: 5"]);
        assert_eq!(found(&sessions, "explore"), ["here: 5"]);
        assert_eq!(found(&sessions, "  "), ["here: +7"]);
    }

    /// The letters of a tool that `call`ed and ended well.
    fn told(tool: &str, args: Value, details: Value) -> Vec<Letter> {
        Launches::default().ended("t", tool, &args, false, &details, "All **good**")
    }

    fn agent(id: &str) -> End {
        End::Subagent(id.into())
    }

    fn letter(from: End, to: End, said: Said, text: &str) -> Letter {
        Letter {
            id: None,
            from,
            to,
            said,
            text: text.into(),
        }
    }

    /// The `letter`, known by `id` wherever it is told.
    fn known(letter: Letter, id: &str) -> Letter {
        let id = Some(id.into());
        Letter { id, ..letter }
    }

    /// S35: both ends of a message between two machines are known by the id
    /// the one that got it gave, and a session with no name there has none. The
    /// other session is the one its machine calls by that activation: the one
    /// that got it, or the one it can be answered to, which may not be said.
    #[test]
    fn a_message_between_machines_is_known_by_the_id_of_its_other_end() {
        let remote = |machine: &str, id: Value| json!({"messageId": id, "machine": machine, "activationId": "act-1"});
        let wrote = |label: &str, id: Value| {
            let about = json!({"messageId": "here", "recipientSessionId": "studio.app/act-1",
                "recipientLabel": label, "message": "Hi", "remote": remote("studio.app", id)});
            let mut told = told(
                "orchestrator_send_message",
                json!({"message": "Hi"}),
                json!({"gentleAgents": about}),
            );
            told.remove(0)
        };
        let end = |machine: &str, session: Option<&str>, activation: Option<&str>| End::Linked {
            machine: machine.into(),
            session: session.map(str::to_owned),
            activation: activation.map(str::to_owned),
        };
        let to = |machine: &str, session| end(machine, session, Some("act-1"));
        let sent = |to| letter(End::Itself, to, Said::Message, "Hi");
        assert_eq!(
            wrote("studio.app / Backend", json!("m")),
            known(sent(to("studio.app", Some("Backend"))), "m")
        );
        assert_eq!(
            wrote("studio.app / act-1", Value::Null),
            sent(to("studio.app", None))
        );
        // One linked by hand is called as its person called it.
        for (reply_to, activation) in [
            (json!("workbox/act-2"), Some("act-2")),
            (json!("other/act-2"), None),
            (json!("act-2"), None),
            (Value::Null, None),
        ] {
            let mut about = json!({"recipientLabel": "", "message": "Hi",
                "remote": remote("workbox", json!("m"))});
            about["remote"]["replyTo"] = reply_to;
            let got = Letter::received(
                "gentle-agents.orchestrator-message",
                &json!({"gentleAgents": about}),
                "Message from an agent",
            );
            let from = end("workbox", None, activation);
            let from = letter(from, End::Itself, Said::Message, "Hi");
            assert_eq!(got, Some(known(from, "m")));
        }
    }

    /// S28: only what one really tells another is a message, and it says who,
    /// to whom and what.
    #[test]
    fn a_message_is_what_one_really_tells_another() {
        use Said::*;
        let me = || End::Itself;
        assert_eq!(
            told(
                "subagent_send_message",
                json!({"task_id": "a", "message": "Skip\ntask 5"}),
                json!({})
            ),
            [letter(me(), agent("a"), Message, "Skip task 5")]
        );
        assert_eq!(
            told(
                "subagent_reply",
                json!({"task_id": "a", "request_id": "q", "message": "The first"}),
                json!({})
            ),
            [letter(me(), agent("a"), Reply, "The first")]
        );
        let task =
            |status: &str| json!({"gentleAgents": {"taskId": "a", "agent": "x", "status": status}});
        let report = "Subagent x (task a, \"Look\") finished.\n\nAll **good**";
        let received =
            |kind: &str, details: Value, text: &str| Letter::received(kind, &details, text);
        assert_eq!(
            received("gentle-agents.result", task("completed"), report),
            Some(known(letter(agent("a"), me(), Result, "All good"), "a"))
        );
        assert_eq!(
            received(
                "gentle-agents.result",
                task("failed"),
                "Subagent x failed: 529"
            ),
            Some(known(
                letter(agent("a"), me(), Failure, "Subagent x failed: 529"),
                "a"
            ))
        );
        let asks = json!({"gentleAgents": {"taskId": "a", "kind": "query", "requestId": "q"}});
        let text = "Subagent x asks:\nTask ID: a\nRequest ID: q\nQuestion: Which one?";
        assert_eq!(
            received("gentle-agents.message", asks, text),
            Some(known(letter(agent("a"), me(), Question, "Which one?"), "q"))
        );
        let says = json!({"gentleAgents": {"taskId": "a", "kind": "notification"}});
        assert_eq!(
            received("gentle-agents.message", says, "Half way"),
            Some(letter(agent("a"), me(), Message, "Half way"))
        );
        let other = |id: &str, name: Option<&str>| End::Other {
            id: id.into(),
            name: name.map(str::to_owned),
        };
        let sent = json!({"gentleAgents": {"messageId": "m", "senderSessionId": "s1",
            "recipientSessionId": "s2", "state": "accepted", "message": "It is yours",
            "recipientLabel": "Engram"}});
        let sent = told(
            "orchestrator_send_message",
            json!({"message": "It is yours"}),
            sent,
        );
        let id = Some("m".to_owned());
        assert_eq!(
            sent,
            [Letter {
                id: id.clone(),
                ..letter(me(), other("s2", Some("Engram")), Message, "It is yours")
            }]
        );
        let got = json!({"gentleAgents": {"correlationId": "m", "senderSessionId": "s1",
            "recipientSessionId": "s2", "message": "It is yours"}});
        assert_eq!(
            received(
                "gentle-agents.orchestrator-message",
                got,
                "Session message from s1"
            ),
            Some(Letter {
                id,
                ..letter(other("s1", None), me(), Message, "It is yours")
            })
        );

        // Claude's own: with no details, it wrote to a subagent of its own.
        let about = json!({"gentleAgents": {"messageId": "m", "recipientSessionId": "s2",
            "recipientLabel": "Engram"}});
        let args = json!({"to": "Engram", "message": "It is yours"});
        assert_eq!(told("SendMessage", args.clone(), about), sent);
        assert!(writes("SendMessage") && told("SendMessage", args, json!({})).is_empty());

        // The one that only reads another session tells it nothing.
        let seen = json!({"gentleAgents": {"senderSessionId": "s1", "receipt": {}}});
        assert!(
            told(
                "orchestrator_consult",
                json!({"recipient_session_id": "s2"}),
                seen
            )
            .is_empty()
        );
        assert!(!writes("orchestrator_consult") && !writes("bash"));
        assert!(told("bash", json!({"command": "ls"}), json!({})).is_empty());
        assert_eq!(received("job-notice", json!({}), "done"), None);
        // Nobody got what wasn't sent.
        let failed = json!({"error": "not running"});
        let args = json!({"task_id": "a", "message": "Go on"});
        assert!(told("subagent_send_message", args.clone(), failed).is_empty());
        let mut none = Launches::default();
        assert!(
            none.ended("t", "subagent_send_message", &args, true, &json!({}), "")
                .is_empty()
        );
        assert!(
            told(
                "orchestrator_send_message",
                json!({"message": "Hi"}),
                json!({"gentleAgents": {"candidates": []}})
            )
            .is_empty()
        );
    }

    /// A subagent is told its task once it is there, whether the call says
    /// which one it is or only ends with it.
    #[test]
    fn a_launch_goes_to_the_subagent_it_launched() {
        let list = |ids: &[&str]| -> Vec<(String, String)> {
            ids.iter()
                .map(|id| (id.to_string(), id[..1].to_string()))
                .collect()
        };
        let run = |agent: &str, task: &str| json!({"agent": agent, "task": task});
        let background = |id: &str| json!({"gentleAgents": {"taskId": id, "status": "running"}});
        let mut launches = Launches::default();
        launches.started("1", "subagent_run", &run("x", "Look"), &list(&["x1"]));
        assert!(launches.listed(&list(&["x1"])).is_empty(), "it was there");
        // Two of the same agent: the call says which.
        launches.started("2", "subagent_run", &run("x", "Write"), &list(&["x1"]));
        let started = launches.ended(
            "2",
            "subagent_run",
            &json!({}),
            false,
            &background("x3"),
            "",
        );
        assert!(
            started.is_empty(),
            "it isn't there yet, and it said nothing"
        );
        let task = |id: &str, text: &str| letter(End::Itself, agent(id), Said::Task, text);
        assert_eq!(
            launches.listed(&list(&["x1", "x3", "x2"])),
            [task("x2", "Look"), task("x3", "Write")]
        );
        assert!(
            launches.listed(&list(&["x1", "x3", "x2"])).is_empty(),
            "once"
        );
        // The first one's call waited for its result.
        let done = json!({"gentleAgents": {"taskId": "x2", "status": "completed"}});
        let done = launches.ended(
            "1",
            "subagent_run",
            &json!({}),
            false,
            &done,
            "Subagent x (task x2, \"L\") finished.\n\nFound it",
        );
        assert_eq!(
            done,
            [known(
                letter(agent("x2"), End::Itself, Said::Result, "Found it"),
                "x2"
            )]
        );
        // Read again it is the same one.
        let again = json!({"gentleAgents": {"taskId": "x2", "status": "completed"}});
        let again = launches.ended(
            "9",
            "subagent_result",
            &json!({}),
            false,
            &again,
            "Found it",
        );
        assert_eq!(again, done);
        // Or for its question.
        let asks = json!({"gentleAgents": {"taskId": "x2", "status": "waiting", "requestId": "q",
                "question": "Which?"}});
        let asks = launches.ended(
            "1",
            "subagent_run",
            &json!({}),
            false,
            &asks,
            "Subagent x is waiting",
        );
        assert_eq!(
            asks,
            [known(
                letter(agent("x2"), End::Itself, Said::Question, "Which?"),
                "q"
            )]
        );
        // One that goes on is a new one of the same agent.
        let on = json!({"task_id": "x2", "prompt": "Go on"});
        launches.started("4", "subagent_continue", &on, &list(&["x2"]));
        assert_eq!(
            launches.listed(&list(&["x2", "y1", "x4"])),
            [task("x4", "Go on")]
        );
        // One that isn't admitted launches nobody.
        launches.started("5", "subagent_run", &run("x", "Break"), &list(&["x2"]));
        let refused = json!({"error": "unknown agent"});
        assert!(
            launches
                .ended("5", "subagent_run", &json!({}), false, &refused, "")
                .is_empty()
        );
        assert!(launches.is_empty() && launches.listed(&list(&["x2", "x9"])).is_empty());
    }

    fn message(from: u32, to: u32, text: &str) -> Message<u32> {
        let party = |key| {
            if key == 0 {
                Party::You
            } else {
                Party::Session(key)
            }
        };
        Message {
            from: party(from),
            to: party(to),
            names: (from.to_string(), to.to_string()),
            said: Said::Message,
            text: text.into(),
        }
    }

    /// The lights at that time: who gets each one, what it says and how many
    /// go with it.
    fn going(traffic: &Traffic<u32>) -> Vec<(String, String, usize)> {
        let lights = traffic.lights().iter();
        lights
            .map(|light| {
                (
                    light.message.names.1.clone(),
                    light.message.text.clone(),
                    light.count,
                )
            })
            .collect()
    }

    /// The notes that are there, or go: over whom, what each says, how many
    /// came together and how many sessions got it.
    fn notes(traffic: &Traffic<u32>, now: u64) -> Vec<(Party<u32>, String, usize, usize)> {
        let notes = traffic.over_cards().into_iter();
        let notes = notes.filter(|note| note.comes_over(now).is_some() && note.goes(now) < 1.);
        let says = |note: &Note<u32>| {
            let text = note.message.text.clone();
            (note.on().clone(), text, note.count, note.told)
        };
        notes.map(says).collect()
    }

    fn over_one(who: u32, text: &str) -> (Party<u32>, String, usize, usize) {
        (Party::Session(who), text.into(), 1, 1)
    }

    fn over_sender(who: u32, text: &str, told: usize) -> (Party<u32>, String, usize, usize) {
        (Party::Session(who), text.into(), 1, told)
    }

    const ALL: fn(&Message<u32>) -> bool = |_| true;

    /// One light at a time on a line and four on the map; what comes meanwhile
    /// on a line goes together after it. The trail of one holds none back.
    #[test]
    fn lights_take_turns() {
        let mut traffic = Traffic::default();
        for text in ["one", "two", "three"] {
            traffic.tell(message(1, 2, text), None, true, 0);
        }
        // The way back is the same line.
        traffic.tell(message(2, 1, "back"), None, true, 0);
        traffic.step(0, ALL);
        assert_eq!(traffic.next(0), Some(920), "the turn of the next one");
        let line = |to: &str, text: &str, count| (to.to_owned(), text.to_owned(), count);
        assert_eq!(going(&traffic), [line("2", "one", 1)]);
        assert_eq!(traffic.latest.as_ref().unwrap().text, "back");
        let light = traffic.lights()[0].clone();
        assert_eq!((light.travelled(350), light.shine(699, 1.)), (0.5, None));
        assert_eq!((light.travelled(700), light.shine(700, 1.)), (1., Some(1.)));
        assert_eq!(
            (light.shine(810, 1.), light.shine(920, 1.)),
            (Some(0.5), None)
        );
        traffic.step(919, ALL);
        assert_eq!(going(&traffic).len(), 1);
        traffic.step(920, ALL);
        assert_eq!(
            going(&traffic),
            [line("2", "one", 1), line("2", "three", 2)],
            "the trail of the first one is still there"
        );
        assert_eq!(notes(&traffic, 1619), [over_one(2, "one")]);
        traffic.step(1620, ALL);
        let three = (Party::Session(2), "three".to_owned(), 2, 1);
        assert_eq!(notes(&traffic, 1620), std::slice::from_ref(&three));
        traffic.step(1840, ALL);
        assert_eq!(going(&traffic).last(), Some(&line("1", "back", 1)));
        assert_eq!(notes(&traffic, 1840 + TRAVEL), [three, over_one(1, "back")]);

        let mut traffic = Traffic::default();
        for from in 1..=6 {
            traffic.tell(message(from, 10 + from, "all"), None, true, 9000);
        }
        traffic.step(9000, ALL);
        assert_eq!(going(&traffic).len(), 4);
        traffic.step(9920, ALL);
        assert_eq!(going(&traffic).len(), 6);
    }

    /// Once no subagent is on the map, what was told to one or by one neither
    /// moves nor waits; the last message stays, and so do the other lights.
    #[test]
    fn without_subagents_none_of_their_lights_wait() {
        let of = |text: &str| Message {
            to: Party::Subagent(1, "a".into()),
            ..message(1, 1, text)
        };
        let back = |text: &str| Message {
            from: Party::Subagent(1, "b".into()),
            ..message(1, 1, text)
        };
        let mut traffic = Traffic::default();
        for told in [of("goes"), of("waits"), back("ends")] {
            traffic.tell(told, None, true, 0);
        }
        traffic.step(0, ALL);
        assert_eq!(going(&traffic).len(), 2);
        traffic.without_subagents();
        assert!(going(&traffic).is_empty() && traffic.over_cards().is_empty());
        assert_eq!(traffic.latest.as_ref().unwrap().text, "ends");
        assert_eq!(
            (traffic.moves(ARRIVAL), traffic.next(ARRIVAL)),
            (false, None)
        );

        traffic.tell(message(1, 2, "one"), None, true, 1000);
        traffic.step(1000, ALL);
        traffic.without_subagents();
        assert_eq!(going(&traffic), [("2".to_owned(), "one".to_owned(), 1)]);
        assert_eq!(traffic.over_cards().len(), 1);
    }

    /// S6: a light comes out of the first card and goes into the other little
    /// by little, and who gets it shines as it crosses its edge.
    #[test]
    fn a_light_has_soft_ends() {
        let card = |left: f32| Place {
            left,
            top: 100.,
            width: 200.,
            height: 100.,
        };
        let cards = [card(0.), card(400.)];
        let seen = |x: f32| seen_at((x, 150.), &cards);
        assert_eq!((seen(100.), seen(500.)), (0., 0.), "in their middle");
        assert_eq!((seen(200.), seen(300.), seen(400.)), (1., 1., 1.));
        assert_eq!((seen(178.), seen(422.)), (0.5, 0.5));
        assert!(seen(190.) > seen(180.) && seen(180.) > seen(170.));
        // What isn't a card has no ends to come out of.
        assert_eq!(seen_at((100., 150.), &[]), 1.);

        let way: Vec<At> = (0..=40).map(|n| (100. + 10. * n as f32, 150.)).collect();
        assert!((enters(&way, &cards[1]) - 0.75).abs() < 0.001);
        assert_eq!(enters(&way[..20], &cards[1]), 1., "it never goes in");
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "one"), None, true, 0);
        traffic.step(0, ALL);
        let light = &traffic.lights()[0];
        let crosses = (0..TRAVEL).find(|now| light.went(*now) >= 0.75).unwrap();
        assert_eq!(light.shine(crosses - 2, 0.75), None);
        assert!(light.shine(crosses + 1, 0.75).unwrap() > 0.98);
        assert_eq!(light.shine(crosses + 1, 1.), None);
        assert_eq!(light.shine(crosses + ARRIVAL + 1, 0.75), None);
    }

    /// S6: its trail is as long as it went, stays whole, and then clears from
    /// who wrote to who got it. It asks for frames only then.
    #[test]
    fn a_trail_stays_and_clears() {
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "one"), None, true, 0);
        traffic.step(0, ALL);
        let light = traffic.lights()[0].clone();
        assert_eq!((light.trail(350, 0.4), light.trail(350, 0.6)), (1., 0.));
        let clears = TRAVEL + LINGERS;
        for on in [0., 0.5, 1.] {
            assert_eq!(light.trail(TRAVEL, on), 1.);
            assert_eq!(light.trail(clears, on), 1.);
            assert!(light.trail(clears + CLEARS, on) < 0.001);
        }
        let half = [0., 0.35, 0.5, 0.65, 1.].map(|on| light.trail(clears + CLEARS / 2, on));
        assert!(half.is_sorted() && half[0] == 0. && half[4] == 1.);
        assert!(0. < half[2] && half[2] < 1., "a soft edge: {half:?}");

        let still = TRAVEL + ARRIVAL;
        assert!(traffic.moves(still - 1) && !traffic.moves(still));
        assert_eq!(traffic.next(still), Some(clears - still));
        assert!(!traffic.moves(clears - 1) && traffic.moves(clears));
        traffic.step(clears + CLEARS - 1, ALL);
        assert!(traffic.moves(clears + CLEARS - 1));
        traffic.step(clears + CLEARS, ALL);
        assert!(traffic.lights().is_empty() && !traffic.moves(clears + CLEARS));

        // A subagent has its own line.
        let mut told = message(1, 2, "task");
        told.to = Party::Subagent(1, "a".into());
        traffic.tell(told, None, true, 9000);
        traffic.step(9000, ALL);
        assert_eq!(traffic.lights()[0].trail(9000 + TRAVEL, 0.), 0.);
        assert!(!traffic.moves(9000 + clears));
    }

    /// S7, S42: a note comes in as its light arrives, is read all its time,
    /// and goes. The next one for the same takes its place as it is.
    #[test]
    fn a_note_comes_in_is_read_and_goes() {
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "one"), None, true, 0);
        traffic.step(0, ALL);
        let one = traffic.over_cards()[0].clone();
        assert_eq!((one.comes(TRAVEL - 1), one.comes(TRAVEL)), (None, Some(0.)));
        let (half, read) = (ARRIVAL / 2, TRAVEL + STAYS);
        assert_eq!(one.comes(TRAVEL + half), Some(0.5));
        assert_eq!((one.goes(read), one.goes(read + half)), (0., 0.5));
        assert!(!traffic.moves(read - 1) && traffic.moves(read));

        // Another one leaves just before that one was read.
        traffic.tell(message(3, 2, "two"), None, true, read - 10);
        traffic.step(read - 10, ALL);
        let arrives = read - 10 + TRAVEL;
        traffic.step(arrives - 1, ALL);
        assert_eq!(notes(&traffic, arrives - 1), [over_one(2, "one")]);
        assert_eq!(traffic.over_cards()[0].goes(arrives - 1), 0.);
        // The frame may come later.
        traffic.step(arrives + 30, ALL);
        assert_eq!(notes(&traffic, arrives + 30), [over_one(2, "two")]);
        let two = traffic.over_cards()[0];
        assert_eq!((two.comes_over(arrives), two.goes(arrives)), (Some(1.), 0.));
        let leaves = arrives + STAYS;
        assert_eq!(two.goes(leaves), 0., "read all its time");

        // One that is already going goes, and the next comes in anew.
        let late = leaves + 10;
        traffic.tell(message(3, 2, "three"), None, true, late);
        traffic.step(late, ALL);
        assert!(traffic.over_cards()[0].goes(late + half) > 0.5);
        traffic.step(late + TRAVEL, ALL);
        assert_eq!(traffic.over_cards()[0].comes(late + TRAVEL), Some(0.));
        traffic.step(late + TRAVEL + STAYS + ARRIVAL, ALL);
        assert_eq!(
            (traffic.over_cards().len(), traffic.next(99_999)),
            (0, None)
        );
    }

    /// S7: with the pointer on it a note stays, and nothing waits for it to
    /// go; once the pointer leaves it goes if it was read.
    #[test]
    fn a_note_stays_under_the_pointer() {
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "one"), None, true, 0);
        traffic.step(0, ALL);
        let (read, one) = (TRAVEL + STAYS, traffic.over_cards()[0].id);
        traffic.hold(Some(one), read - 100);
        traffic.step(read + 9000, ALL);
        assert_eq!(notes(&traffic, read + 9000), [over_one(2, "one")]);
        assert!(!traffic.moves(read + 9000));
        assert_eq!(traffic.next(read + 9000), None);
        traffic.hold(None, read + 9000);
        assert_eq!(traffic.over_cards()[0].goes(read + 9000), 0.);
        assert!(traffic.moves(read + 9000));
        traffic.step(read + 9000 + ARRIVAL, ALL);
        assert!(traffic.over_cards().is_empty());

        // Held only for a while, it has the rest of its time.
        traffic.tell(message(1, 2, "two"), None, true, 50_000);
        traffic.step(50_000, ALL);
        let two = traffic.over_cards()[0].id;
        traffic.hold(Some(two), 52_000);
        traffic.hold(None, 53_000);
        traffic.step(55_000, ALL);
        assert_eq!(traffic.next(55_000), Some(50_000 + read - 55_000));
        // One that already goes isn't brought back.
        traffic.hold(Some(two), 50_000 + read + 10);
        assert!(traffic.over_cards()[0].goes(50_000 + read + 110) > 0.);
    }

    /// S8: what one session writes to several is one notice: every light
    /// leaves as it is sent, past the limit of four, and a single note says
    /// it, over who wrote.
    #[test]
    fn a_notice_to_many_leaves_together() {
        let mut traffic = Traffic::default();
        // Four others are on their way.
        for from in 11..=14 {
            traffic.tell(message(from, 10 + from, "other"), None, true, 0);
        }
        traffic.step(0, ALL);
        for to in 2..=7 {
            traffic.tell(message(1, to, "Main is green"), None, true, 10);
        }
        traffic.step(10, ALL);
        assert_eq!(traffic.lights().len(), 4 + 6);
        assert!(traffic.lights().iter().all(|light| light.moves(10)));
        assert_eq!(notes(&traffic, 10), [over_sender(1, "Main is green", 6)]);
        let arrived = 10 + TRAVEL;
        traffic.step(arrived, ALL);
        let over = notes(&traffic, arrived);
        let over: Vec<_> = over.into_iter().map(|note| note.0).collect();
        let others = [1, 21, 22, 23, 24].map(Party::Session);
        assert!(others.iter().all(|who| over.contains(who)));
        assert_eq!(over.len(), others.len(), "who gets it only shines");

        // Nor do they take the turn of the others.
        let mut traffic = Traffic::default();
        for to in 2..=7 {
            traffic.tell(message(1, to, "all"), None, true, 0);
        }
        traffic.tell(message(8, 9, "other"), None, true, 0);
        traffic.step(0, ALL);
        assert_eq!(traffic.lights().len(), 7);
    }

    /// What answers the last message of the other one is a reply, and what
    /// comes after it isn't.
    #[test]
    fn who_writes_back_replies() {
        let mut traffic = Traffic::default();
        let mut said = |from, to| {
            traffic.tell(message(from, to, "text"), None, true, 0);
            traffic.latest.as_ref().unwrap().said
        };
        assert_eq!(said(1, 2), Said::Message);
        assert_eq!(said(1, 2), Said::Message);
        assert_eq!(said(3, 1), Said::Message);
        assert_eq!(said(2, 1), Said::Reply);
        assert_eq!(said(2, 1), Said::Reply);
        assert_eq!(said(1, 2), Said::Message);
    }

    /// Also of a notice to more than the ones that stay tied.
    #[test]
    fn all_who_got_a_notice_reply() {
        let mut traffic = Traffic::default();
        for to in 2..=9 {
            traffic.tell(message(1, to, "all"), None, true, 0);
        }
        traffic.step(0, ALL);
        let read = TRAVEL + STAYS;
        traffic.step(read, ALL);
        assert_eq!(traffic.last_pairs().count(), PAIRS);
        for from in 2..=9 {
            traffic.tell(message(from, 1, "On it"), None, true, read);
            let said = traffic.latest.as_ref().unwrap().said;
            assert_eq!(said, Said::Reply, "{from}");
        }
    }

    /// S8: a notice grows as it is sent, seconds apart. The note of the first
    /// one is over who got it, and with the second goes over who wrote.
    #[test]
    fn a_notice_grows_as_it_is_sent() {
        let mut traffic = Traffic::default();
        let mut now = 0;
        for (sent, to) in (2..=7).enumerate() {
            traffic.tell(message(1, to, "all"), None, true, now);
            traffic.step(now, ALL);
            assert!(traffic.lights().last().unwrap().travelled(now) == 0.);
            now += TRAVEL + ARRIVAL;
            traffic.step(now, ALL);
            let says = match sent {
                0 => over_one(2, "all"),
                _ => over_sender(1, "all", sent + 1),
            };
            assert_eq!(notes(&traffic, now), [says]);
            now += 4000;
        }
        // The same one again is no other session, and goes after.
        traffic.tell(message(1, 7, "more"), None, true, now);
        traffic.step(now, ALL);
        assert_eq!(notes(&traffic, now), [over_sender(1, "more", 6)]);
        // It stays from the last one, and then what comes is another notice.
        let read = now + TRAVEL + STAYS;
        assert_eq!(traffic.over_cards()[0].goes(read), 0.);
        traffic.step(read + ARRIVAL, ALL);
        assert!(traffic.over_cards().is_empty());
        now = read + ARRIVAL;
        traffic.tell(message(1, 3, "new"), None, true, now);
        traffic.step(now, ALL);
        assert_eq!(notes(&traffic, now + TRAVEL), [over_one(3, "new")]);

        // The first one hadn't arrived: it has no note of its own.
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "all"), None, true, 0);
        traffic.step(0, ALL);
        traffic.tell(message(1, 3, "all"), None, true, 300);
        traffic.step(300, ALL);
        traffic.step(TRAVEL, ALL);
        assert_eq!(notes(&traffic, TRAVEL), [over_sender(1, "all", 2)]);
    }

    /// S8: a message of the user begins another notice of the session as its
    /// conversation has it, not as it is sent.
    #[test]
    fn a_turn_begins_another_notice() {
        for (enters, told) in [(true, 1), (false, 2)] {
            let mut traffic = Traffic::default();
            traffic.tell(message(1, 2, "one"), None, true, 0);
            traffic.step(0, ALL);
            traffic.tell(message(0, 1, "go on"), None, true, 1000);
            if enters {
                traffic.turn(&Party::Session(1), 1000);
            }
            traffic.tell(message(1, 3, "two"), None, true, 1000);
            traffic.step(1000, ALL);
            let two = traffic
                .over_cards()
                .into_iter()
                .find(|note| note.message.text == "two");
            assert_eq!(two.unwrap().told, told, "{enters}");
        }
    }

    /// What answers one is no part of what is told to others, before or after
    /// it, unless it says the same to all.
    #[test]
    fn an_answer_is_apart_from_what_others_are_told() {
        let told = |sent: &[(u32, &str)]| {
            let mut traffic = Traffic::default();
            traffic.tell(message(2, 1, "ready?"), None, true, 0);
            traffic.tell(message(5, 1, "ready?"), None, true, 0);
            traffic.step(0, ALL);
            for (ix, (to, text)) in sent.iter().enumerate() {
                let now = 1000 + 100 * ix as u64;
                traffic.tell(message(1, *to, text), None, true, now);
                traffic.step(now, ALL);
            }
            let from_it = |note: &&Note<u32>| note.message.from == Party::Session(1);
            let listed = traffic.listed().into_iter().filter(from_it);
            let listed = listed.map(|note| (note.message.text.clone(), note.told));
            let mut listed: Vec<_> = listed.collect();
            listed.sort();
            listed
        };
        let apart = [("hi".to_owned(), 1), ("yes".to_owned(), 1)];
        assert_eq!(told(&[(3, "hi"), (2, "yes")]), apart);
        assert_eq!(told(&[(2, "yes"), (3, "hi")]), apart);
        // The same answer to two, and then what two others are told.
        let twice = [("hi".to_owned(), 2), ("yes".to_owned(), 2)];
        assert_eq!(told(&[(2, "yes"), (5, "yes"), (3, "hi"), (4, "hi")]), twice);
        let all = [("all".to_owned(), 3)];
        assert_eq!(told(&[(3, "all"), (2, "all"), (4, "all")]), all);
        assert_eq!(told(&[(2, "all"), (3, "all"), (4, "all")]), all);
    }

    /// The notice of the turn before keeps its note in the list.
    #[test]
    fn a_turn_leaves_the_notice_before_as_it_is() {
        let mut traffic = Traffic::default();
        let mut tell = |from, to, text, now| {
            traffic.tell(message(from, to, text), None, true, now);
            traffic.step(now, ALL);
        };
        tell(1, 2, "one", 0);
        tell(1, 3, "one", 0);
        traffic.turn(&Party::Session(1), 1000);
        for to in [2, 5] {
            traffic.tell(message(1, to, "two"), None, true, 1100);
            traffic.step(1100, ALL);
        }
        let listed = traffic.listed().into_iter();
        let listed = listed.filter(|note| note.told > 1);
        let listed: Vec<_> = listed
            .map(|note| (&*note.message.text, note.told))
            .collect();
        assert_eq!(listed, [("two", 2), ("one", 2)]);
    }

    /// S8: each answer has its own note, over who sent the notice, and takes
    /// the place of the one there. The notice goes on if it is still sent.
    #[test]
    fn an_answer_takes_the_place_of_the_notice() {
        let mut traffic = Traffic::default();
        for to in 2..=4 {
            traffic.tell(message(1, to, "all"), None, true, 0);
        }
        traffic.step(0, ALL);
        let mut now = 2000;
        let mut there = over_sender(1, "all", 3);
        for from in 2..=3 {
            traffic.tell(message(from, 1, &format!("I am {from}")), None, true, now);
            traffic.step(now, ALL);
            now += TRAVEL;
            traffic.step(now - 1, ALL);
            assert_eq!(notes(&traffic, now - 1), [there]);
            traffic.step(now, ALL);
            there = over_one(1, &format!("I am {from}"));
            assert_eq!(notes(&traffic, now), std::slice::from_ref(&there));
            let note = traffic.over_cards().pop().unwrap();
            assert_eq!(note.comes_over(now), Some(1.), "it doesn't blink");
            now += 1000;
        }
        traffic.tell(message(1, 5, "all"), None, true, now);
        traffic.step(now, ALL);
        assert_eq!(notes(&traffic, now), [over_sender(1, "all", 4)]);
        // One on its way as the notice grows comes after it.
        traffic.tell(message(4, 1, "I am 4"), None, true, now + 1000);
        traffic.step(now + 1000, ALL);
        traffic.tell(message(1, 6, "all"), None, true, now + 1100);
        traffic.step(now + 1100, ALL);
        assert_eq!(notes(&traffic, now + 1100), [over_sender(1, "all", 5)]);
        traffic.step(now + 1000 + TRAVEL, ALL);
        let answer = [over_one(1, "I am 4")];
        assert_eq!(notes(&traffic, now + 1000 + TRAVEL), answer);
    }

    /// What the list has at that time, the newest first: what each note says
    /// and how many sessions got it.
    fn listed(traffic: &Traffic<u32>, now: u64) -> Vec<(String, usize)> {
        let notes = traffic.listed().into_iter();
        let notes = notes.filter(|note| note.comes(now).is_some() && note.goes(now) < 1.);
        let notes = notes.map(|note| (note.message.text.clone(), note.told));
        notes.collect()
    }

    /// S10: a list has them all, the newest first, each for its own time: an
    /// answer takes nobody's place. The notice is the note of its first one,
    /// which counts them where it is.
    #[test]
    fn a_list_has_every_note() {
        let mut traffic = Traffic::default();
        let says = |notes: &[(&str, usize)]| -> Vec<(String, usize)> {
            let notes = notes.iter();
            notes
                .map(|(text, told)| (text.to_string(), *told))
                .collect()
        };
        traffic.tell(message(1, 2, "all"), None, true, 0);
        traffic.step(0, ALL);
        let first = traffic.listed()[0].id;
        traffic.step(1000, ALL);
        assert_eq!(listed(&traffic, 1000), says(&[("all", 1)]));
        traffic.tell(message(1, 3, "all"), None, true, 1000);
        traffic.step(1000, ALL);
        assert_eq!(listed(&traffic, 1000), says(&[("all", 2)]));
        let note = traffic.listed()[0];
        assert_eq!((note.id, note.comes(1000)), (first, Some(1.)), "the same");
        assert_eq!(note.comes_over(1000), Some(0.), "over who wrote it is new");

        for (from, now) in [(2, 1500), (3, 2000)] {
            traffic.tell(message(from, 1, &format!("I am {from}")), None, true, now);
            traffic.step(now, ALL);
        }
        traffic.step(2700, ALL);
        let all = [("I am 3", 1), ("I am 2", 1), ("all", 2)];
        assert_eq!(listed(&traffic, 2700), says(&all));
        assert_eq!(notes(&traffic, 2700), [over_one(1, "I am 3")]);
        let answer = traffic.listed()[0];
        assert_eq!(answer.comes(2700), Some(0.), "it comes in too");
        assert_eq!(answer.comes_over(2700), Some(1.));
        // It grows where it is, and over the cards it is what is said now.
        traffic.tell(message(1, 4, "all"), None, true, 3000);
        traffic.step(3000, ALL);
        let all = [("I am 3", 1), ("I am 2", 1), ("all", 3)];
        assert_eq!(listed(&traffic, 3000), says(&all));
        assert_eq!(notes(&traffic, 3000), [over_sender(1, "all", 3)]);
        assert_eq!(
            traffic.over_cards().last().unwrap().comes_over(3000),
            Some(1.)
        );

        // Each goes in its time.
        let read = 1500 + TRAVEL + STAYS;
        traffic.step(read + ARRIVAL, ALL);
        let left = [("I am 3", 1), ("all", 3)];
        assert_eq!(listed(&traffic, read + ARRIVAL), says(&left));
        traffic.step(2000 + TRAVEL + STAYS + ARRIVAL, ALL);
        let now = 2000 + TRAVEL + STAYS + ARRIVAL;
        assert_eq!(listed(&traffic, now), says(&[("all", 3)]));
        traffic.step(3000 + TRAVEL + STAYS + ARRIVAL, ALL);
        assert!(traffic.listed().is_empty() && traffic.over_cards().is_empty());
    }

    /// S10: as they go to another place, the ones that were read there aren't
    /// said again; one on its way is.
    #[test]
    fn what_was_there_is_not_said_again() {
        let mut traffic = Traffic::default();
        for to in [2, 3] {
            traffic.tell(message(1, to, "all"), None, true, 0);
        }
        traffic.step(0, ALL);
        traffic.tell(message(5, 6, "other"), None, true, 1000);
        traffic.step(1000, ALL);
        traffic.quiet(1100);
        assert_eq!(notes(&traffic, 1100), []);
        assert_eq!(notes(&traffic, 1000 + TRAVEL), [over_one(6, "other")]);
        // The notice goes on, and counts them all.
        traffic.tell(message(1, 4, "all"), None, true, 2000);
        traffic.step(2000, ALL);
        assert!(notes(&traffic, 2000).contains(&over_sender(1, "all", 3)));
    }

    /// S10: the newest ones there is room for, and always one. What leaves for
    /// another goes as that one comes, and comes back as one goes.
    #[test]
    fn a_list_has_the_ones_that_fit() {
        let there = (40., 1., 0.);
        assert_eq!(shares(&[there; 3], 120.), [1., 1., 1.]);
        assert_eq!(shares(&[there; 3], 119.), [1., 1., 0.]);
        assert_eq!(shares(&[(90., 1., 0.), there], 60.), [1., 0.]);
        assert_eq!(shares(&[there], -20.), [1.]);
        // An older one that would fit doesn't jump over one that doesn't.
        assert_eq!(shares(&[there, (90., 1., 0.), there], 90.), [1., 0., 0.]);
        assert_eq!(
            shares(&[(40., 0.25, 0.), there, there], 100.),
            [1., 1., 0.75]
        );
        assert_eq!(
            shares(&[(40., 1., 0.25), there, there], 100.),
            [1., 1., 0.25]
        );
        assert!(shares(&[], 100.).is_empty());
    }

    /// What answers in halves is a reply too, and with both it is one message.
    #[test]
    fn an_answer_of_another_machine_is_one_message() {
        let mut traffic = Traffic::default();
        let machine = || Party::Machine("box".into());
        let mut sent = message(1, 7, "question");
        (sent.to, sent.names.1) = (machine(), "there".into());
        traffic.tell_end(sent, Some("q".into()), true, 0);
        let mut ends = [message(7, 1, "answer"), message(7, 1, "answer")];
        (ends[0].to, ends[1].from) = (machine(), machine());
        (ends[0].names.1, ends[1].names.0) = ("here".into(), "there".into());
        let [wrote, got] = ends;
        traffic.tell_end(got, Some("a".into()), true, 1000);
        traffic.tell_end(wrote, Some("a".into()), true, 1010);
        let between = traffic.between.iter();
        let between: Vec<_> = between.map(|tie| tie.message.names.0.as_str()).collect();
        assert_eq!(between, ["7"], "only the exact one");
    }

    /// Once both ends say who wrote it, all that shows it says it is a reply:
    /// a light on its way or still waiting, its note and its line.
    #[test]
    fn an_answer_of_another_machine_is_a_reply_everywhere() {
        for leaves in [true, false] {
            let mut traffic = Traffic::default();
            traffic.tell(message(1, 7, "question"), None, false, 0);
            let mut got = message(7, 1, "answer");
            (got.from, got.names.0) = (Party::Machine("box".into()), "there".into());
            let mut wrote = message(7, 1, "answer");
            (wrote.to, wrote.names.1) = (Party::Machine("box".into()), "here".into());
            traffic.tell_end(got, Some("a".into()), true, 1000);
            traffic.step(1000, |_| leaves);
            traffic.tell_end(wrote, Some("a".into()), true, 1010);
            let shown = || traffic.lights.iter().chain(&traffic.waiting);
            let lights: Vec<_> = shown().map(|light| light.message.said).collect();
            assert_eq!(lights, [Said::Reply], "on its way: {leaves}");
            let mut notes = traffic.over_cards().into_iter();
            assert!(notes.all(|note| note.message.said == Said::Reply));
            assert_eq!(traffic.over_cards().len(), usize::from(leaves));
            assert_eq!(traffic.between[0].message.said, Said::Reply);
            if leaves {
                let from = &traffic.lights()[0].message.from;
                assert_eq!(*from, Party::Machine("box".into()), "it goes on its way");
            }
        }
    }

    /// S8: the sessions of another machine count once each, whichever end
    /// tells it first, and so does an `ssh` to a box.
    #[test]
    fn a_notice_to_another_machine_counts_each_one_once() {
        let ends = |to: u32| {
            let mut ends = [message(1, to, "all"), message(1, to, "all")];
            let machine = || Party::Machine("box".into());
            (ends[0].to, ends[1].from) = (machine(), machine());
            (ends[0].names.1, ends[1].names.0) = (format!("{to} · box"), "here".into());
            ends
        };
        for sender_first in [
            [true; 3],
            [false; 3],
            [true, true, false],
            [false, true, true],
        ] {
            let mut traffic = Traffic::default();
            let mut now = 0;
            for (n, to) in [7, 8, 7].into_iter().enumerate() {
                let mut ends = ends(to);
                if !sender_first[n] {
                    ends.reverse();
                }
                for end in ends {
                    traffic.tell_end(end, Some(format!("{n}")), true, now);
                    traffic.step(now, ALL);
                }
                assert_eq!(traffic.lights().len(), 1, "it is lit once");
                now += 4000;
                traffic.step(now, ALL);
                let told: Vec<_> = traffic
                    .over_cards()
                    .into_iter()
                    .map(|note| note.told)
                    .collect();
                assert_eq!(told, [[1, 2, 2][n]], "{sender_first:?} {n}");
            }
            assert_eq!(*traffic.over_cards()[0].on(), Party::Session(1));
            let mut ssh = message(1, 0, "ssh bee");
            (ssh.to, ssh.names.1) = (Party::Machine("bee".into()), "bee".into());
            traffic.tell(ssh, None, true, now);
            assert_eq!(notes(&traffic, now), [over_sender(1, "ssh bee", 3)]);
        }
    }

    /// S42, S2: an arrow grows, from when its session was chosen if that was
    /// later, stays as it is when the same one writes again and goes as the one
    /// back comes; so does the last message.
    #[test]
    fn an_arrow_comes_in_and_goes() {
        let mut traffic = Traffic::default();
        let half = ARRIVAL / 2;
        let one = Party::Session(1);
        let grown = |traffic: &Traffic<u32>, chosen, now| {
            let arrows = traffic.exchange(&Party::Session(1));
            arrows[0].grown(&Party::Session(1), chosen, now)
        };
        traffic.tell(message(1, 2, "one"), None, false, 1000);
        assert_eq!(grown(&traffic, 0, 1000 + GROWS / 2), 0.5);
        assert_eq!(grown(&traffic, 0, 1000 + GROWS), 1.);
        let chosen = 1100;
        assert_eq!(grown(&traffic, chosen, chosen + GROWS / 2), 0.5);
        assert_eq!(traffic.told(1000 + half), (None, 0.5));
        traffic.tell(message(1, 2, "two"), None, false, 2000);
        assert_eq!(grown(&traffic, 0, 2000), 1.);
        assert!(traffic.gone.is_empty());
        assert_eq!(traffic.told(2000), (Some(&message(1, 2, "one")), 0.));
        assert!(traffic.moves(2000) && !traffic.moves(2000 + ARRIVAL));
        traffic.tell(message(2, 1, "back"), None, false, 3000);
        assert_eq!(grown(&traffic, 0, 3000), 0.);
        let leaves = traffic.leaves(&one, 3000 + half);
        assert_eq!((&*leaves[0].0.message.text, leaves[0].1), ("two", 0.5));
        assert!(traffic.leaves(&one, 3000 + ARRIVAL).is_empty());
        traffic.step(3000 + ARRIVAL, |_| true);
        assert!(traffic.gone.is_empty() && traffic.between.len() == 1);
    }

    /// What the arrows of a session say, and what the ones that go away do.
    fn arrows(traffic: &Traffic<u32>, of: u32) -> Vec<&str> {
        let ties = traffic.exchange(&Party::Session(of)).into_iter();
        ties.map(|tie| &*tie.message.text).collect()
    }

    fn leaving(traffic: &Traffic<u32>, of: u32, now: u64) -> Vec<&str> {
        let ties = traffic.leaves(&Party::Session(of), now).into_iter();
        ties.map(|(tie, _)| &*tie.message.text).collect()
    }

    /// S3: what somebody writes to a session begins another exchange of it, and
    /// only that one has arrows. The other end keeps its own.
    #[test]
    fn only_the_last_exchange_has_arrows() {
        let mut traffic = Traffic::default();
        let mut now = 0;
        let mut tell = |traffic: &mut Traffic<u32>, from, to, text: &str| {
            now += 1000;
            traffic.tell(message(from, to, text), None, false, now);
        };
        tell(&mut traffic, 1, 2, "to 2");
        tell(&mut traffic, 1, 3, "to 3");
        assert_eq!(arrows(&traffic, 1), ["to 2", "to 3"]);
        tell(&mut traffic, 0, 1, "and that one");
        assert_eq!(arrows(&traffic, 1).len(), 2, "it doesn't have it yet");
        traffic.turn(&Party::Session(1), 3000);
        assert!(arrows(&traffic, 1).is_empty());
        assert_eq!(leaving(&traffic, 1, 3100), ["to 2", "to 3"]);
        assert!(leaving(&traffic, 1, 3000 + ARRIVAL).is_empty());
        tell(&mut traffic, 1, 4, "to 4");
        assert_eq!(arrows(&traffic, 1), ["to 4"]);
        assert_eq!(arrows(&traffic, 2), ["to 2"], "it is still its last one");
        assert_eq!(arrows(&traffic, 3), ["to 3"]);

        // One that wrote to it, and then another one.
        tell(&mut traffic, 5, 6, "from 5");
        tell(&mut traffic, 7, 6, "from 7");
        assert_eq!(arrows(&traffic, 6), ["from 7"]);
        assert_eq!(arrows(&traffic, 5), ["from 5"]);

        // Again the same way, in another exchange: for who wrote it comes anew.
        traffic.turn(&Party::Session(1), 7000);
        tell(&mut traffic, 1, 2, "to 2 again");
        let of = |of| {
            let of = Party::Session(of);
            traffic.exchange(&of)[0].grown(&of, 0, 7000)
        };
        assert_eq!(traffic.between.last().unwrap().since.0, 7000);
        assert_eq!((of(1), of(2)), (0., 1.));
    }

    /// S3: the answers go on with the exchange, also the user's to a question.
    #[test]
    fn answers_begin_no_exchange() {
        let mut traffic = Traffic::default();
        for to in 2..=6 {
            traffic.tell(message(1, to, "all"), None, false, 0);
        }
        for from in 2..=6 {
            traffic.tell(message(from, 1, &from.to_string()), None, false, 1000);
        }
        assert_eq!(arrows(&traffic, 1), ["2", "3", "4", "5", "6"]);
        let mut answer = message(0, 1, "yes");
        answer.said = Said::Reply;
        traffic.tell(answer, None, false, 2000);
        assert_eq!(arrows(&traffic, 1).len(), 5);
        // A subagent is no other session.
        let mut asks = message(1, 1, "which?");
        (asks.from, asks.said) = (Party::Subagent(1, "a".into()), Said::Message);
        traffic.tell(asks, None, false, 2000);
        assert_eq!(arrows(&traffic, 1).len(), 5);
    }

    /// S3: what the user writes in the session's own tab begins another
    /// exchange and another notice, and nothing on the map says it.
    #[test]
    fn a_turn_elsewhere_begins_another_exchange() {
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "one"), None, true, 0);
        traffic.step(0, ALL);
        traffic.turn(&Party::Session(1), 1000);
        assert_eq!(traffic.latest.as_ref().unwrap().text, "one");
        assert_eq!((traffic.lights().len(), traffic.listed().len()), (1, 1));
        assert!(arrows(&traffic, 1).is_empty());
        assert_eq!(arrows(&traffic, 2), ["one"]);
        traffic.tell(message(1, 3, "one"), None, true, 1000);
        traffic.step(1000, ALL);
        assert_eq!(arrows(&traffic, 1), ["one"]);
        let listed = traffic.listed().into_iter().map(|note| note.told);
        assert_eq!(listed.collect::<Vec<_>>(), [1, 1], "two notices");
    }

    /// S3: both halves of a message between two machines are one, which begins
    /// an exchange once, or none when it turns out to be an answer.
    #[test]
    fn two_halves_begin_one_exchange() {
        let ends = |from: u32, to: u32, text: &str| {
            let mut ends = [message(from, to, text), message(from, to, text)];
            let machine = |name: &str| Party::Machine(name.into());
            (ends[0].to, ends[1].from) = (machine("there"), machine("here"));
            ends
        };
        let id = |id: &str| Some(id.to_owned());
        for sender_first in [true, false] {
            let mut traffic = Traffic::default();
            traffic.tell(message(1, 5, "before"), None, false, 0);
            traffic.tell(message(7, 8, "before"), None, false, 0);
            let mut order = ends(1, 7, "new");
            if !sender_first {
                order.reverse();
            }
            let [first, second] = order;
            traffic.tell_end(first, id("m"), false, 1000);
            // Between them each one goes on, and the user writes to who wrote it
            // before it is known that it did.
            if !sender_first {
                assert_eq!(arrows(&traffic, 7), ["new"], "it may be all there is");
                traffic.tell(message(7, 8, "after"), None, false, 1010);
                traffic.turn(&Party::Session(1), 1010);
            }
            traffic.tell_end(second, id("m"), false, 1020);
            match sender_first {
                true => assert_eq!(arrows(&traffic, 1), ["before", "new"]),
                false => assert_eq!(arrows(&traffic, 1), ["new"]),
            }
            let told: &[&str] = if sender_first {
                &["new"]
            } else {
                &["after", "new"]
            };
            assert_eq!(arrows(&traffic, 7), told, "{sender_first}");

            // The answer of 7: 1 goes on.
            traffic.tell(message(1, 6, "too"), None, false, 2000);
            let had = arrows(&traffic, 1).len();
            let mut order = ends(7, 1, "answer");
            if !sender_first {
                order.reverse();
            }
            let [first, second] = order;
            traffic.tell_end(first, id("a"), false, 3000);
            traffic.tell_end(second, id("a"), false, 3010);
            assert_eq!(arrows(&traffic, 1).len(), had, "{sender_first}");
            assert!(arrows(&traffic, 1).contains(&"answer"));
        }
    }

    /// S3: two that turn out to be answers, told in halves one within the other,
    /// leave the exchange as it was, whichever is known first.
    #[test]
    fn halves_of_answers_leave_the_exchange_as_it_was() {
        for order in [[2, 3], [3, 2]] {
            let mut traffic = Traffic::default();
            traffic.turn(&Party::Session(1), 0);
            for to in [4, 2, 3] {
                traffic.tell(message(1, to, &format!("to {to}")), None, false, 0);
            }
            let id = |from: u32| Some(from.to_string());
            let answer = |from: u32| message(from, 1, &from.to_string());
            for from in [2, 3] {
                let mut got = answer(from);
                got.from = Party::Machine("box".into());
                traffic.tell_end(got, id(from), false, 1000);
            }
            assert_eq!(arrows(&traffic, 1), ["3"], "it may be all there is");
            for from in order {
                let mut wrote = answer(from);
                wrote.to = Party::Machine("here".into());
                traffic.tell_end(wrote, id(from), false, 2000);
            }
            let mut its = arrows(&traffic, 1);
            its.sort_unstable();
            assert_eq!(its, ["2", "3", "to 4"], "{order:?}");
        }
    }

    /// S35: one end alone lights nothing and unties nobody, and both are one
    /// message between the two that told it.
    #[test]
    fn two_ends_of_a_message_are_one() {
        let mut traffic = Traffic::default();
        for to in 2..=7 {
            traffic.tell(message(1, to, "before"), None, true, 0);
        }
        traffic.step(0, |_| false);
        traffic.step(WAITS, |_| false);
        let ends = |text: &str| {
            let mut ends = [message(1, 7, text), message(1, 7, text)];
            (ends[0].to, ends[1].from) = (Party::Away, Party::Away);
            (ends[0].names.1, ends[1].names.0) = ("there".into(), "here".into());
            ends
        };
        let id = || Some("m".to_owned());
        let [sent, got] = ends("now");
        traffic.tell_end(got.clone(), id(), true, WAITS);
        traffic.tell_end(got, id(), true, WAITS);
        traffic.step(WAITS, |_| true);
        assert!(traffic.lights().is_empty());
        traffic.tell_end(sent, id(), true, WAITS);
        traffic.step(WAITS, |_| true);
        assert_eq!(going(&traffic), [("7".into(), "now".into(), 1)]);
        assert_eq!(traffic.latest, Some(message(1, 7, "now")));
        let tied = traffic.last_pairs().map(|tie| tie.message.to.clone());
        let tied: Vec<_> = tied.collect();
        assert_eq!(tied, [2, 3, 4, 5, 6, 7].map(Party::Session));
    }

    /// One end whose other machine is known goes to its box, with its light.
    /// The other end only says which card it was: nothing is lit again.
    #[test]
    fn the_end_that_comes_later_only_moves_the_line() {
        let ends = || {
            let mut ends = [message(1, 7, "now"), message(1, 7, "now")];
            (ends[0].to, ends[1].from) = (Party::Machine("box".into()), Party::Away);
            ends
        };
        let id = || Some("m".to_owned());
        let ties = |traffic: &Traffic<u32>| -> Vec<_> {
            let ties = traffic.ties().into_iter();
            ties.map(|tie| tie.message.clone()).collect()
        };
        let [sent, got] = ends();
        let mut traffic = Traffic::default();
        traffic.tell_end(sent.clone(), id(), true, 0);
        traffic.step(0, |_| true);
        assert_eq!(traffic.lights().len(), 1);
        assert_eq!(ties(&traffic), std::slice::from_ref(&sent));
        traffic.tell_end(got.clone(), id(), true, 10);
        assert_eq!(ties(&traffic), [message(1, 7, "now")]);
        assert_eq!(
            traffic.gone[0].message, sent,
            "it goes as the exact one comes"
        );
        let later = TRAVEL + ARRIVAL;
        traffic.step(later, |_| true);
        assert_eq!(traffic.lights().len(), 1, "the same message");
        assert!(traffic.lights()[0].message == sent && !traffic.moves(later));

        // The end that knows it comes last: that is its first light.
        let mut traffic = Traffic::default();
        traffic.tell_end(got, id(), true, 0);
        traffic.step(0, |_| true);
        assert!(traffic.lights().is_empty());
        traffic.tell_end(sent.clone(), id(), true, 0);
        traffic.step(0, |_| true);
        assert_eq!(traffic.lights()[0].message, message(1, 7, "now"));

        // Nor is it lit yet when the map wasn't seen as the first one came.
        let [_, got] = ends();
        let mut traffic = Traffic::default();
        traffic.tell_end(sent.clone(), id(), false, 0);
        traffic.tell_end(got, id(), true, 0);
        traffic.step(0, |_| true);
        assert_eq!(traffic.lights()[0].message, message(1, 7, "now"));

        // Off the map nothing is lit, and one with no id has its light too.
        let mut traffic = Traffic::default();
        traffic.tell_end(sent.clone(), id(), false, 0);
        traffic.tell_end(sent.clone(), None, true, 0);
        traffic.step(0, |_| true);
        assert_eq!((traffic.lights().len(), ties(&traffic)), (1, vec![sent]));
    }

    /// S1: an end that says exactly who the other one is tells the whole
    /// message. What the other end tells, before or after, whether it can say
    /// it too or not, is the same one: one light, one arrow, one exchange.
    #[test]
    fn an_end_that_knows_the_other_tells_it_all() {
        let id = || Some("m".to_owned());
        let whole = || message(1, 7, "now");
        let machine = || Party::Machine("box".into());
        let mut ends = [whole(), whole()];
        (ends[0].to, ends[1].from) = (machine(), machine());
        let [sent, got] = ends;
        for [first, second] in [
            [whole(), got.clone()],
            [whole(), sent.clone()],
            [whole(), whole()],
            [sent.clone(), whole()],
            [got.clone(), whole()],
        ] {
            let mut traffic = Traffic::default();
            traffic.tell(message(1, 5, "before"), None, false, 0);
            traffic.tell(message(7, 8, "before"), None, false, 0);
            traffic.tell_end(first.clone(), id(), true, 1000);
            traffic.step(1000, ALL);
            assert_eq!(traffic.lights().len(), 1);
            // Who got it goes on meanwhile.
            traffic.tell(message(7, 9, "after"), None, false, 1000);
            traffic.tell_end(second.clone(), id(), true, 1010);
            // And told once more, by either.
            traffic.tell_end(got.clone(), id(), true, 1010);
            traffic.tell_end(sent.clone(), id(), true, 1010);
            traffic.step(1010, ALL);
            let what = format!("{first:?} {second:?}");
            assert_eq!(traffic.lights().len(), 1, "{what}");
            assert!(traffic.waiting.is_empty(), "{what}");
            assert_eq!(arrows(&traffic, 1), ["before", "now"], "{what}");
            let mut its = arrows(&traffic, 7);
            its.sort_unstable();
            // Which one it was isn't known until the second one, then.
            let told: &[&str] = match first == sent {
                true => &["now"],
                false => &["after", "now"],
            };
            assert_eq!(its, told, "{what}");
            let last = traffic.between.iter().filter(|tie| tie.message == whole());
            assert_eq!((last.count(), traffic.between.len()), (1, 4), "{what}");
        }
    }

    /// S3: a notice to more than the last pairs has all its arrows, and they
    /// don't take the map: those are still the last ones. There is an end.
    #[test]
    fn a_notice_to_nine_has_nine_arrows() {
        let mut traffic = Traffic::default();
        for to in 2..=10 {
            traffic.tell(message(1, to, "all"), None, false, 0);
        }
        assert_eq!(arrows(&traffic, 1).len(), 9);
        let last = traffic.last_pairs().map(|tie| tie.message.to.clone());
        assert_eq!(
            last.collect::<Vec<_>>(),
            [5, 6, 7, 8, 9, 10].map(Party::Session)
        );
        assert!(leaving(&traffic, 1, 0).is_empty());
        for to in 11..=100 {
            traffic.tell(message(1, to, "all"), None, false, 0);
        }
        assert_eq!(arrows(&traffic, 1).len(), REMEMBERED);
        assert_eq!(traffic.last_pairs().count(), PAIRS);
    }

    /// A session that goes by another key has all that was of it, and what it
    /// told by both is of one.
    #[test]
    fn what_was_told_follows_a_session() {
        let now = |key: &u32| (*key == 2).then_some(20);
        let mut traffic = Traffic::default();
        for to in [2, 3] {
            traffic.tell(message(1, to, "all"), None, true, 0);
        }
        traffic.step(0, ALL);
        traffic.rekey(now);
        assert_eq!(arrows(&traffic, 20), ["all"]);
        assert!(arrows(&traffic, 2).is_empty());
        assert_eq!(traffic.lights()[0].message.to, Party::Session(20));
        traffic.tell(message(20, 1, "On it"), None, true, 10);
        assert_eq!(traffic.latest.as_ref().unwrap().said, Said::Reply);
        // The notice goes on: it already has that one.
        traffic.tell(message(1, 20, "all"), None, true, 10);
        assert_eq!(traffic.over_cards()[0].told, 2);

        // It told something by its new key before it was known to be the same.
        let mut traffic = Traffic::default();
        traffic.tell(message(1, 2, "first"), None, false, 0);
        traffic.tell(message(3, 20, "go"), None, false, 0);
        traffic.tell(message(1, 20, "last"), None, false, 0);
        traffic.rekey(now);
        assert_eq!(arrows(&traffic, 1), ["last"]);
        assert_eq!(arrows(&traffic, 20), ["last"]);
        traffic.tell(message(20, 1, "On it"), None, false, 0);
        assert_eq!(traffic.latest.as_ref().unwrap().said, Said::Reply);
    }

    /// Only a plain `ssh` with a plain destination says where it goes, and
    /// nothing else of the command comes with it.
    #[test]
    fn an_ssh_says_only_where_it_goes() {
        let goes = |command: &str| ssh_destinations(command).join(" ");
        for (command, to) in [
            ("ssh box", "box"),
            ("ssh me@box 'cat secret'", "me@box"),
            ("cd /srv && ssh box ls; ssh me@bee | wc", "box me@bee"),
            ("ls\nssh box\nssh box uptime", "box"),
            ("false || ssh box", "box"),
            ("tailscale ssh me@box 'bash -s' <<'EOF'\nls\nEOF", "me@box"),
            ("ssh -p 22 -i key -tt -o BatchMode=yes box ls -l", "box"),
            ("ssh -p2222 -vNL 80:web:80 -l me box", "box"),
            ("ssh -o \"ConnectTimeout 5\" -i \"$KEY\" box", "box"),
            ("ssh -4 \\\n  -- box", "box"),
            ("ssh ssh://me@box:2222 ls", "ssh://me@box:2222"),
            ("ssh fd7a::1", "fd7a::1"),
            ("ssh box <<EOF\nssh other\nEOF", "box"),
            ("ssh box echo $(date) 2>&1 # ; ssh other", "box"),
        ] {
            assert_eq!(goes(command), to, "{command}");
        }
        for command in [
            "",
            "ssh",
            "ssh -p 22",
            "ssh \"box\"",
            "ssh 'box'",
            "ssh $HOST",
            "ssh me@$HOST ls",
            "ssh `cat host` box",
            "ssh -p $(port of box) box",
            "ssh box-{1,2}",
            "ssh me:secret@box",
            "ssh -z box",
            // Where these go, if anywhere, isn't what they say.
            "ssh -o HostName=other box",
            "ssh -oHostName=other box",
            "ssh -o 'hostname other' box",
            "ssh -o \"$OPTION\" box",
            "ssh -G box",
            "ssh -O exit box",
            // Another configuration may call another one that.
            "ssh -F other box",
            "ssh -Fother box",
            // Not a command.
            "echo ssh box",
            "echo 'a; ssh box'",
            "echo \"a\nssh box\"",
            "# ssh box",
            "cat <<EOF\nssh box\nEOF",
            "ssh-add box",
            "tailscale status ssh box",
            "echo 'open; ssh box",
        ] {
            assert_eq!(goes(command), "", "{command}");
        }
    }

    /// The session a command talks to is the id after `gentle-shell-server rpc`,
    /// however a script writes it.
    #[test]
    fn a_command_names_the_sessions_it_talks_to() {
        let (a, b) = ("e9c823d22aa64f3d", "0123456789abcdef");
        let script = format!(
            "tailscale ssh gentleman@bee 'bash -s' <<'S'\npython3 - <<'P'\nimport subprocess\n\
            p = subprocess.Popen(['gentle-shell-server','rpc','{a}'], stdin=-1)\nP\nS"
        );
        for (command, ids) in [
            (format!("ssh box gentle-shell-server rpc {a}"), vec![a]),
            (script, vec![a]),
            (
                format!("ssh box 'echo {{}} | ~/bin/gentle-shell-server rpc {a}; ls'"),
                vec![a],
            ),
            (
                format!(
                    r#"ssh box "python3 -c 'run([\"gentle-shell-server\", \"rpc\", \"{a}\"])'""#
                ),
                vec![a],
            ),
            (
                format!(
                    "gentle-shell-server rpc {a}\ngentle-shell-server rpc {b}\ngentle-shell-server rpc {a}"
                ),
                vec![a, b],
            ),
        ] {
            assert_eq!(rpc_sessions(&command), ids, "{command}");
        }
        for command in [
            "",
            "ssh box uptime",
            "ssh box gentle-shell-server list",
            "ssh box gentle-shell-server rpc",
            "ssh box gentle-shell-server rpc \"$ID\"",
            "ssh box gentle-shell-server rpc e9c823d22aa64f3",
            "ssh box gentle-shell-server rpc e9c823d22aa64f3d0",
            "ssh box gentle-shell-server rpc E9C823D22AA64F3D",
            "ssh box gentle-shell-server show e9c823d22aa64f3d",
            "ssh box other rpc e9c823d22aa64f3d",
        ] {
            assert!(rpc_sessions(command).is_empty(), "{command}");
        }
    }

    /// Only the last few that wrote to each other stay tied: the oldest leaves
    /// first, but never while its light is on the way.
    #[test]
    fn the_oldest_arrow_leaves_first() {
        let pairs = |traffic: &Traffic<u32>| -> Vec<_> {
            let texts = traffic.last_pairs().map(|tie| tie.message.text.clone());
            texts.collect()
        };
        let mut traffic = Traffic::default();
        for n in 1..=PAIRS as u32 {
            traffic.tell(message(10 * n, 10 * n + 1, &n.to_string()), None, false, 0);
        }
        // Writing again, either way, makes a pair the newest.
        traffic.tell(message(11, 10, "1 again"), None, false, 0);
        traffic.tell(message(70, 71, "7"), None, false, 0);
        assert_eq!(pairs(&traffic), ["3", "4", "5", "6", "1 again", "7"]);

        traffic.tell(message(30, 31, "3 lit"), None, true, 0);
        traffic.step(0, |_| true);
        for n in 8..=12 {
            traffic.tell(message(10 * n, 10 * n + 1, &n.to_string()), None, false, 0);
        }
        assert_eq!(pairs(&traffic), ["3 lit", "8", "9", "10", "11", "12"]);
        traffic.tell(message(130, 131, "13"), None, false, 0);
        assert_eq!(pairs(&traffic), ["3 lit", "9", "10", "11", "12", "13"]);
        // Once it is there, it goes in its turn.
        let there = TRAVEL + ARRIVAL;
        traffic.tell(message(140, 141, "14"), None, false, there);
        assert_eq!(pairs(&traffic), ["9", "10", "11", "12", "13", "14"]);
    }

    /// What is unfolded comes out of its line, and what is under it makes
    /// room on the same way, from wherever it was.
    #[test]
    fn what_unfolds_comes_out_of_its_line() {
        use SessionState::{Asleep, Working};
        let mut sessions = vec![session(1, Working), session(2, Asleep)];
        let mut other = session(3, Working);
        other.machine = Some(site("bee"));
        sessions.push(other);
        let mut folds = Folds::default();
        let laid = |folds: &mut Folds<u32>| {
            let boxes = folds.boxes(&sessions, "", None, &[]);
            let map = lay_out(&boxes, 900., |_| Carries::default());
            let items = map.items.iter();
            let items = items.map(|item| (item.spot.clone(), item.place, item.hangs));
            (items.collect::<Vec<_>>(), map.boxes, map.height)
        };
        let (items, boxes, height) = laid(&mut folds);
        let line = Spot::Folded(None);
        let top = |items: &[(Spot<u32>, Place, f32)], spot: &Spot<u32>| {
            let item = items.iter().find(|(at, ..)| at == spot);
            item.map(|(_, place, _)| place.top)
        };
        let (folded, under) = (top(&items, &line).unwrap(), top(&items, &Spot::Session(3)));
        assert_eq!(top(&items, &Spot::Session(2)), None);
        let before = Before {
            items,
            boxes,
            height,
            pressed: Some(line.clone()),
        };
        assert!(before.had(&Spot::Session(3)) && !before.had(&Spot::Session(2)));
        folds.toggle(&None);
        let after = laid(&mut folds);
        let on_the_way = |part: f32, folds: &mut Folds<u32>| {
            let boxes = folds.boxes(&sessions, "", None, &[]);
            let mut map = lay_out(&boxes, 900., |_| Carries::default());
            before.on_the_way(&mut map, part);
            let at = |spot| {
                let item = map.items.iter().find(|item| item.spot == spot);
                item.unwrap().place.top
            };
            let tops = [at(line.clone()), at(Spot::Session(2)), at(Spot::Session(3))];
            (tops, map.boxes[0].height, map.height)
        };
        let (tops, first, all) = on_the_way(0., &mut folds);
        assert_eq!(tops, [folded, folded, under.unwrap()]);
        assert_eq!((first, all), (before.boxes[0].height, height));
        let (tops, first, all) = on_the_way(1., &mut folds);
        let [pill, card] = [2, 3].map(|key| top(&after.0, &Spot::Session(key)).unwrap());
        assert_eq!(tops, [folded, pill, card]);
        assert_eq!((first, all), (after.1[0].height, after.2));
        let (tops, ..) = on_the_way(0.5, &mut folds);
        assert_eq!(tops[1], (folded + pill) / 2.);
        assert_eq!(tops[2], (under.unwrap() + card) / 2.);
    }

    /// More lights than arrows: those stay until they arrive.
    #[test]
    fn every_arrow_waits_for_its_light() {
        let mut traffic = Traffic::default();
        let count = PAIRS as u32 + 2;
        for n in 1..=count {
            traffic.tell(message(10 * n, 10 * n + 1, "Hi"), None, true, 0);
        }
        traffic.step(0, |_| true);
        assert_eq!(traffic.last_pairs().count(), count as usize);
        let mut now = 0;
        while let Some(next) = traffic.next(now) {
            now += next;
            traffic.step(now, |_| true);
        }
        assert_eq!(traffic.last_pairs().count(), PAIRS);
    }

    /// A light waits a little for who gets it to be on the map; then it is
    /// only written. Off the map nothing is lit, and what both ends tell is
    /// one message.
    #[test]
    fn a_refused_message_leaves_the_map() {
        let all = |_: &Message<u32>| true;
        let mut traffic = Traffic::default();
        let one = message(1, 2, "one");
        traffic.tell(one.clone(), None, true, 0);
        traffic.tell(message(3, 4, "other"), None, true, 0);
        traffic.step(0, all);
        // On its way: it never arrives, and the other one goes on.
        traffic.unsaid(|told| *told == one, 100);
        assert_eq!(going(&traffic), [("4".into(), "other".into(), 1)]);
        assert_eq!(traffic.latest.as_ref().unwrap().text, "other");
        // Still waiting for its turn.
        traffic.tell(one.clone(), None, true, 200);
        traffic.unsaid(|told| *told == one, 200);
        traffic.step(200, all);
        assert_eq!((going(&traffic).len(), &traffic.latest), (1, &None));
        // Sent twice, only the last one was refused.
        traffic.tell(one.clone(), None, true, 1000);
        traffic.step(1000, all);
        traffic.tell(one.clone(), None, true, 1100);
        traffic.unsaid(|told| *told == one, 1100);
        traffic.step(1100, all);
        assert_eq!(going(&traffic).last().unwrap().1, "one");
        // What it says by who got it goes as one that was read.
        let arrived = 1000 + TRAVEL + ARRIVAL;
        traffic.unsaid(|told| *told == one, arrived);
        let light = traffic.over_cards().pop().unwrap().clone();
        assert_eq!(light.goes(arrived + ARRIVAL / 2), 0.5);
        traffic.step(arrived + ARRIVAL, all);
        let mut notes = traffic.over_cards().into_iter();
        assert!(notes.all(|note| note.message.text != "one"));
    }

    #[test]
    fn a_light_that_cant_go_is_written() {
        let mut traffic = Traffic::default();
        traffic.tell(message(0, 1, "Hi"), None, true, 0);
        traffic.step(0, |_| false);
        assert!(going(&traffic).is_empty());
        assert_eq!(traffic.next(0), Some(WAITS));
        traffic.step(100, |_| true);
        assert_eq!(traffic.lights()[0].travelled(100), 0., "it leaves now");
        traffic.tell(message(0, 2, "Hi"), None, true, 100);
        traffic.step(100 + WAITS, |message| message.to != Party::Session(2));
        traffic.step(100 + WAITS, |_| true);
        assert!(
            traffic
                .lights()
                .iter()
                .all(|light| light.message.to != Party::Session(2))
        );

        let id = || Some("m".to_owned());
        traffic.unseen();
        traffic.tell(message(1, 2, "Yours"), id(), true, 5000);
        traffic.tell(message(1, 2, "Yours"), id(), true, 5001);
        traffic.step(5001, |_| true);
        assert_eq!(traffic.lights()[0].count, 1);
        traffic.step(5641, |_| true);
        assert_eq!(traffic.lights().len(), 1);
        // The last one of each two sessions, whoever wrote it.
        traffic.unseen();
        traffic.tell(message(2, 1, "Thanks"), None, false, 6000);
        traffic.tell(message(0, 3, "You"), None, false, 6000);
        let between: Vec<_> = traffic
            .between
            .iter()
            .map(|tie| &tie.message.text[..])
            .collect();
        assert_eq!(between, ["Thanks"]);
        traffic.step(6000, |_| true);
        assert!(traffic.lights().is_empty() && traffic.next(6000).is_none());
        assert_eq!(traffic.latest.unwrap().text, "You");
    }

    /// Whether a `way` goes over the inside of `card`.
    fn over(way: &[At], card: &Place) -> bool {
        way.windows(2).any(|ends| {
            let (one, other) = (ends[0], ends[1]);
            one.0.max(other.0) > card.left + 1.
                && one.0.min(other.0) < card.left + card.width - 1.
                && one.1.max(other.1) > card.top + 1.
                && one.1.min(other.1) < card.top + card.height - 1.
        })
    }

    /// A light goes from one card to the other over none of the map, unless
    /// there is a column between them.
    #[test]
    fn the_ways_cross_no_card() {
        let sessions: Vec<_> = (0..14)
            .map(|key| {
                let machine = (key >= 9).then_some("box");
                SessionEntry {
                    subagents: [0, 2, 5][key as usize % 3],
                    state: SessionState::Failed,
                    ..at(key, machine, "app")
                }
            })
            .collect();
        for width in [300., 500., 900.] {
            let boxes = Folds::default().boxes(&sessions, "", None, &[]);
            let carries = |entry: &SessionEntry<u32>| Carries {
                lines: subagent_lines(entry.subagents, Subagents::Few),
                folds: subagents_fold(entry.subagents, Subagents::Few),
                ..Default::default()
            };
            let map = lay_out(&boxes, width, carries);
            let cards = map.items.iter().filter_map(|item| match item.holds {
                Holds::Card(entry) => Some((item.place, entry, item.hangs)),
                _ => None,
            });
            let cards: Vec<_> = cards.collect();
            // The cards and what hangs from them.
            let solid: Vec<Place> = cards
                .iter()
                .flat_map(|(card, entry, _)| {
                    let lines = subagent_lines(entry.subagents, Subagents::Few);
                    let last = subagents_fold(entry.subagents, Subagents::Few).then(|| lines - 1);
                    let hung =
                        (0..lines).map(move |line| subagent_place(*card, line, last == Some(line)));
                    std::iter::once(*card).chain(hung)
                })
                .collect();
            let clear = |way: &[At]| solid.iter().all(|card| !over(way, card));
            let edge = |(x, y): At, card: &Place| {
                let (right, bottom) = (card.left + card.width, card.top + card.height);
                let beside = (x - card.left).abs() < 0.1 || (x - right).abs() < 0.1;
                let above = (y - card.top).abs() < 0.1 || (y - bottom).abs() < 0.1;
                (beside && (card.top..=bottom).contains(&y))
                    || (above && (card.left..=right).contains(&x))
            };
            for (from, one, _) in &cards {
                let within = &map.boxes[usize::from(one.machine.is_some())];
                let way = way_from_you(*within, *from);
                assert!(
                    clear(&way) && edge(*way.last().unwrap(), from),
                    "{width} {way:?}"
                );
                for line in 0..subagent_lines(one.subagents, Subagents::Few) {
                    let folds = subagents_fold(one.subagents, Subagents::Few) && line == 3;
                    let way = way_to_subagent(*from, line, folds);
                    let agent = subagent_place(*from, line, folds);
                    assert!(
                        clear(&way) && edge(way[0], from) && edge(*way.last().unwrap(), &agent)
                    );
                }
                // To the edge of the other machine's box, by the room beside
                // its column.
                let other = map.boxes[usize::from(one.machine.is_none())];
                let way = curve_to_box(*from, other, width);
                assert!(clear(&way) && edge(way[0], from), "{width} {way:?}");
                let (x, y) = *way.last().unwrap();
                let side = match other.top > from.top {
                    true => other.top,
                    false => other.top + other.height,
                };
                assert!((y - side).abs() < 0.1);
                assert!(x > other.left && x < other.left + other.width);
                for (to, other, _) in cards.iter().filter(|(_, other, _)| other.key != one.key) {
                    let way = curve_between(*from, *to, width);
                    let near = (from.left - to.left).abs() <= from.width + COLUMN_GAP + 1.;
                    assert!(
                        !near || clear(&way),
                        "{width}: {} to {}: {way:?}",
                        one.key,
                        other.key
                    );
                    assert!(edge(way[0], from) && edge(*way.last().unwrap(), to));
                    assert!(way.iter().all(|(x, _)| (0. ..=width).contains(x)));
                    let back = curve_between(*to, *from, width);
                    let same = way.iter().zip(back.iter().rev());
                    let same = same.map(|(one, other)| far(*one, *other));
                    assert!(same.fold(0., f32::max) < 0.1, "the same one both ways");
                    // It doesn't look like two that stop at the one between.
                    if !near && from.top == to.top {
                        assert!(way.iter().any(|(_, y)| *y < from.top));
                    }
                }
            }
        }
    }

    /// A light goes in an arc from the middle of one card to the other's.
    #[test]
    fn a_light_goes_in_an_arc() {
        let card = |left: f32, top: f32| Place {
            left,
            top,
            width: 200.,
            height: CARD_HEAD,
        };
        let middle = |card: Place| (card.left + 100., card.top + CARD_HEAD / 2.);
        let cards = [
            card(30., 40.),
            card(290., 40.),
            card(550., 40.),
            card(30., 400.),
        ];
        for (from, to) in [(0, 1), (2, 0), (0, 3), (3, 0), (2, 3), (3, 2)] {
            let way = arc_between(cards[from], cards[to], 780.);
            let (start, end) = (middle(cards[from]), middle(cards[to]));
            assert!(far(way[0], start) < 0.1 && far(way[CURVE], end) < 0.1);
            assert!(length(&way) > far(start, end) + 5., "it bends");
            let inside = |(x, y): &At| (0. ..=780.).contains(x) && *y >= 0.;
            assert!(way.iter().all(inside), "{way:?}");
            let straight = (start.1 + end.1) / 2.;
            let (x, y) = way[CURVE / 2];
            match start.0 == end.0 {
                true => assert!(x > start.0, "to where there is room"),
                false => assert!(y < straight, "upwards"),
            }
        }
    }

    /// A light whose ends are out of sight goes from edge to edge.
    #[test]
    fn a_way_stops_at_the_edge() {
        let way = [(10., 0.), (10., 100.), (50., 100.), (50., 200.)];
        assert_eq!(length(&way), 240.);
        assert_eq!(
            stretch(&way, 0.5, 1.),
            [(30., 100.), (50., 100.), (50., 200.)]
        );
        assert_eq!(stretch(&way, 0., 1.), way);
        assert_eq!(in_sight(&way, 0., 200.), way);
        assert_eq!(
            in_sight(&way, 40., 150.),
            [(10., 40.), (10., 100.), (50., 100.), (50., 150.)]
        );
        assert_eq!(in_sight(&way, 120., 150.), [(50., 120.), (50., 150.)]);
        assert!(in_sight(&way, 300., 400.).is_empty());
        let back: Vec<_> = way.iter().rev().copied().collect();
        assert_eq!(in_sight(&back, 40., 90.), [(10., 90.), (10., 40.)]);
    }

    /// Sessions that write to each other have a card, whatever they do, and a
    /// card that says it in words has the room.
    #[test]
    fn sessions_that_write_to_each_other_show() {
        let sessions = [
            session(1, SessionState::Asleep),
            session(2, SessionState::Asleep),
        ];
        let mut folds = Folds::default();
        folds.tie([1]);
        let shown = |folds: &mut Folds<u32>| {
            let boxes = folds.boxes(&sessions, "", None, &[]);
            boxes[0]
                .cards
                .iter()
                .flatten()
                .map(|entry| entry.key)
                .collect::<Vec<_>>()
        };
        assert_eq!(shown(&mut folds), [1]);
        folds.tie([]);
        assert!(shown(&mut folds).is_empty());
        folds.tie([1, 2]);
        let boxes = folds.boxes(&sessions, "", None, &[]);
        let tall = |says| {
            let carries = |entry: &SessionEntry<u32>| Carries {
                says: says && entry.key == 1,
                ..Default::default()
            };
            let map = lay_out(&boxes, 900., carries);
            map.items
                .iter()
                .filter(|item| matches!(item.holds, Holds::Card(_)))
                .map(|item| item.place.height)
                .collect::<Vec<_>>()
        };
        assert_eq!(tall(true), [CARD_HEAD + CARD_SAYS; 2]);
        assert_eq!(tall(false), [CARD_HEAD; 2]);
    }

    /// What came of a card's last notice takes a line, and nothing else.
    #[test]
    fn a_card_has_a_line_for_its_notice() {
        let sessions = [session(1, SessionState::Working)];
        let boxes = Folds::default().boxes(&sessions, "", None, &[]);
        let tall = |says, notice| {
            let carries = Carries {
                says,
                notice,
                ..Default::default()
            };
            lay_out(&boxes, 900., |_| carries).items[1].place.height
        };
        assert_eq!(tall(false, true), CARD_HEAD + CARD_SAYS);
        assert_eq!(tall(true, true), CARD_HEAD + 2. * CARD_SAYS);
    }
}
