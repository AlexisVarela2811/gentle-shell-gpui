//! The Command center: the window's first screen, drawn in the place of the
//! shown tab. One field to talk to a new session or to any of the open ones,
//! or to answer what it asks; the numbered list of the sessions that need the
//! user, and what the chosen one is at.
//!
//! The workspace owns when it shows, the sessions it lists
//! ([`CommandCenter::sync`]) and what opens from it
//! (`workspace/command_center.rs`). Showing, choosing and reading start and
//! ask nothing: only sending, or asking to load a session, does.

mod attach;
mod map;
mod motion;
mod notice;
mod traffic;
mod view;
mod voice;
mod welcome;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gentle_core::command_center::{
    ForYou, OWN_WORDS, Said as What, SessionEntry, SessionState, Site, Traffic, one_line, own_words,
};
use gentle_core::notices::Seen;
use gentle_core::remote_machines::THIS_MACHINE;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::component::text::TextViewState;
use gpui_kit::*;
use pi_rpc::UiAnswer;
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use crate::features::remote;
use crate::features::session::SessionView;
use crate::features::session::command_center::{
    Loaded, NotTaken, QuestionContext, QuestionKind, Refused, SessionQuestion, SessionSubagent,
    SubagentState, Taken, checkbox_option,
};
use crate::features::session::message::{Attached, Message};
use crate::features::workspace::SessionKey;
use crate::features::workspaces::{SavedFile, SavedMessage, SavedRecipient, SavedSubagent};
use crate::shared::language;
use attach::{can_be_saved, image_name, restored};
use map::Map;
use motion::{Turn, Unfolding};
use notice::NoticeText;
use voice::{Destination, Dictation};
use welcome::{Move, Placed, Welcome};

pub use view::{NEW_MENU, PROFILE_MENU, TARGET_MENU, needs_you_text};

/// Its key context.
pub const CONTEXT: &str = "GentleCommandCenter";

/// The number keys, from 1: past them nothing has a number.
const KEYS: usize = 9;

/// The most letters drawn and read out of a text that takes one line or two.
const LINE_MOST: usize = 400;

/// How long it says that something was sent.
const SENT_SHOWS: Duration = Duration::from_secs(6);

/// How often it counts again how long the questions wait.
const COUNTS_EVERY: Duration = Duration::from_secs(60);

/// What it asks of the window.
pub enum CommandCenterEvent {
    /// Send this to a new session of that workspace or that machine, by its
    /// [`Site`]'s id, or of the shown workspace. The window answers with
    /// [`CommandCenter::sent_to_new`] or [`CommandCenter::not_started`].
    NewSession(Message, Option<String>),
    /// Show a session in its tab.
    Open(SessionKey),
    /// Close a session, once the user agrees when it isn't quiet.
    Close(SessionKey),
    /// Show a session in its tab, with its Agents window on that subagent.
    OpenAgents(SessionKey, String),
    /// Give a session with no tab open its own, behind this screen, and this
    /// message, which [`CommandCenter::send_opened`] sends. With none, it is
    /// only loaded ([`CommandCenter::load_opened`]).
    OpenBehind(SessionKey, Option<Message>),
    /// The same of each session [`CommandCenter::to_load`] gives, for
    /// [`CommandCenter::load_all`].
    LoadAll,
    /// Open the panel of the workspaces over this screen.
    Workspaces,
    /// Ask for the folder of the first session. Nothing opens in it.
    Folder,
    /// Open the profiles.
    Profiles,
    Providers,
    ChooseModel,
    /// What is written and not sent, or who it is for, changed: it is to be
    /// saved ([`CommandCenter::unsent`]).
    Unsent,
}

/// Who a message is for, as [`CommandCenter::unsent`] asks what to save of it.
pub enum Whom<'a> {
    /// A new session, where [`CommandCenterEvent::NewSession`] says.
    New(Option<&'a str>),
    Session {
        key: &'a SessionKey,
        /// The one it showed ([`SessionView::conversation_shown`]).
        conversation: u64,
    },
}

pub struct CommandCenter {
    /// Every session the app knows, as last listed.
    sessions: Vec<SessionEntry<SessionKey>>,
    /// The agents of those whose tab is built. Weak: a closed tab's agent
    /// must stop.
    agents: HashMap<SessionKey, WeakEntity<SessionView>>,
    /// What this computer's server calls the sessions of the tabs not built
    /// yet.
    served: HashMap<SessionKey, String>,
    /// The listed questions answered here, by machine and session: their
    /// server hasn't taken them out of its list yet.
    given: HashMap<(String, String), String>,
    /// What its server told of the listed question being read, once asked.
    told: Option<Told>,
    /// The open workspaces, and the one shown.
    workspaces: Vec<Site>,
    workspace: usize,
    /// The other machines this computer knows, in reach or not.
    machines: Vec<Site>,
    /// Where a new session goes, by its id, when it isn't the workspace shown:
    /// another one, or a machine.
    new_in: Option<String>,
    /// The messages each waiting for a machine to start its session.
    starting: Vec<Starting>,
    for_you: ForYou<SessionKey>,
    /// The session being read, which is also the one talked to; none is a
    /// new session, with the list in the panel.
    chosen: Option<Chosen>,
    /// What is being written, whoever gets it.
    message: Entity<TextareaState>,
    /// What goes with it.
    attached: Attached,
    /// How many things to attach to it are still being read.
    reading: usize,
    /// The images in the app's folder that this screen put there, or read for
    /// a message ([`Self::drop_images`]).
    kept: RefCell<HashSet<String>>,
    /// Files are dragged over the screen.
    drop_over: bool,
    _submit: Subscription,
    /// The voice that writes in it, once it was asked for.
    voice: Option<Dictation>,
    /// Who gets the message that opens a tab
    /// ([`CommandCenterEvent::OpenBehind`]).
    opening: Option<Recipient>,
    /// What the empty field says.
    hint: String,
    /// The messages and answers that didn't arrive and wait for the user,
    /// who was writing something else.
    returned: Vec<Returned>,
    /// The name of each one written to, kept for when its session closes.
    titles: HashMap<Talk, String>,
    /// One for each session at most.
    own_words: Vec<OwnWords>,
    /// A first message, while the user chooses the folder it goes to.
    first: Option<Message>,
    /// The model of a first session is chosen once its folder is.
    model_waits: bool,
    /// The panel it asked for ([`CommandCenterEvent::Workspaces`]), or the
    /// explorer that one leads to, is open: what is picked there is for it.
    picks: bool,
    /// The messages taken by sessions whose agent didn't say yet whether it
    /// takes them.
    on_the_way: Vec<OnTheWay>,
    /// What came of the last message or answer, under the field.
    note: Option<Note>,
    /// Takes away what says that something was sent.
    fading: Option<Task<()>>,
    /// Draws again how long the questions wait.
    counting: Option<Task<()>>,
    /// The subagent whose session was asked for what it does.
    reads_agent: Option<(WeakEntity<SessionView>, String)>,
    /// What the chosen session or subagent said, as Markdown.
    said: Option<Said>,
    /// Whether all of it shows, not only its first lines.
    all_said: bool,
    /// Whether all of what the agent told about its question shows.
    all_about: bool,
    /// The panel shows every task of a long list.
    all_tasks: bool,
    all_resources: bool,
    /// And every open session that got nothing of its notice.
    all_missed: bool,
    /// The texts of that notice, by whose each one is.
    notice_texts: HashMap<String, NoticeText>,
    /// Which one it is.
    notice_read: Option<Seen>,
    /// What the user saw of the last notice of each session, by choosing it,
    /// while the app is open.
    seen_notices: HashMap<SessionKey, Seen>,
    /// The chosen session, and what its card says of its last notice, if it did
    /// as it was chosen: it stays there until the user leaves it.
    marked: Option<(SessionKey, Option<String>)>,
    /// And every subagent; the ones past the first take this height, px at
    /// 100 %, once their list unfolds.
    all_subagents: bool,
    unfolding: Option<Unfolding>,
    rest_tall: Rc<Cell<f32>>,
    /// The lists of news whose every session shows, not only the first ones.
    all_news: Vec<SessionState>,
    panel_focus: FocusHandle,
    /// The options of a question that have a number.
    option_focus: [FocusHandle; KEYS],
    /// The parts of the panel that hold its buttons ([`Part`]).
    part_focus: [FocusHandle; 6],
    /// The rows of the subagents listed, by their id, of the resources, by
    /// where they are, and what the notice has.
    agent_focus: HashMap<String, FocusHandle>,
    /// What has the keyboard, once it was brought in sight.
    in_sight: Rc<RefCell<Option<FocusHandle>>>,
    /// The scroll of the panel, when it is beside the map.
    panel_scroll: ScrollHandle,
    /// Whether it was on the last frame, since the screen shows.
    beside: Option<bool>,
    /// The field that had the keyboard when it last was here, or the panel.
    had_keyboard: Option<FocusHandle>,
    /// The key or the click under way, until something is sent with it.
    press: Option<Press>,
    /// What was read on the last frame.
    drawn: OnScreen,
    /// The screen's measured size, px at 100 %.
    size: Rc<Cell<Size<f32>>>,
    /// Where it begins in the window.
    screen_top: Rc<Cell<Pixels>>,
    /// The welcome, while nothing is open anywhere.
    welcome: Option<Welcome>,
    /// The rose greeted, and nothing was opened since.
    greeted: bool,
    /// The user pressed something while the screen had only the box, before
    /// the welcome.
    used: bool,
    /// That was what it had on the last frame.
    bare_drawn: bool,
    /// Where the box was on the last frame, and its way to another place.
    boxed: Rc<Cell<Option<Placed>>>,
    moving: Option<Move>,
    /// The default model of a new session, as the welcome says it.
    model: Option<String>,
    connected: Option<bool>,
    map: Map,
    /// What the sessions, their subagents and the user tell each other, by
    /// the milliseconds since `began`.
    traffic: Traffic<SessionKey>,
    /// Whether what it says was last in the panel, the note of the panel under
    /// the pointer, and where the first one goes there, px at 100 % from the
    /// top of what the panel says.
    noted_beside: bool,
    noted_on: Option<u64>,
    noted_at: Rc<Cell<f32>>,
    began: Instant,
    /// Whether the screen shows.
    shows: bool,
    /// Draws again when a light changes by itself.
    lighting: Option<Task<()>>,
    /// The way to what is chosen, while it is drawn.
    turn: Option<Turn>,
    /// The scroll of the only column, when there is no room for two.
    page: ScrollHandle,
    /// Where it was when the user left the list for a session.
    back: Option<Point<Pixels>>,
    /// Where the map was in that column on the last frame, until the user
    /// goes to another session.
    map_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The user had the chosen session loaded, and did nothing since but write.
    load: Option<Load>,
    /// The session whose profile picker is open.
    picks_profile: Option<EntityId>,
    /// The tab the user came from, by its id, and what had the keyboard there:
    /// the window goes back to them.
    pub came_from: Option<(usize, Option<WeakFocusHandle>)>,
    /// The tabs not built yet that have more than one pane, by their id: none
    /// of their sessions can close alone.
    pub shared_tabs: HashSet<usize>,
}

/// A conversation to write to: the one the session `key` showed when it was
/// chosen ([`SessionView::conversation_shown`]; 0, a tab's first one, when
/// its tab isn't built). What is sent to it goes to no other.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Talk {
    key: SessionKey,
    conversation: u64,
}

/// Where a conversation written to is now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Here,
    /// Its tab shows another one.
    Moved,
    /// Its machine is out of reach.
    Away,
    Closed,
}

/// Who gets what is written: a conversation, about one of its subagents when
/// that is what was chosen.
#[derive(Clone)]
struct Recipient {
    talk: Talk,
    subagent: Option<SessionSubagent>,
}

impl Recipient {
    /// What tells it from any other.
    fn id(&self) -> (&Talk, Option<&str>) {
        let subagent = self.subagent.as_ref();
        (&self.talk, subagent.map(|subagent| subagent.id.as_str()))
    }
}

/// The conversation, the subagent and the question being read.
type OnScreen = (Option<Talk>, Option<String>, Option<String>);

/// A key or a mouse button that went down, once: neither a key that repeats
/// nor the second click of a double one is another press.
struct Press {
    /// What was on screen then: the press answers nothing else.
    on: OnScreen,
    /// The key; none for the mouse.
    key: Option<String>,
}

struct Chosen {
    to: Recipient,
    /// The question being read: another one takes its place only when the
    /// user asks for it.
    reading: Option<SessionQuestion>,
    /// That one was answered here, and it isn't the last its session asks in
    /// one go: the next one takes its place.
    answered: Option<Answered>,
}

/// The chosen session loads, or did ([`CommandCenter::follow_load`]).
struct Load {
    /// It was still loading on the last frame.
    going: bool,
    /// Where the pointer was when it ended.
    pointer: Point<Pixels>,
}

struct Answered {
    /// Its session's run was seen going on, or that questionnaire on record:
    /// once that is over there is no next one.
    ran: bool,
    listed: Option<String>,
}

/// The parts of the panel that hold buttons, over and under its options.
#[derive(Clone, Copy)]
enum Part {
    About,
    /// What ends a list of several.
    Ends,
    Actions,
    /// What folds the subagents away, over them.
    Fold,
    Subagents,
    /// The ones of the welcome.
    Ideas,
}

struct Said {
    talk: Talk,
    /// The subagent that said it, instead of its session.
    subagent: Option<String>,
    text: String,
    drawn: Entity<TextViewState>,
}

/// What a server told of a listed question.
struct Told {
    /// The machine and the session that asks, and the question, by its id:
    /// another session may give one the same.
    of: ((String, String), String),
    details: Value,
    /// It didn't come: it is asked once more when its machine has listed its
    /// sessions again, past this many times.
    again: Option<u64>,
}

/// A message for a new session that `machine` is starting. Until then nobody
/// was given it, and it stays in the field.
struct Starting {
    machine: String,
    message: Message,
    /// The field has it still: nothing was written there since.
    left: bool,
}

/// What was sent and didn't arrive.
struct Returned {
    to: Option<Recipient>,
    /// The machine a new session was for.
    new_in: Option<String>,
    message: Message,
    why: String,
    /// The session that started without it, to open it.
    open: Option<SessionKey>,
}

/// Words for a list that offers to type something: that option is chosen,
/// and they answer the question it asks next.
struct OwnWords {
    talk: Talk,
    /// The list, already answered.
    list: SessionQuestion,
    message: Message,
    /// Its session asks more after it.
    more: bool,
    /// Its run was seen going on: once it ends, that question won't come.
    ran: bool,
    /// The sessions behind it when the list was answered: the next one to
    /// open is one of them.
    behind: Vec<SessionKey>,
    /// None when no tab has its session: what its server lists is followed.
    _agent: Option<Subscription>,
}

/// A message its session took. Until the agent has it, it is the user's: it
/// comes back when it can't arrive, and when the agent refuses it. One it was
/// given and didn't answer may have arrived, and doesn't.
struct OnTheWay {
    /// Who it was written to; none for a new session.
    to: Option<Recipient>,
    /// The machine that one was started on, if not this computer.
    new_in: Option<String>,
    key: SessionKey,
    /// As the user wrote it: its session's names the subagent.
    message: Message,
    agent: WeakEntity<SessionView>,
    /// Tells when the agent, not up yet, gets it; none once it was given it.
    waits: Option<Subscription>,
}

/// Something to say about what was just sent.
struct Note {
    text: String,
    refused: bool,
    /// The session it went to, to open it.
    open: Option<SessionKey>,
    /// The session whose question the message didn't answer, if it has one.
    to: Option<SessionKey>,
    /// The session left for later, to take that back.
    later: Option<SessionKey>,
}

impl Note {
    fn said(text: String) -> Self {
        Self {
            text,
            refused: false,
            open: None,
            to: None,
            later: None,
        }
    }

    fn refused(text: String) -> Self {
        Self {
            refused: true,
            ..Self::said(text)
        }
    }
}

/// The question being read, against what its session asks now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// Nothing is asked, or it is what is being read.
    Current,
    /// The words written for it are on their way.
    Passing,
    /// Its machine is out of reach: nothing answers it until it is back.
    Away,
    /// It was answered, and the next one of the same go comes.
    Answered,
    /// What is being read waits for no answer any more.
    Gone,
    /// It asks something the user hasn't gone to yet.
    New,
}

impl EventEmitter<CommandCenterEvent> for CommandCenter {}

impl CommandCenter {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Like the composer: its new line key adds a line, and Enter sends.
        let hint = language::text(cx, "command_center.placeholder");
        let message = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 6)
                .submit_on_enter(true)
                .placeholder(hint.clone())
        });
        let submit = cx.subscribe_in(&message, window, |this, _, event, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
            InputEvent::Change => {
                this.sync_attached(window, cx);
                if let Some(voice) = &mut this.voice {
                    voice.text.check(&this.message, cx);
                }
                this.edited(cx);
            }
            _ => {}
        });
        // GPUI keeps decoded images until told to drop them.
        cx.on_release(|this, cx| {
            for image in this.unsent_images() {
                image.image.clone().remove_asset(cx);
            }
        })
        .detach();
        Self {
            sessions: Vec::new(),
            agents: HashMap::new(),
            served: HashMap::new(),
            given: HashMap::new(),
            told: None,
            workspaces: Vec::new(),
            workspace: 0,
            machines: Vec::new(),
            new_in: None,
            starting: Vec::new(),
            for_you: ForYou::default(),
            chosen: None,
            message,
            attached: Attached::default(),
            reading: 0,
            kept: RefCell::default(),
            drop_over: false,
            _submit: submit,
            voice: None,
            opening: None,
            hint,
            returned: Vec::new(),
            titles: HashMap::new(),
            own_words: Vec::new(),
            first: None,
            model_waits: false,
            picks: false,
            on_the_way: Vec::new(),
            note: None,
            fading: None,
            counting: None,
            reads_agent: None,
            said: None,
            all_said: false,
            all_about: false,
            all_tasks: false,
            all_resources: false,
            all_missed: false,
            notice_texts: HashMap::new(),
            notice_read: None,
            seen_notices: HashMap::new(),
            marked: None,
            all_subagents: false,
            unfolding: None,
            rest_tall: Rc::default(),
            all_news: Vec::new(),
            panel_focus: cx.focus_handle(),
            option_focus: std::array::from_fn(|_| cx.focus_handle()),
            part_focus: std::array::from_fn(|_| cx.focus_handle()),
            agent_focus: HashMap::new(),
            in_sight: Rc::default(),
            panel_scroll: ScrollHandle::new(),
            beside: None,
            came_from: None,
            shared_tabs: HashSet::new(),
            had_keyboard: None,
            press: None,
            drawn: (None, None, None),
            size: Rc::default(),
            screen_top: Rc::default(),
            welcome: None,
            greeted: false,
            used: false,
            bare_drawn: false,
            boxed: Rc::default(),
            moving: None,
            model: None,
            connected: None,
            map: Map::new(window, cx),
            traffic: Traffic::default(),
            noted_beside: false,
            noted_on: None,
            noted_at: Rc::default(),
            began: cx.background_executor().now(),
            shows: false,
            lighting: None,
            turn: None,
            page: ScrollHandle::new(),
            back: None,
            map_at: Rc::default(),
            load: None,
            picks_profile: None,
        }
    }

    /// Take the open `sessions`, the `agents` of those with a built tab, what
    /// the server calls those `served` for the others, the `workspaces` with
    /// the shown one, and the other `machines`. The choice and the text stay.
    pub fn sync(
        &mut self,
        sessions: Vec<SessionEntry<SessionKey>>,
        agents: HashMap<SessionKey, WeakEntity<SessionView>>,
        served: HashMap<SessionKey, String>,
        (workspaces, shown): (Vec<Site>, usize),
        machines: Vec<Site>,
        cx: &mut Context<Self>,
    ) {
        self.sessions = sessions;
        self.agents = agents;
        self.served = served;
        self.given.retain(|(machine, session), id| {
            let listed = remote::listed_session(machine, session, cx);
            let question = listed.and_then(|listed| listed.question.as_ref());
            question.is_some_and(|question| question.id == *id)
        });
        self.workspaces = workspaces;
        self.workspace = shown;
        self.machines = machines;
        let there = |id: &mut String| {
            let mut sites = self.workspaces.iter().chain(&self.machines);
            sites.all(|site| site.id != *id)
        };
        self.new_in.take_if(there);
        self.follow_opened(cx);
        let put_off = self.for_you.put_off().map(|key| self.talk(key, cx));
        let closed: Vec<_> = put_off
            .filter(|talk| self.place(talk, cx) == Place::Closed)
            .collect();
        for talk in closed {
            self.for_you.forget(&talk.key);
        }
        self.for_you.update(&self.sessions);
        self.follow_tab(cx);
        for talk in self.talks() {
            self.name(&talk, cx);
        }
        // What it does now, or the last that was known of it.
        if let Some(chosen) = &mut self.chosen
            && let Some(subagent) = &mut chosen.to.subagent
            && let Some(agent) = self.agents.get(&chosen.to.talk.key)
            && let Some(agent) = agent.upgrade()
        {
            let mut now = agent.read(cx).subagents().into_iter();
            if let Some(now) = now.find(|now| now.id == subagent.id) {
                *subagent = now;
            }
        }
        let mut own_words = std::mem::take(&mut self.own_words);
        // Without an agent to tell it, `follow_own_words` gives them back.
        own_words
            .retain(|words| words._agent.is_none() || self.place(&words.talk, cx) == Place::Here);
        self.own_words = own_words;
        self.read_agent(self.shows, cx);
    }

    /// The conversations chosen, or with something written to them that hasn't
    /// arrived.
    fn talks(&self) -> Vec<Talk> {
        let waiting = self.on_the_way.iter().map(|way| way.to.as_ref());
        let returned = self.returned.iter().map(|back| back.to.as_ref());
        let of = waiting.chain(returned).flatten().map(|to| &to.talk);
        let own_words = self.own_words.iter().map(|words| &words.talk);
        let chosen = self.chosen.iter().map(|chosen| &chosen.to.talk);
        let sends = self.voice.iter().filter_map(|voice| voice.sends.as_ref());
        let sends = sends.filter_map(|sends| sends.to.as_ref());
        let sends = sends.chain(&self.opening).map(|to| &to.talk);
        let mut talks: Vec<Talk> = Vec::new();
        for talk in chosen.chain(of).chain(own_words).chain(sends) {
            if !talks.contains(talk) {
                talks.push(talk.clone());
            }
        }
        talks
    }

    /// The workspace, or the machine, a new session goes to; none while there
    /// is none.
    fn new_in(&self) -> Option<&Site> {
        let chosen = self.new_in.as_ref();
        let mut sites = self.workspaces.iter().chain(&self.machines);
        let chosen = chosen.and_then(|id| sites.find(|site| site.id == *id));
        chosen.or(self.workspaces.get(self.workspace))
    }

    fn is_machine(&self, site: &Site) -> bool {
        self.machines.iter().any(|machine| machine.id == site.id)
    }

    /// What a session is called, with where it is when another one is called
    /// the same.
    fn called(&self, entry: &SessionEntry<SessionKey>) -> String {
        let mut others = self.sessions.iter().filter(|other| other.key != entry.key);
        match others.any(|other| other.title == entry.title) {
            true => format!("{} · {}", entry.title, view::place(entry)),
            false => entry.title.clone(),
        }
    }

    /// Keep the name `talk` goes by, while it is there to have one.
    fn name(&mut self, talk: &Talk, cx: &App) {
        if self.place(talk, cx) == Place::Here
            && let Some(title) = self.entry(&talk.key).map(|entry| self.called(entry))
        {
            self.titles.insert(talk.clone(), title);
        }
    }

    fn title(&self, talk: &Talk) -> String {
        self.titles.get(talk).cloned().unwrap_or_default()
    }

    /// The conversation the session `key` shows.
    fn talk(&self, key: &SessionKey, cx: &App) -> Talk {
        let agent = self.agent(key);
        Talk {
            key: key.clone(),
            conversation: agent.map_or(0, |agent| agent.read(cx).conversation_shown()),
        }
    }

    fn place(&self, talk: &Talk, cx: &App) -> Place {
        if let SessionKey::Detached { machine, .. } = &talk.key
            && remote::out_of_reach(machine, cx)
        {
            return Place::Away;
        }
        match self.entry(&talk.key) {
            Some(_) if self.talk(&talk.key, cx) == *talk => Place::Here,
            Some(_) => Place::Moved,
            None => Place::Closed,
        }
    }

    /// What is written and wasn't sent, the messages that came back included,
    /// each one for who `saves` says. One on its way isn't: it may arrive. One
    /// whose session is starting is, as one that came back: nobody has it yet.
    pub fn unsent(&self, cx: &App, saves: impl Fn(Whom) -> SavedRecipient) -> Vec<SavedMessage> {
        let message = |to: Option<&Recipient>, new_in: Option<&String>, (text, with), why| {
            let subagent = to.and_then(|to| to.subagent.as_ref());
            let (text, with): (&str, &Attached) = (text, with);
            // One that can't be written would leave the whole list unsaved.
            let files = with.files.iter().filter(|file| can_be_saved(file));
            let files = files.map(|file| SavedFile {
                path: file.path.clone(),
                canonical: file.canonical.clone(),
                bytes: file.bytes,
            });
            SavedMessage {
                text: text.to_string(),
                images: with.images.iter().map(image_name).collect(),
                files: files.collect(),
                pasted: with.pasted.iter().map(|it| it.text.clone()).collect(),
                to: saves(match to {
                    Some(to) => Whom::Session {
                        key: &to.talk.key,
                        conversation: to.talk.conversation,
                    },
                    None => Whom::New(new_in.map(String::as_str)),
                }),
                name: to.map(|to| self.title(&to.talk)).unwrap_or_default(),
                subagent: subagent.map(|subagent| SavedSubagent {
                    id: subagent.id.clone(),
                    name: subagent.name.clone(),
                    real_name: subagent.real_name.clone(),
                    label: subagent.label.clone(),
                }),
                why,
            }
        };
        let text = self.confirmed(cx);
        let goes = self.starting.iter().any(|start| self.in_field(start, cx));
        // Its images have their chips in the text.
        let holds = !text.trim().is_empty() || !self.attached.files.is_empty();
        let field = (holds && !goes).then(|| {
            let to = self.recipient();
            let written = (text.as_str(), &self.attached);
            message(to.as_ref(), self.new_in.as_ref(), written, None)
        });
        let returned = self.returned.iter().map(|back| {
            let wrote = (back.message.text.as_str(), &back.message.attached);
            let why = Some(back.why.clone());
            message(back.to.as_ref(), back.new_in.as_ref(), wrote, why)
        });
        let starting = self.starting.iter().map(|start| {
            let why = Some(self.unknown_start(&start.machine, cx));
            let wrote = (start.message.text.as_str(), &start.message.attached);
            message(None, Some(&start.machine), wrote, why)
        });
        field.into_iter().chain(returned).chain(starting).collect()
    }

    /// Have again the `messages` that weren't sent when the app closed, each
    /// one for that session or for a new one there. Nothing is sent, and no
    /// question is taken as the one the user was answering.
    pub fn restore(
        &mut self,
        messages: Vec<(SavedMessage, Option<SessionKey>, Option<String>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (message, key, new_in) in messages {
            let (wrote, lost) = restored(&message);
            let images = wrote.attached.images.iter().map(image_name);
            self.kept.borrow_mut().extend(images);
            let lost = lost.then(|| language::text(cx, "command_center.refused.image_lost"));
            let to = key.map(|key| {
                let talk = Talk {
                    key,
                    conversation: 0,
                };
                self.titles.insert(talk.clone(), message.name);
                let subagent = message.subagent.map(|subagent| SessionSubagent {
                    id: subagent.id,
                    name: subagent.name,
                    real_name: subagent.real_name,
                    label: subagent.label,
                    // Until its session says.
                    state: SubagentState::Finished,
                    doing: None,
                });
                Recipient { talk, subagent }
            });
            if let Some(mut why) = message.why {
                if let Some(lost) = lost {
                    why = format!("{why} {lost}");
                }
                self.returned.push(Returned {
                    to,
                    new_in,
                    message: wrote,
                    why,
                    open: None,
                });
                continue;
            }
            self.chosen = to.map(|to| Chosen {
                to,
                reading: None,
                answered: None,
            });
            self.new_in = new_in;
            self.fill(wrote, window, cx);
            self.note = lost.map(Note::refused);
        }
    }

    /// Whether something is written.
    fn written(&self, cx: &App) -> bool {
        let Attached { images, files, .. } = &self.attached;
        let alone = !images.is_empty() || !files.is_empty();
        alone || !self.message.read(cx).value().trim().is_empty()
    }

    /// The tab of the chosen session shows another conversation: with nothing
    /// written, go on with it.
    fn follow_tab(&mut self, cx: &App) {
        let Some(from) = self.target() else {
            return;
        };
        if self.place(&from, cx) != Place::Moved || self.written(cx) {
            return;
        }
        let to = self.talk(&from.key, cx);
        self.move_talk(&from, &to);
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = None;
            chosen.answered = None;
            chosen.to.subagent = None;
        }
    }

    /// The screen is shown again, from its top: the panel reads what is asked
    /// now, unless the user was answering something else.
    pub fn shown(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.shows = true;
        self.had_keyboard = None;
        self.turn = None;
        self.map.back_to_top(window);
        self.back = None;
        self.page.set_offset(Point::default());
        self.beside = None;
        self.map_at.set(None);
        let written = self.written(cx);
        if let Some(talk) = self.target() {
            let asks = self.to_read(&talk, cx);
            if let Some(chosen) = &mut self.chosen
                && !(written && chosen.reading.is_some())
            {
                chosen.answered = None;
                chosen.reading = asks;
            }
        }
        cx.notify();
    }

    /// The session `from` goes by `to` now: its tab was built.
    pub fn rekey(&mut self, from: &SessionKey, to: SessionKey, cx: &App) {
        self.move_talk(&self.talk(from, cx), &self.talk(&to, cx));
    }

    /// What was chosen, written, put off and told of `from` is of `to`.
    fn move_talk(&mut self, from: &Talk, to: &Talk) {
        self.for_you.rekey(&from.key, &to.key);
        self.traffic
            .rekey(|key| (*key == from.key).then(|| to.key.clone()));
        let chosen = self.chosen.iter_mut().map(|chosen| &mut chosen.to);
        let returned = self.returned.iter_mut().filter_map(|back| back.to.as_mut());
        let voice = self.voice.as_mut();
        let mut sends = voice.and_then(|voice| voice.sends.as_mut());
        let answers = sends.as_mut().and_then(|sends| sends.answers.as_mut());
        if let Some((talk, _)) = answers.filter(|(talk, _)| talk == from) {
            *talk = to.clone();
        }
        let sends = sends.and_then(|sends| sends.to.as_mut());
        let chosen = chosen.chain(sends).chain(&mut self.opening);
        for of in chosen.chain(returned).filter(|of| of.talk == *from) {
            of.talk = to.clone();
        }
        let own_words = self.own_words.iter_mut();
        for words in own_words.filter(|words| words.talk == *from) {
            words.talk = to.clone();
            // Another one tells of it now, which may be starting yet.
            words._agent = None;
            words.ran = false;
        }
        if let Some(note) = &mut self.note
            && note.later.as_ref() == Some(&from.key)
        {
            note.later = Some(to.key.clone());
        }
        if let Some(title) = self.titles.remove(from) {
            self.titles.insert(to.clone(), title);
        }
    }

    /// What `to` is called: its session, and which of its subagents.
    fn whose(&self, to: &Recipient) -> String {
        let title = self.title(&to.talk);
        match &to.subagent {
            Some(subagent) => format!("{title} ↳ {}", subagent.name),
            None => title,
        }
    }

    /// A session no tab had is in one now: what was chosen, written, put off
    /// and told of it follows it there.
    fn follow_opened(&mut self, cx: &App) {
        let put_off = self.for_you.put_off().map(|key| self.talk(key, cx));
        let mut talks: Vec<_> = put_off.collect();
        talks.extend(self.talks());
        for talk in talks {
            let SessionKey::Detached { machine, session } = &talk.key else {
                continue;
            };
            if self.entry(&talk.key).is_some() {
                continue;
            }
            if let Some(to) = self.talk_in_tab(machine, session, cx) {
                self.move_talk(&talk, &to);
            }
        }
        let mut traffic = std::mem::take(&mut self.traffic);
        traffic.rekey(|key| match key {
            SessionKey::Detached { machine, session } if self.entry(key).is_none() => {
                Some(self.talk_in_tab(machine, session, cx)?.key)
            }
            _ => None,
        });
        self.traffic = traffic;
    }

    /// The conversation of the tab that has `session` of `machine`, if one
    /// does.
    fn talk_in_tab(&self, machine: &str, session: &str, cx: &App) -> Option<Talk> {
        let tab = self.agents.keys().find(|tab| {
            let at = self.served_at(tab, cx);
            at.is_some_and(|at| (at.0.as_str(), at.1.as_str()) == (machine, session))
        })?;
        Some(self.talk(tab, cx))
    }

    /// The machine whose server has the session `key`, and its id there.
    fn served_at(&self, key: &SessionKey, cx: &App) -> Option<(String, String)> {
        let Some(agent) = self.agent(key) else {
            return self.listed_at(key);
        };
        let agent = agent.read(cx);
        let served = agent.served().map(|id| (THIS_MACHINE, id));
        let at = agent.remote_session();
        let at = at.map(|at| (at.machine.as_str(), at.session.as_str()));
        let (machine, session) = served.or(at)?;
        Some((machine.to_owned(), session.to_owned()))
    }

    /// The keyboard goes to the message being written.
    pub fn focus_message(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.message.update(cx, |input, cx| input.focus(window, cx));
    }

    fn message_focused(&self, window: &Window, cx: &App) -> bool {
        let focus = self.message.read(cx).focus_handle(cx);
        focus.is_focused(window)
    }

    /// The keyboard comes to the screen: to what had it here, if it is still
    /// shown, else to the message.
    pub fn take_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.had_keyboard.clone() {
            Some(had) if had == self.panel_focus && !self.bare() => had.focus(window, cx),
            Some(had) if self.in_map(&had, cx) && !self.sessions.is_empty() => {
                had.focus(window, cx)
            }
            _ => self.focus_message(window, cx),
        }
    }

    /// Remember who has the keyboard, for [`Self::take_keyboard`].
    fn note_keyboard(&mut self, window: &Window, cx: &App) {
        let on_map = window.focused(cx).filter(|on| self.in_map(on, cx));
        if on_map.is_some() {
            self.had_keyboard = on_map;
        } else if self.writing(window, cx) {
            self.had_keyboard = window.focused(cx);
        } else if self.panel_focus.contains_focused(window, cx) {
            self.had_keyboard = Some(self.panel_focus.clone());
        }
    }

    /// Whether `on` is the map's own: its search or its rows.
    fn in_map(&self, on: &FocusHandle, cx: &App) -> bool {
        *on == self.map.focus || *on == self.map.search.read(cx).focus_handle(cx)
    }

    /// Whether there is no session to show a panel for.
    fn bare(&self) -> bool {
        self.sessions.is_empty() && self.chosen.is_none()
    }

    /// The session whose panel is being read, unless its tab went on to
    /// another conversation, it is the panel of a subagent, or it is out of
    /// sight.
    pub fn reading(&self, window: &Window, cx: &App) -> Option<SessionKey> {
        let to = self.recipient().filter(|to| to.subagent.is_none())?;
        if !self.panel_in_sight(window) {
            return None;
        }
        let talk = to.talk;
        (self.place(&talk, cx) == Place::Here).then_some(talk.key)
    }

    /// The screen isn't shown any more: nothing is read for it.
    pub fn hidden(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.shows) {
            self.leave_dictation(cx);
        }
        self.picks_profile = None;
        self.used = false;
        self.bare_drawn = false;
        self.boxed.set(None);
        self.moving = None;
        self.lighting = None;
        self.traffic.unseen();
        self.read_agent(false, cx);
    }

    /// Have the session of the chosen subagent read what it does, while the
    /// screen `shows`, and stop with any other.
    fn read_agent(&mut self, shows: bool, cx: &mut Context<Self>) {
        let to = self.recipient().filter(|_| shows);
        let wanted = to.and_then(|to| {
            let agent = self.agent(&to.talk.key)?;
            Some((agent.downgrade(), to.subagent?.id))
        });
        if wanted == self.reads_agent {
            return;
        }
        let was = std::mem::replace(&mut self.reads_agent, wanted.clone());
        let other = was.filter(|(was, _)| wanted.as_ref().is_none_or(|(now, _)| now != was));
        if let Some((agent, _)) = other {
            let _ = agent.update(cx, |agent, cx| agent.read_subagent(None, cx));
        }
        if let Some((agent, id)) = wanted {
            let _ = agent.update(cx, |agent, cx| agent.read_subagent(Some(&id), cx));
        }
    }

    /// Whether `note` only says that something was sent, and it got there.
    fn passes(&self, note: &Note) -> bool {
        let to = note.to.as_ref().or(note.open.as_ref());
        let undone = note.later.is_some();
        // What says that one starts is of no session yet.
        let starting = to.is_none() && !self.starting.is_empty();
        !note.refused
            && !undone
            && !starting
            && !self
                .on_the_way
                .iter()
                .any(|way| way.waits.is_some() && Some(&way.key) == to)
    }

    /// What time changes on screen: what was sent isn't news for long, and the
    /// questions go on waiting. Nothing is set once it is off screen.
    fn follow_time(&mut self, cx: &mut Context<Self>) {
        let passes = self.note.as_ref().is_some_and(|note| self.passes(note));
        if self.fading.is_none() && passes {
            self.fading = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SENT_SHOWS).await;
                let _ = this.update(cx, |this, cx| {
                    this.fading = None;
                    this.note = this.note.take().filter(|note| !this.passes(note));
                    cx.notify();
                });
            }));
        }
        let waits = self.sessions.iter().any(|entry| entry.since.is_some());
        if self.counting.is_none() && waits {
            self.counting = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(COUNTS_EVERY).await;
                let _ = this.update(cx, |this, cx| {
                    this.counting = None;
                    cx.notify();
                });
            }));
        }
    }

    /// `text`, said by `to`, as Markdown to draw.
    fn drawn_said(
        &mut self,
        to: &Recipient,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Entity<TextViewState> {
        match &mut self.said {
            Some(said) if (&said.talk, said.subagent.as_deref()) == to.id() => {
                if said.text != text {
                    said.text = text.to_string();
                    said.drawn.update(cx, |drawn, cx| drawn.set_text(text, cx));
                }
                said.drawn.clone()
            }
            _ => {
                let drawn = cx.new(|cx| TextViewState::markdown(text, cx));
                self.said = Some(Said {
                    talk: to.talk.clone(),
                    subagent: to.id().1.map(str::to_string),
                    text: text.to_string(),
                    drawn: drawn.clone(),
                });
                drawn
            }
        }
    }

    fn recipient(&self) -> Option<Recipient> {
        self.chosen.as_ref().map(|chosen| chosen.to.clone())
    }

    fn target(&self) -> Option<Talk> {
        self.recipient().map(|to| to.talk)
    }

    fn agent(&self, key: &SessionKey) -> Option<Entity<SessionView>> {
        self.agents.get(key)?.upgrade()
    }

    fn entry(&self, key: &SessionKey) -> Option<&SessionEntry<SessionKey>> {
        self.sessions.iter().find(|entry| entry.key == *key)
    }

    /// What the session `key` asks now, read from its tab; with none built,
    /// what its machine lists, which starts and opens nothing.
    fn asks(&self, key: &SessionKey, cx: &App) -> Option<SessionQuestion> {
        if let Some(agent) = self.agent(key) {
            return agent.read(cx).question();
        }
        let at = self.listed_at(key)?;
        let question = remote::listed_session(&at.0, &at.1, cx)?
            .question
            .as_ref()?;
        let given = self.given.get(&at) == Some(&question.id);
        (!given).then(|| SessionQuestion::listed(question))
    }

    /// The machine and the id by which the session `key`, with no tab built,
    /// is listed.
    fn listed_at(&self, key: &SessionKey) -> Option<(String, String)> {
        match key {
            SessionKey::Pane(_) => None,
            SessionKey::Saved { .. } => Some((THIS_MACHINE.into(), self.served.get(key)?.clone())),
            SessionKey::Detached { machine, session } => Some((machine.clone(), session.clone())),
        }
    }

    /// What the session `key` told about its `question`.
    fn question_context(
        &self,
        key: &SessionKey,
        question: &SessionQuestion,
        cx: &App,
    ) -> QuestionContext {
        if let Some(agent) = self.agent(key) {
            return agent.read(cx).question_context(question);
        }
        let of = self.listed_at(key).map(|at| (at, question.id.clone()));
        let told = self.told.as_ref();
        let told = told.filter(|told| Some(&told.of) == of.as_ref());
        QuestionContext::listed(question, told.map_or(&Value::Null, |told| &told.details))
    }

    /// Ask, once, what is known of the listed question being read: its server
    /// has it, and neither asks nor wakes its agent. When it doesn't come it is
    /// asked once more ([`Told::again`]).
    fn read_told(&mut self, cx: &mut Context<Self>) {
        let Some((talk, question)) = self.read() else {
            return;
        };
        let Some(at) = self.listed_at(&talk.key) else {
            return;
        };
        let of = (at, question.id.clone());
        let told = self.told.as_ref().filter(|told| told.of == of);
        let (asked, again) = (told.is_some(), told.and_then(|told| told.again));
        if (asked && again.is_none()) || self.agent(&talk.key).is_some() {
            return;
        }
        let (machine, session) = of.0.clone();
        let listed = remote::listed_session(&machine, &session, cx);
        let listed = listed.and_then(|listed| listed.question.as_ref());
        let lists = remote::Machine::connected(&machine, cx).map(|it| it.sessions_listed());
        if listed.is_none_or(|listed| listed.id != question.id) || again == lists {
            return;
        }
        let again = lists.filter(|_| !asked);
        self.told = Some(Told {
            of: of.clone(),
            details: Value::Null,
            again: None,
        });
        let id = format!("details-{}", question.id);
        let command = json!({"type": "get_session_details"});
        let asked = relay::request(&session, &id, command);
        let reply = remote::ask_session(&machine, &session, &id, &asked, cx);
        cx.spawn(async move |this, cx| {
            let reply = match reply {
                Some(reply) => reply.recv().await.ok(),
                None => None,
            };
            // Refused, or not as it should be, it has none.
            let details = reply.and_then(|mut it| Some(it.pointer_mut("/record/data")?.take()));
            let details = details.filter(Value::is_object);
            let _ = this.update(cx, |this, cx| {
                if let Some(told) = &mut this.told
                    && told.of == of
                {
                    told.again = again.filter(|_| details.is_none());
                    told.details = details.unwrap_or_default();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the session `key` is at work or waits for an answer, and the
    /// questionnaire it is on, when its tab says it.
    fn run(&self, key: &SessionKey, cx: &App) -> (bool, Option<String>) {
        match self.agent(key) {
            Some(agent) => {
                let agent = agent.read(cx);
                match agent.stopped() {
                    true => (false, None),
                    false => (agent.is_running(), agent.on_a_questionnaire()),
                }
            }
            None => {
                let state = self.entry(key).map(|entry| entry.state);
                let runs = matches!(state, Some(SessionState::NeedsYou | SessionState::Working));
                (runs, None)
            }
        }
    }

    /// What is asked now in the conversation `talk`.
    fn asks_in(&self, talk: &Talk, cx: &App) -> Option<SessionQuestion> {
        let here = self.place(talk, cx) == Place::Here;
        here.then(|| self.asks(&talk.key, cx)).flatten()
    }

    /// The question to show of `talk`: the list whose words are on their way,
    /// else what it asks now.
    fn to_read(&self, talk: &Talk, cx: &App) -> Option<SessionQuestion> {
        let mut own_words = self.own_words.iter();
        let words = own_words.find(|words| words.talk == *talk);
        let list = words.map(|words| words.list.clone());
        list.or_else(|| self.asks_in(talk, cx))
    }

    fn standing(&self, cx: &App) -> Standing {
        let Some(chosen) = &self.chosen else {
            return Standing::Current;
        };
        if chosen.to.subagent.is_some() {
            return Standing::Current;
        }
        let talk = &chosen.to.talk;
        let asks = self.asks_in(talk, cx);
        match (&chosen.reading, asks) {
            (Some(reading), _) if self.passing(talk, &reading.id) => Standing::Passing,
            (Some(_), _) if self.unreached(&talk.key, cx) => Standing::Away,
            (Some(_), _) if chosen.answered.is_some() => Standing::Answered,
            (Some(reading), Some(asks)) if reading.id == asks.id => Standing::Current,
            (Some(_), _) => Standing::Gone,
            (None, Some(_)) => Standing::New,
            (None, None) => Standing::Current,
        }
    }

    /// Whether the session `key` is out of reach.
    fn unreached(&self, key: &SessionKey, cx: &App) -> bool {
        match self.agent(key) {
            Some(agent) => agent.read(cx).out_of_reach(cx),
            None => {
                let at = self.listed_at(key);
                at.is_some_and(|(machine, _)| remote::out_of_reach(&machine, cx))
            }
        }
    }

    /// What the session `key` holds of its conversation: nothing without a tab.
    fn loaded(&self, key: &SessionKey, cx: &App) -> Loaded {
        let agent = self.agent(key);
        agent.map_or(Loaded::No, |agent| agent.read(cx).loaded(cx))
    }

    /// Whether the session `key` can't be loaded: its machine is out of reach.
    fn cannot_load(&self, key: &SessionKey, cx: &App) -> bool {
        match self.agent(key) {
            Some(agent) => agent.read(cx).cannot_load(cx),
            None => self.unreached(key, cx),
        }
    }

    /// Every session left to load, folded or not, whatever the search finds.
    pub fn to_load(&self, cx: &App) -> Vec<SessionKey> {
        let keys = self.sessions.iter().map(|entry| &entry.key);
        let left =
            |key: &&SessionKey| self.loaded(key, cx) == Loaded::No && !self.cannot_load(key, cx);
        keys.filter(left).cloned().collect()
    }

    /// Whether the user's words for the list `id` of `talk` are on their way.
    fn passing(&self, talk: &Talk, id: &str) -> bool {
        let mut own_words = self.own_words.iter();
        own_words.any(|words| words.talk == *talk && words.list.id == id)
    }

    // ── Pressing ────────────────────────────────────────────────────────────

    fn on_screen(&self) -> OnScreen {
        let Some(Chosen { to, reading, .. }) = &self.chosen else {
            return (None, None, None);
        };
        let (talk, subagent) = to.id();
        let reading = reading.as_ref().map(|question| question.id.clone());
        (Some(talk.clone()), subagent.map(str::to_string), reading)
    }

    fn on_mouse_press(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.load.take_if(|load| !load.going);
        if self.shows_whole(cx) {
            // Nothing that couldn't be seen is pressed.
            cx.stop_propagation();
            return;
        }
        self.press = (event.click_count <= 1).then(|| Press {
            on: self.drawn.clone(),
            key: None,
        });
    }

    fn on_key_press(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        self.shows_whole(cx);
        if !self.message_focused(window, cx) {
            self.load.take_if(|load| !load.going);
        }
        let key = Some(event.keystroke.key.clone());
        if !event.is_held {
            let on = self.drawn.clone();
            self.press = Some(Press { on, key });
        } else if self.press.as_ref().is_some_and(|press| press.key != key) {
            self.press = None;
        }
        // It submits: the text that stays gets no new line from it.
        if event.keystroke.key == "enter" && self.writing(window, cx) {
            cx.stop_propagation();
        }
    }

    /// Whether the press under way may send, answer or discard: once, and
    /// only for what was on screen when it began. Everything that does so
    /// asks first.
    fn may_act(&mut self) -> bool {
        let press = self.press.take();
        press.is_some_and(|press| press.on == self.on_screen())
    }

    /// Whether there is a press under way, to choose or show something with:
    /// the second click of a double one does nothing to what it finds.
    fn pressed(&mut self) -> bool {
        self.press.take().is_some()
    }

    // ── Choosing ────────────────────────────────────────────────────────────

    /// Read the session `key`, and talk to it; `None` is the list, and a new
    /// session. What is written stays.
    fn choose(&mut self, key: Option<SessionKey>, window: &mut Window, cx: &mut Context<Self>) {
        let to = key.map(|key| Recipient {
            talk: self.talk(&key, cx),
            subagent: None,
        });
        self.choose_to(to, window, cx);
    }

    /// The same by its card, its pill or its subagent's row: the chosen one
    /// again leaves nobody chosen.
    fn choose_or_leave(&mut self, to: Recipient, window: &mut Window, cx: &mut Context<Self>) {
        let again = self.recipient().is_some_and(|now| now.id() == to.id());
        if again {
            // The map is where the user is.
            self.back = None;
        }
        self.choose_to((!again).then_some(to), window, cx);
    }

    fn choose_to(&mut self, to: Option<Recipient>, window: &mut Window, cx: &mut Context<Self>) {
        self.set_chosen(to, cx);
        // With the pointer, to write to it. With the keys, where they are.
        let keys = window.last_input_was_keyboard();
        if self.chosen.is_some() && !keys {
            self.focus_message(window, cx);
        } else if !self.message_focused(window, cx) && !self.map.focus.is_focused(window) {
            self.panel_focus.focus(window, cx);
        }
    }

    /// [`Self::choose_to`], leaving the keyboard where it is.
    fn set_chosen(&mut self, to: Option<Recipient>, cx: &mut Context<Self>) {
        if let Some(to) = &to {
            self.name(&to.talk, cx);
        }
        let was = self.recipient();
        // Back from one of its subagents, its list is as it was.
        let same = to.as_ref().map(|to| &to.talk) == was.as_ref().map(|was| &was.talk);
        if !same {
            self.load = None;
            self.all_subagents = false;
            self.unfolding = None;
            self.agent_focus.clear();
        }
        self.chosen = to.map(|to| Chosen {
            reading: self.to_read(&to.talk, cx),
            answered: None,
            to,
        });
        self.new_in = None;
        self.panel_scroll.set_offset(Point::default());
        self.note = None;
        self.all_said = false;
        self.all_about = false;
        self.all_tasks = false;
        self.all_resources = false;
        self.all_missed = false;
        self.notice_texts.clear();
        self.reveal_chosen(cx);
        self.read_agent(true, cx);
        self.turn(was, cx);
        if self.chosen.is_some() {
            // The panel is over the map there.
            self.page.set_offset(Point::default());
            self.map_at.set(None);
        }
        if self.written(cx) {
            cx.emit(CommandCenterEvent::Unsent);
        }
        cx.notify();
    }

    /// Start a new session in the workspace, or on the machine, `id` with what
    /// is written.
    fn choose_new_in(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_to(None, window, cx);
        self.new_in = Some(id);
    }

    /// Leave the question being read for what the session asks now. What is
    /// written stays, for the user to say whether it answers it.
    fn read_on(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target().filter(|_| self.pressed()) else {
            return;
        };
        let reading = self.asks_in(&talk, cx);
        if let Some(chosen) = &mut self.chosen {
            chosen.answered = None;
            chosen.reading = reading;
        }
        self.all_about = false;
        self.note = None;
        if self.answering().is_some() && !window.last_input_was_keyboard() {
            self.focus_message(window, cx);
        } else {
            self.panel_focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Leave the chosen session for the end of the list, which says so and
    /// takes it back.
    pub(crate) fn later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target() else {
            return;
        };
        self.for_you.later(&talk.key);
        self.choose(None, window, cx);
        let said = language::text(cx, "command_center.put_off").replace("{}", &self.title(&talk));
        self.note = Some(Note {
            later: Some(talk.key),
            ..Note::said(said)
        });
    }

    /// The session `key` isn't left for later any more: it has its place, and
    /// it is open again.
    fn undo_later(&mut self, key: &SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pressed() {
            return;
        }
        self.note = None;
        if self.entry(key).is_some() {
            self.for_you.undo_later(key, &self.sessions);
            self.choose(Some(key.clone()), window, cx);
        }
        cx.notify();
    }

    /// Whether the keyboard is on one of its fields.
    pub fn writing(&self, window: &Window, cx: &App) -> bool {
        let search = self.map.search.read(cx).focus_handle(cx);
        self.message_focused(window, cx) || search.is_focused(window)
    }

    /// Esc drops what is being dictated, else empties the search, or leaves
    /// the chosen one. With nothing written, 1 to 9 open that session of the
    /// list; off the fields they go to that option of the question, and any
    /// other letter starts a message.
    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // They are the picker's, which is drawn from the panel.
        if self.picks_profile.is_some() {
            return;
        }
        let keystroke = &event.keystroke;
        let modifiers = &keystroke.modifiers;
        if keystroke.key == "escape" && !modifiers.modified() {
            if self.drop_dictation(window, cx) {
                cx.stop_propagation();
                return;
            }
            let search = self.map.search.read(cx);
            if search.focus_handle(cx).is_focused(window) && !search.value().is_empty() {
                cx.stop_propagation();
                self.clear_search(window, cx);
            } else if self.chosen.is_some() || self.new_in.is_some() {
                cx.stop_propagation();
                self.choose(None, window, cx);
            }
            return;
        }
        let command = modifiers.control || modifiers.platform || modifiers.function;
        // The empty field of the list is where the user is when they come.
        let listed = self.chosen.is_none() && self.message_focused(window, cx);
        let empty =
            listed && self.message.read(cx).value().is_empty() && self.attached.files.is_empty();
        if (self.writing(window, cx) && !empty) || command {
            return;
        }
        let number = keystroke.key.parse::<usize>().ok();
        if let Some(at) = number.and_then(|number| number.checked_sub(1)) {
            let listed = self.for_you.keys().nth(at).cloned();
            if self.chosen.is_some() {
                if at < self.numbered(cx) {
                    cx.stop_propagation();
                    self.option_focus[at].focus(window, cx);
                    cx.notify();
                    return;
                }
            } else if let Some(key) = listed {
                cx.stop_propagation();
                self.choose(Some(key), window, cx);
                // Its options take numbers too.
                self.panel_focus.focus(window, cx);
                return;
            }
        }
        if empty {
            return;
        }
        let typed = keystroke.key_char.clone();
        if let Some(typed) = typed.filter(|typed| !typed.trim().is_empty()) {
            cx.stop_propagation();
            self.focus_message(window, cx);
            self.message
                .update(cx, |input, cx| input.insert(typed, window, cx));
        }
    }

    /// How many options of the question being read have a number.
    fn numbered(&self, cx: &App) -> usize {
        let question = self
            .read()
            .filter(|_| self.standing(cx) == Standing::Current);
        match question.map(|(_, question)| question.kind) {
            Some(QuestionKind::Choose(options)) => {
                let options = options
                    .iter()
                    .filter(|it| !OWN_WORDS.contains(&it.as_str()));
                options.count().min(KEYS)
            }
            Some(QuestionKind::Several(options)) => {
                let options = options.iter().filter_map(|option| checkbox_option(option));
                options.count().min(KEYS)
            }
            _ => 0,
        }
    }

    // ── Talking ─────────────────────────────────────────────────────────────

    /// The question that what is written answers: the one being read, when it
    /// takes the user's own words.
    fn answering(&self) -> Option<(Talk, SessionQuestion)> {
        let (talk, question) = self.read()?;
        let takes =
            takes_own_words(&question) || matches!(question.kind, QuestionKind::Write { .. });
        let answered = self.chosen.as_ref()?.answered.is_some();
        let waits = !answered && !self.passing(&talk, &question.id);
        (takes && waits).then_some((talk, question))
    }

    /// What the empty field says: who gets it, and whether it answers.
    fn message_hint(&self, cx: &App) -> String {
        let Some(to) = self.recipient() else {
            let Some(site) = self.new_in() else {
                return language::text(cx, "command_center.placeholder");
            };
            let says = match self.is_machine(site) {
                true => "command_center.hint.new_on",
                false => "command_center.hint.new_in",
            };
            return language::text(cx, says).replace("{}", &site.name);
        };
        let says = match (&to.subagent, self.answering()) {
            (Some(_), _) => "command_center.hint.subagent",
            (None, Some(_)) => "command_center.hint.answer",
            (None, None) => "command_center.hint.write",
        };
        language::text(cx, says).replace("{}", &self.title(&to.talk))
    }

    /// Empty the field once `message` was taken, unless it says something else
    /// by now.
    fn clear(&mut self, message: &Message, window: &mut Window, cx: &mut Context<Self>) {
        if self.has(message, cx) {
            self.attached = Attached::default();
            self.message
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.emit(CommandCenterEvent::Unsent);
    }

    /// Send what is written to the chosen one, or answer its question with
    /// it. The field empties only once it is taken.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_act() {
            self.send_written(window, cx);
        }
    }

    /// Send the field's text to who is chosen now; while some of it is still
    /// being dictated, once it is whole.
    fn send_written(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sends_once_heard(cx) {
            return;
        }
        let message = self.composed(cx);
        if message.is_blank() && self.reading == 0 {
            return;
        }
        // Also with the button, to go on writing.
        self.focus_message(window, cx);
        let to = Destination {
            to: self.recipient(),
            new_in: self.new_in.clone(),
            answers: self.answering(),
        };
        self.send_to(to, message, window, cx);
    }

    /// Send `message`, which the field has, to `to`.
    fn send_to(
        &mut self,
        to: Destination,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.note = None;
        cx.notify();
        if self.reading > 0 {
            let why = language::text(cx, "command_center.refused.reading");
            self.refused(why, cx);
            return;
        }
        let Attached { images, files, .. } = &message.attached;
        if let Some((talk, question)) = to.answers {
            if !images.is_empty() || !files.is_empty() {
                let why = language::text(cx, "command_center.refused.only_text");
                self.refused(why, cx);
                return;
            }
            self.answer_written(talk, question, message, window, cx);
            return;
        }
        if !files.is_empty() && self.is_elsewhere(&to, cx) {
            let why = language::text(cx, "command_center.refused.files_elsewhere");
            self.refused(why, cx);
            return;
        }
        let new_in = to.new_in;
        let Some(to) = to.to else {
            if let Some(machine) = &new_in {
                if remote::out_of_reach(machine, cx) {
                    self.refused(language::text(cx, "command_center.refused.away"), cx);
                    return;
                }
                if self.starts(machine, &message) {
                    self.starts_there(machine, &message, cx);
                    return;
                }
            }
            cx.emit(CommandCenterEvent::NewSession(message, new_in));
            return;
        };
        let why = match self.place(&to.talk, cx) {
            Place::Here => match self.agent(&to.talk.key) {
                Some(agent) => return self.give(to, &agent, &message, window, cx),
                None => {
                    let key = to.talk.key.clone();
                    self.opening = Some(to);
                    cx.emit(CommandCenterEvent::OpenBehind(key, Some(message)));
                    return;
                }
            },
            Place::Moved => "command_center.moved",
            Place::Away => "command_center.refused.away",
            Place::Closed => "command_center.closed",
        };
        self.note = Some(Note::refused(language::text(cx, why)));
    }

    /// Whether `to` is on another machine.
    fn is_elsewhere(&self, to: &Destination, cx: &App) -> bool {
        let machine = match &to.to {
            None => to.new_in.clone(),
            Some(to) => match &to.talk.key {
                SessionKey::Detached { machine, .. } => Some(machine.clone()),
                key => self.agent(key).and_then(|agent| {
                    let at = agent.read(cx).remote_session()?;
                    Some(at.machine.clone())
                }),
            },
        };
        machine.is_some_and(|id| self.machines.iter().any(|machine| machine.id == id))
    }

    /// Send what was written for a question that went as a message.
    fn send_instead(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_act() || !self.written(cx) {
            return;
        }
        let here = self
            .target()
            .is_some_and(|talk| self.place(&talk, cx) == Place::Here);
        if !here {
            return;
        }
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = None;
        }
        self.send_written(window, cx);
        cx.notify();
    }

    /// The session written to has its tab now: send it `message`.
    pub fn send_opened(&mut self, message: &Message, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.opening.take();
        let agent = to.as_ref().and_then(|to| self.agent(&to.talk.key));
        match to.zip(agent) {
            Some((to, agent)) => self.give(to, &agent, message, window, cx),
            None => {
                let why = language::text(cx, "command_center.refused.no_tab");
                self.note = Some(Note::refused(why));
            }
        }
        cx.notify();
    }

    /// The user has the chosen session loaded.
    fn loads(&mut self, window: &Window) {
        self.load = Some(Load {
            going: true,
            pointer: window.mouse_position(),
        });
    }

    /// Whether what the panel takes or leaves is of a load: until it ends, and
    /// then until the user does something but write, for its context comes in parts.
    fn follow_load(&mut self, window: &Window, cx: &App) -> bool {
        let agent = self.target().and_then(|talk| self.agent(&talk.key));
        let loading = agent.is_some_and(|agent| agent.read(cx).loaded(cx) == Loaded::Loading);
        let pointer = window.mouse_position();
        let Some(load) = &mut self.load else {
            return false;
        };
        let was = std::mem::replace(&mut load.going, loading);
        if was || loading {
            load.pointer = pointer;
        } else if load.pointer != pointer {
            self.load = None;
        }
        self.load.is_some()
    }

    /// The chosen session has its tab now: bring its conversation.
    pub fn load_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.note = None;
        self.loads(window);
        match self.target().and_then(|talk| self.agent(&talk.key)) {
            Some(agent) => agent.update(cx, |agent, cx| agent.load(window, cx)),
            None => self.not_loaded(cx),
        }
        cx.notify();
    }

    /// The sessions left to load that could have a tab have it now: bring the
    /// conversation of each one. Who is chosen stays.
    pub fn load_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.note = None;
        let left = self.to_load(cx);
        if self.target().is_some_and(|talk| left.contains(&talk.key)) {
            self.loads(window);
        }
        for key in left {
            match self.agent(&key) {
                Some(agent) => agent.update(cx, |agent, cx| agent.load(window, cx)),
                None => self.not_loaded(cx),
            }
        }
        cx.notify();
    }

    /// Say why a session has no tab to load in.
    fn not_loaded(&mut self, cx: &App) {
        let why = match self.workspaces.is_empty() {
            true => "command_center.not_loaded.no_workspace",
            false => "command_center.not_loaded.no_tab",
        };
        self.note = Some(Note::refused(language::text(cx, why)));
    }

    /// Send `message` to `to`, whose session is `agent`'s.
    fn give(
        &mut self,
        to: Recipient,
        agent: &Entity<SessionView>,
        message: &Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The session is told which of its subagents it is about: they listen
        // to nobody else.
        let mut sends = message.clone();
        if let Some(subagent) = &to.subagent {
            let (says, task) = match &subagent.label {
                Some(task) => ("command_center.about_task", one_line(task, LINE_MOST)),
                None => ("command_center.about", String::new()),
            };
            // With its pastes in place: a task's words stand for none.
            sends.text = language::text(cx, says)
                .replacen("{name}", &subagent.real_name, 1)
                .replacen("{task}", &task, 1)
                .replacen("{text}", &message.words(), 1);
            sends.attached.pasted.clear();
        }
        let taken = agent.update(cx, |agent, cx| agent.send_message(sends, window, cx));
        self.fading = None;
        self.note = Some(match taken {
            Ok(when) => {
                self.clear(message, window, cx);
                let key = to.talk.key.clone();
                self.follow_message(Some(to.clone()), key, agent, message, cx);
                Note {
                    to: Some(to.talk.key.clone()),
                    ..Note::said(self.sent_text(&to, when, cx))
                }
            }
            Err(why) => Note::refused(refusal(why, cx)),
        });
    }

    /// That a message to `to` was sent.
    fn sent_text(&self, to: &Recipient, when: Taken, cx: &App) -> String {
        let title = self.title(&to.talk);
        match (when, &to.subagent) {
            (Taken::Now, Some(subagent)) => language::text(cx, "command_center.sent_about")
                .replacen("{}", &title, 1)
                .replacen("{}", &subagent.name, 1),
            (Taken::Now, None) => language::text(cx, "command_center.sent").replace("{}", &title),
            (Taken::OnceUp, _) => {
                language::text(cx, "command_center.sent_once_up").replace("{}", &title)
            }
        }
    }

    /// Wait for `agent`, of the session `key`, to get `message`, and to say
    /// whether it takes it ([`Self::settled`]).
    fn follow_message(
        &mut self,
        to: Option<Recipient>,
        key: SessionKey,
        agent: &Entity<SessionView>,
        message: &Message,
        cx: &mut Context<Self>,
    ) {
        let waits = agent.read(cx).holds_message().then(|| {
            cx.observe(agent, |this, agent, cx| {
                if !agent.read(cx).holds_message() {
                    this.given(&agent, cx);
                }
                cx.notify();
            })
        });
        if waits.is_none() {
            let to = to.as_ref().map_or(&key, |to| &to.talk.key);
            self.you_said(to, What::Message, &message.summary(), cx);
        }
        self.on_the_way.push(OnTheWay {
            to,
            new_in: None,
            key,
            message: message.clone(),
            agent: agent.downgrade(),
            waits,
        });
    }

    /// `agent` is up, and was given the message that waited for it.
    fn given(&mut self, agent: &Entity<SessionView>, cx: &mut Context<Self>) {
        let mut ways = self.on_the_way.iter_mut();
        let waited = ways.find(|way| way.agent == *agent && way.waits.is_some());
        let Some(way) = waited else {
            return;
        };
        way.waits = None;
        let (to, key, message) = (way.to.clone(), way.key.clone(), way.message.clone());
        self.arrived(to.as_ref(), cx);
        let key = to.map_or(key, |to| to.talk.key);
        self.you_said(&key, What::Message, &message.summary(), cx);
    }

    /// The session `key`, of `agent`, is done with the `message` with that id.
    /// With `refused`, why it didn't go, it comes back,
    /// and nothing says any more that it was sent. One for a new session is
    /// for the one that was created: sent again, it starts no other. False
    /// when it wasn't sent from here.
    pub fn settled(
        &mut self,
        key: &SessionKey,
        agent: &Entity<SessionView>,
        message: u64,
        refused: Option<&Refused>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let ours = |way: &OnTheWay| way.key == *key && way.message.id == message;
        if !self.on_the_way.iter().any(ours) {
            return false;
        }
        if refused.is_none() {
            self.given(agent, cx);
        }
        let Some(at) = self.on_the_way.iter().position(ours) else {
            return true;
        };
        let way = self.on_the_way.remove(at);
        let Some(why) = refused else {
            return true;
        };
        // The map knows it by its words. One that still waited was never told
        // there, and with the same words sent again after it, those stay.
        let words = way.message.summary();
        let told = self.on_the_way[at..].iter().filter(|it| it.waits.is_none());
        let mut told = told.filter(|it| it.key == *key);
        let again = told.any(|it| it.message.summary() == words);
        if way.waits.is_none() && !again {
            self.unsaid(key, &words, cx);
        }
        let of =
            |note: &mut Note| !note.refused && note.to.as_ref().or(note.open.as_ref()) == Some(key);
        self.note.take_if(of);
        let new = way.to.is_none();
        let to = way.to.unwrap_or_else(|| Recipient {
            talk: self.talk(key, cx),
            subagent: None,
        });
        self.name(&to.talk, cx);
        if new && self.chosen.is_none() && !self.written(cx) {
            self.set_chosen(Some(to.clone()), cx);
        }
        let why = match why {
            Refused::Agent(why) => {
                let says = language::text(cx, "command_center.refused.agent");
                says.replacen("{why}", &one_line(why, LINE_MOST), 1)
            }
            Refused::Unfit(why) => why.clone(),
        };
        self.come_back(Some(to), None, way.message, why, window, cx);
        true
    }

    /// The agent of `to` got the message: the note no longer says that it
    /// waits.
    fn arrived(&mut self, to: Option<&Recipient>, cx: &App) {
        let Some(to) = to else {
            return;
        };
        let said = self.sent_text(to, Taken::Now, cx);
        let chosen = self.target().is_some_and(|talk| talk == to.talk);
        if let Some(note) = &mut self.note
            && chosen
            && note.to.as_ref() == Some(&to.talk.key)
        {
            note.text = said;
        }
    }

    /// The field has `message`, and the user goes on after it. It takes no
    /// keyboard: they may be writing somewhere else.
    fn fill(&mut self, message: Message, window: &mut Window, cx: &mut Context<Self>) {
        self.attached = message.attached;
        let end = message.text.len();
        self.set_text(message.text, end, window, cx);
        cx.emit(CommandCenterEvent::Unsent);
    }

    /// `message`, sent to `to`, didn't arrive: it is in the field again, unless
    /// the user went on with something else. Then it waits to be put back.
    fn come_back(
        &mut self,
        to: Option<Recipient>,
        new_in: Option<String>,
        message: Message,
        why: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = self.recipient();
        let here = now.as_ref().map(Recipient::id) == to.as_ref().map(Recipient::id);
        let here = here && (new_in.is_none() || new_in == self.new_in);
        if here && !self.written(cx) {
            self.fill(message, window, cx);
            self.note = Some(Note::refused(why));
        } else {
            self.returned.push(Returned {
                to,
                new_in,
                message,
                why,
                open: None,
            });
            cx.emit(CommandCenterEvent::Unsent);
        }
        cx.notify();
    }

    /// The returned message `ix` goes back to the field, after what is there,
    /// and to who it was for.
    fn put_back(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pressed() || ix >= self.returned.len() {
            return;
        }
        let back = self.returned.remove(ix);
        // Also one that isn't there any more: it is for no other.
        self.choose_to(back.to, window, cx);
        self.new_in = back.new_in;
        let written = self.message.read(cx).value();
        let there = std::mem::take(&mut self.attached);
        self.fill(back.message.after(&written, there), window, cx);
        self.focus_message(window, cx);
        cx.notify();
    }

    /// Whether no message waits for its agent to say whether it takes it.
    #[cfg(all(test, unix))]
    pub fn all_settled(&self) -> bool {
        self.on_the_way.is_empty()
    }

    /// Take back the messages whose session closed, or whose agent stopped,
    /// before it got them. Of one it was given nothing is known any more.
    fn take_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for way in std::mem::take(&mut self.on_the_way) {
            let open = self.entry(&way.key).is_some();
            let held = match way.agent.upgrade() {
                // Up, it has it or is to get it, and to answer.
                Some(agent)
                    if open && (agent.read(cx).message_waits() || agent.read(cx).backend_up()) =>
                {
                    self.on_the_way.push(way);
                    continue;
                }
                _ if way.waits.is_none() => continue,
                Some(agent) => {
                    let took = agent.update(cx, |agent, _| agent.take_waiting_message());
                    took.is_some()
                }
                None => true,
            };
            if !held {
                continue;
            }
            let why = match open {
                true => "command_center.refused.not_up",
                false => "command_center.refused.closed",
            };
            let why = language::text(cx, why);
            self.come_back(way.to, way.new_in, way.message, why, window, cx);
        }
    }

    /// The first message waits for the folder the user is to choose.
    pub fn wait_for_folder(&mut self, message: &Message) {
        self.first = Some(message.clone());
    }

    /// The message that waits for a folder, which was chosen.
    pub fn take_first_message(&mut self) -> Option<Message> {
        self.first.take()
    }

    /// The model picker waits for the folder that the explorer asks for.
    pub fn wait_to_choose_model(&mut self) {
        self.model_waits = true;
    }

    /// Whether the model picker waited for the folder, which was chosen.
    pub fn take_model_choice(&mut self) -> bool {
        std::mem::take(&mut self.model_waits)
    }

    /// What is picked in the panel that just opened is for this screen.
    pub fn wait_for_pick(&mut self) {
        self.picks = true;
    }

    /// Whether what was just picked is for this screen. The next one isn't.
    pub fn take_pick(&mut self) -> bool {
        std::mem::take(&mut self.picks)
    }

    /// The session `key`, which has its tab, was picked: it is the one talked
    /// to, as if its tab showed. What is written stays, and the keyboard is to
    /// go after it ([`Self::take_keyboard`]).
    pub fn picked(&mut self, key: &SessionKey, window: &mut Window, cx: &mut Context<Self>) {
        let talk = self.talk(key, cx);
        let subagent = None;
        self.set_chosen(Some(Recipient { talk, subagent }), cx);
        self.had_keyboard = None;
        self.load_opened(window, cx);
    }

    /// The same of where a new session goes, by its [`Site`]'s id; with none,
    /// the workspace shown.
    pub fn picked_place(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.set_chosen(None, cx);
        self.new_in = id;
        self.had_keyboard = None;
    }

    /// Who gets what is written, to tell whether the user chose another: a
    /// conversation or one of its subagents, or a new session in a place.
    pub fn writes_to(&self) -> impl PartialEq + use<> {
        let to = self.recipient();
        let to = to.map(|to| (to.talk, to.subagent.map(|subagent| subagent.id)));
        (to, self.new_in.clone())
    }

    /// What was picked opened behind this screen, in the tab of `key`.
    pub fn opened_behind(&mut self, key: SessionKey, cx: &mut Context<Self>) {
        let says = language::text(cx, "command_center.opened_behind");
        self.fading = None;
        self.note = Some(Note {
            open: Some(key),
            ..Note::said(says)
        });
        cx.notify();
    }

    /// `machine` starts a session that was picked.
    pub fn opens_there(&mut self, machine: &str, cx: &mut Context<Self>) {
        let says = language::text(cx, "command_center.opening_on");
        self.fading = None;
        self.note = Some(Note::said(says.replace("{}", self.name_there(machine))));
        cx.notify();
    }

    /// `machine` started no session, and `why`: it isn't known when its
    /// connection ended first. Nothing was to be sent to it.
    pub fn not_opened_there(&mut self, machine: &str, why: Option<String>, cx: &mut Context<Self>) {
        let says = match &why {
            Some(_) => "command_center.not_opened.there",
            None => "command_center.not_opened.unknown",
        };
        let says = language::text(cx, says)
            .replacen("{machine}", self.name_there(machine), 1)
            .replacen("{why}", &why.unwrap_or_default(), 1);
        self.refused(says, cx);
    }

    /// `machine` started a session that was picked, whose tab couldn't open
    /// here, and `why`.
    pub fn started_without_tab(&mut self, machine: &str, why: &str, cx: &mut Context<Self>) {
        let says = language::text(cx, "command_center.not_opened.started")
            .replacen("{machine}", self.name_there(machine), 1)
            .replacen("{why}", why, 1);
        self.refused(says, cx);
    }

    /// The panel closed: nothing was picked in it, and a message that waited
    /// for a folder stays.
    pub fn no_folder(&mut self, cx: &mut Context<Self>) {
        (self.picks, self.model_waits) = (false, false);
        if self.first.take().is_some() {
            let why = language::text(cx, "command_center.refused.no_folder");
            self.note = Some(Note::refused(why));
            cx.notify();
        }
    }

    /// Nothing was sent, and why.
    pub fn refused(&mut self, why: String, cx: &mut Context<Self>) {
        self.note = Some(Note::refused(why));
        cx.notify();
    }

    /// The name of `machine`, one of the others.
    fn name_there<'a>(&'a self, machine: &'a str) -> &'a str {
        let mut machines = self.machines.iter();
        let found = machines.find(|site| site.id == machine);
        found.map_or(machine, |site| site.name.as_str())
    }

    /// `machine` starts a session for `message`.
    pub fn starts_there(&mut self, machine: &str, message: &Message, cx: &mut Context<Self>) {
        let says = language::text(cx, "command_center.starting_on");
        self.note = Some(Note::said(says.replace("{}", self.name_there(machine))));
        if !self.starts(machine, message) {
            let left = self.has(message, cx);
            // The field has one at most.
            for start in self.starting.iter_mut().filter(|_| left) {
                start.left = false;
            }
            self.starting.push(Starting {
                machine: machine.to_string(),
                message: message.clone(),
                left,
            });
            cx.emit(CommandCenterEvent::Unsent);
        }
        cx.notify();
    }

    /// Whether `machine` is starting a session for `message`, sent again.
    fn starts(&self, machine: &str, message: &Message) -> bool {
        let mut starting = self.starting.iter();
        starting.any(|start| start.machine == machine && start.message.says_the_same(message))
    }

    /// Whether what the field has is the message of `start`: left there, or
    /// written again for a new session on its machine. The same words for
    /// anybody else are another message.
    fn in_field(&self, start: &Starting, cx: &App) -> bool {
        let there = self.chosen.is_none() && self.new_in.as_ref() == Some(&start.machine);
        (start.left || there) && self.has(&start.message, cx)
    }

    /// No session is starting for `message` any more, if one was: whether the
    /// field has it.
    fn start_ended(&mut self, message: &Message, cx: &App) -> bool {
        let mut starting = self.starting.iter();
        let at = starting.position(|start| start.message.id == message.id);
        match at.map(|at| self.starting.remove(at)) {
            Some(start) => self.in_field(&start, cx),
            None => self.has(message, cx),
        }
    }

    /// That the connection to `machine` ended before it said whether a session
    /// started.
    fn unknown_start(&self, machine: &str, cx: &App) -> String {
        let says = language::text(cx, "command_center.refused.unknown");
        says.replace("{machine}", self.name_there(machine))
    }

    /// `machine` started no session for `message`, and `why`: it isn't known
    /// when its connection ended first.
    pub fn not_started_there(
        &mut self,
        machine: &str,
        message: Message,
        why: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let says = match why {
            Some(why) => language::text(cx, "command_center.refused.there")
                .replacen("{machine}", self.name_there(machine), 1)
                .replacen("{why}", &why, 1),
            None => self.unknown_start(machine, cx),
        };
        self.stays(machine, message, says, None, window, cx);
    }

    /// `machine` started a session for `message`, which didn't get it, and
    /// `why`; `open` is that session, when it can be opened.
    pub fn started_without(
        &mut self,
        machine: &str,
        message: Message,
        (why, open): (String, Option<SessionKey>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let says = language::text(cx, "command_center.refused.started")
            .replacen("{machine}", self.name_there(machine), 1)
            .replacen("{why}", &why, 1);
        self.stays(machine, message, says, open, window, cx);
    }

    /// `message`, for a new session on `machine`, went to none and stays the
    /// user's: it `says` so, and offers to `open` that one.
    fn stays(
        &mut self,
        machine: &str,
        message: Message,
        says: String,
        open: Option<SessionKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_field = self.start_ended(&message, cx);
        cx.emit(CommandCenterEvent::Unsent);
        let returned = self.returned.len();
        if in_field {
            self.refused(says, cx);
        } else {
            let new_in = Some(machine.to_string());
            self.come_back(None, new_in, message, says, window, cx);
        }
        if let Some(back) = self.returned.get_mut(returned) {
            back.open = open;
        } else if let Some(note) = &mut self.note {
            note.open = open;
        }
    }

    /// `message`, for a new session, went to `key`, in the workspace `space`,
    /// by its [`Site`]'s id, or on the machine `on`.
    pub fn sent_to_new(
        &mut self,
        key: SessionKey,
        agent: &Entity<SessionView>,
        message: &Message,
        (space, on): (&str, Option<&str>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_field = on.is_none() || self.start_ended(message, cx);
        self.follow_message(None, key.clone(), agent, message, cx);
        if let Some(way) = self.on_the_way.last_mut() {
            way.new_in = on.map(str::to_string);
        }
        match in_field {
            true => self.clear(message, window, cx),
            false => cx.emit(CommandCenterEvent::Unsent),
        }
        let (says, place) = match on {
            Some(machine) => ("command_center.sent_new_on", self.name_there(machine)),
            None => {
                let mut sites = self.workspaces.iter();
                let site = sites.find(|site| site.id == space).or(self.new_in());
                let name = site.map(|site| site.name.as_str());
                ("command_center.sent_new", name.unwrap_or_default())
            }
        };
        let said = language::text(cx, says).replace("{}", place);
        self.fading = None;
        self.note = Some(Note {
            open: Some(key),
            ..Note::said(said)
        });
        cx.notify();
    }

    /// No session could start for the message, which stays.
    pub fn not_started(&mut self, why: NotTaken, cx: &mut Context<Self>) {
        let why = match why {
            NotTaken::Empty | NotTaken::Unfit(_) => refusal(why, cx),
            _ => language::text(cx, "command_center.refused.new"),
        };
        self.note = Some(Note::refused(why));
        cx.notify();
    }

    /// Go to the question of the session talked to, to answer it.
    fn go_to_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target().filter(|_| self.pressed()) else {
            return;
        };
        let reading = self.asks_in(&talk, cx);
        let was = self.recipient();
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = reading;
            chosen.answered = None;
            chosen.to.subagent = None;
        }
        self.turn(was, cx);
        self.read_agent(true, cx);
        match self.answering() {
            Some(_) => self.focus_message(window, cx),
            None => self.panel_focus.focus(window, cx),
        }
        cx.notify();
    }

    // ── Answering ───────────────────────────────────────────────────────────

    /// The session and the question being read, when it can be answered.
    fn read(&self) -> Option<(Talk, SessionQuestion)> {
        let chosen = self.chosen.as_ref()?;
        if chosen.to.subagent.is_some() {
            return None;
        }
        Some((chosen.to.talk.clone(), chosen.reading.clone()?))
    }

    /// Answer the question being read with one of its options, said as
    /// `words`, and go on to the next session once this one asks no more in
    /// the same go. When it is no longer the one asked, nothing is sent.
    fn answer(
        &mut self,
        answer: UiAnswer,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((talk, question)) = self.read().filter(|_| self.may_act()) else {
            return;
        };
        // One of several is marked: the same list comes again.
        let several = matches!(question.kind, QuestionKind::Several(_));
        let marks = matches!(&answer, UiAnswer::Value(row) if checkbox_option(row).is_some());
        let marks = several && marks;
        let more = marks || self.asks_more(&talk, &question, cx);
        if !self.deliver(&talk, &question, answer, None, window, cx) {
            return;
        }
        if !marks {
            self.went(&talk, words, cx);
        }
        if more {
            self.wait_for_more(&talk, &question, cx);
            // Marking, the keyboard stays on the list.
            if !marks && !self.message_focused(window, cx) {
                self.panel_focus.focus(window, cx);
            }
            return;
        }
        // What is written is for this session: nobody else opens.
        if self.written(cx) {
            if let Some(chosen) = &mut self.chosen {
                chosen.reading = None;
            }
            self.focus_message(window, cx);
            return;
        }
        let next = self.for_you.next_after(&talk.key).cloned();
        self.go_to_next(next, window, cx);
    }

    /// Whether the session of `talk` asks something else after `question` in
    /// the same go.
    fn asks_more(&self, talk: &Talk, question: &SessionQuestion, cx: &App) -> bool {
        let step = self.question_context(&talk.key, question, cx).step;
        step.is_some_and(|(at, of)| at < of)
    }

    /// `question` of `talk`, which is being read, was answered: the next one
    /// takes its place when it comes.
    fn wait_for_more(&mut self, talk: &Talk, question: &SessionQuestion, cx: &App) {
        let (ran, listed) = self.run(&talk.key, cx);
        if let Some(chosen) = &mut self.chosen {
            chosen.reading = Some(question.clone());
            chosen.answered = Some(Answered { ran, listed });
        }
    }

    /// The next question of the same go is here, or won't come: then the next
    /// session opens, unless the user is on something else.
    fn follow_answered(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(talk) = self.target().filter(|_| {
            let chosen = self.chosen.as_ref();
            chosen.is_some_and(|chosen| chosen.answered.is_some())
        }) else {
            return;
        };
        let asks = self.asks_in(&talk, cx);
        let here = self.place(&talk, cx) == Place::Here;
        let (running, listed) = self.run(&talk.key, cx);
        let Some(chosen) = &mut self.chosen else {
            return;
        };
        let over = !here
            || chosen.answered.as_mut().is_some_and(|answered| {
                let gone = answered.listed.is_some() && listed.is_none();
                let over = (answered.ran && !running) || gone;
                answered.ran |= running;
                answered.listed = answered.listed.take().or(listed);
                over
            });
        // Between two of its dialogs the questionnaire itself is what waits:
        // that is no next question.
        let answered = chosen.answered.as_ref();
        let same = answered.and_then(|answered| answered.listed.clone());
        let asks = asks.filter(|asks| Some(&asks.id) != same.as_ref());
        if asks.is_none() && !over {
            return;
        }
        let ends = asks.is_none();
        let title = chosen.reading.take().map(|question| question.title);
        if asks.as_ref().map(|asks| &asks.title) != title.as_ref() {
            self.all_about = false;
            self.panel_scroll.set_offset(Point::default());
        }
        chosen.answered = None;
        chosen.reading = asks;
        if ends && self.waits_here(window, cx) {
            let next = self.for_you.next_after(&talk.key).cloned();
            self.go_to_next(next, window, cx);
        }
    }

    /// Whether the keyboard waits where answers are given, with nothing
    /// written since.
    fn waits_here(&self, window: &Window, cx: &App) -> bool {
        let there =
            self.message_focused(window, cx) || self.panel_focus.contains_focused(window, cx);
        there && !self.written(cx)
    }

    /// Give `answer`, which says what the user `wrote`, if they did, to
    /// `question` of `talk`; when it isn't taken, the note says why.
    fn deliver(
        &mut self,
        talk: &Talk,
        question: &SessionQuestion,
        answer: UiAnswer,
        wrote: Option<&Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.note = None;
        cx.notify();
        if self.unreached(&talk.key, cx) {
            let why = language::text(cx, "command_center.refused.away");
            self.note = Some(Note::refused(why));
            return false;
        }
        let here = self.place(talk, cx) == Place::Here;
        let delivered = here
            && match self.agent(&talk.key) {
                Some(agent) => agent.update(cx, |agent, cx| {
                    agent.answer_question(&question.id, answer, window, cx)
                }),
                None => self.answer_listed(talk, question, answer, wrote, window, cx),
            };
        if !delivered {
            let still = self
                .asks_in(talk, cx)
                .is_some_and(|asks| asks.id == question.id);
            let why = if still {
                "command_center.not_delivered"
            } else {
                "command_center.not_sent"
            };
            self.note = Some(Note::refused(language::text(cx, why)));
        }
        delivered
    }

    /// Send `answer` to the listed `question` of `talk`, by its id, to its
    /// machine's server: whether it went. Only the server knows whether the
    /// agent got it, and says so ([`Self::not_answered`]).
    fn answer_listed(
        &mut self,
        talk: &Talk,
        question: &SessionQuestion,
        answer: UiAnswer,
        wrote: Option<&Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let asks = self.asks(&talk.key, cx);
        let Some(at) = self
            .listed_at(&talk.key)
            .filter(|_| asks.is_some_and(|asks| asks.id == question.id))
        else {
            return false;
        };
        let message = relay::answer_to(&at.1, &question.id, &answer);
        let Some(reply) = remote::ask_session(&at.0, &at.1, &question.id, &message, cx) else {
            return false;
        };
        self.given.insert(at.clone(), question.id.clone());
        let (talk, question, wrote) = (talk.clone(), question.clone(), wrote.cloned());
        cx.spawn_in(window, async move |this, cx| {
            let reply = reply.recv().await.ok();
            if reply.as_ref().is_some_and(|it| it["type"] == "resolved") {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.given.remove(&at);
                // It may have got its tab meanwhile.
                let talk = this.talk_in_tab(&at.0, &at.1, cx).unwrap_or(talk);
                this.not_answered(talk, question, wrote, reply.is_some(), window, cx);
            });
        })
        .detach();
        true
    }

    /// The answer sent to the listed `question` of `talk` didn't get there: its
    /// server `refused` it, or was lost before it said anything. What the user
    /// `wrote` comes back.
    fn not_answered(
        &mut self,
        talk: Talk,
        question: SessionQuestion,
        wrote: Option<Message>,
        refused: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asks = self.asks_in(&talk, cx);
        let still = asks.as_ref().is_some_and(|asks| asks.id == question.id);
        let why = match (refused, still) {
            (false, _) => "command_center.unconfirmed",
            (true, true) => "command_center.not_delivered",
            (true, false) => "command_center.not_sent",
        };
        let why = language::text(cx, why);
        // It said that it went.
        self.note = None;
        if let Some(chosen) = &mut self.chosen
            && chosen.to.talk == talk
            && chosen.answered.take().is_some()
        {
            chosen.reading = asks;
        }
        cx.notify();
        let mut own_words = self.own_words.iter();
        if let Some(at) = own_words.position(|words| words.talk == talk) {
            let words = self.own_words.remove(at);
            self.words_failed(words, why, window, cx);
            return;
        }
        match wrote {
            Some(message) => {
                let to = Recipient {
                    talk,
                    subagent: None,
                };
                self.come_back(Some(to), None, message, why, window, cx);
            }
            // The user may be on another one by now.
            None => {
                let said = format!("{} · {why}", self.title(&talk));
                self.note = Some(Note::refused(said));
            }
        }
    }

    /// The question of `talk` was answered with `words`: the note says so.
    fn went(&mut self, talk: &Talk, words: &str, cx: &mut Context<Self>) {
        let said = language::text(cx, "command_center.sent_answer")
            .replacen("{}", &self.title(talk), 1)
            .replacen("{}", words, 1);
        self.fading = None;
        self.note = Some(Note::said(said));
        self.you_said(&talk.key, What::Reply, words, cx);
    }

    /// Open the `next` session, or the list, still saying what went.
    fn go_to_next(
        &mut self,
        next: Option<SessionKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let went = self.note.take();
        let last = next.is_none();
        self.choose(next, window, cx);
        if last {
            self.focus_message(window, cx);
        }
        self.note = went;
    }

    /// Answer `question` of `talk` with `message`, which is in the field. A list
    /// takes none of it: the words wait for the question that choosing
    /// [`OWN_WORDS`] asks.
    fn answer_written(
        &mut self,
        talk: Talk,
        question: SessionQuestion,
        message: Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = message.words();
        let row = own_words_row(&question);
        let list = row.is_some();
        let more = self.asks_more(&talk, &question, cx);
        let words = row.unwrap_or(&text);
        let answer = UiAnswer::Value(words.into());
        let wrote = (!list).then_some(&message);
        if !self.deliver(&talk, &question, answer, wrote, window, cx) {
            return;
        }
        self.clear(&message, window, cx);
        if !list {
            // Dictated, the user may be on something else by now.
            let reading = self.shows && self.reads(&talk, &question);
            self.went(&talk, &text, cx);
            if !reading {
                return;
            }
            if more {
                self.wait_for_more(&talk, &question, cx);
                return;
            }
            let next = self.for_you.next_after(&talk.key).cloned();
            self.go_to_next(next, window, cx);
            return;
        }
        self.own_words.push(OwnWords {
            ran: self.run(&talk.key, cx).0,
            behind: self.for_you.after(&talk.key).cloned().collect(),
            _agent: self.watch_for_words(&talk, window, cx),
            talk: talk.clone(),
            list: question,
            message,
            more,
        });
        self.pass_own_words(&talk, window, cx);
    }

    /// Have the agent of `talk`, when it has one here, tell when the user's
    /// words may go on.
    fn watch_for_words(
        &self,
        talk: &Talk,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Subscription> {
        let (agent, of) = (self.agent(&talk.key)?, talk.clone());
        Some(cx.observe_in(&agent, window, move |this, _, window, cx| {
            this.pass_own_words(&of, window, cx)
        }))
    }

    /// Give the user's words to the question of `talk` that asks for them.
    /// Once something else is asked, the list is back, the run is over or the
    /// agent stopped, it won't come: the words come back.
    fn pass_own_words(&mut self, talk: &Talk, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.own_words.iter().position(|w| w.talk == *talk) else {
            return;
        };
        let (asks, running, gone) = match self.agent(&talk.key) {
            Some(agent) => {
                let agent = agent.read(cx);
                let gone = agent.stopped() || agent.conversation_shown() != talk.conversation;
                // Between two of its dialogs the feed may still have the list
                // on record: that is no other question.
                let record = agent.on_a_questionnaire();
                let list = &self.own_words[at].list;
                let asks = agent.question().filter(|asks| {
                    asks.kind != QuestionKind::OpenSession
                        || (Some(&asks.id) != record.as_ref() && asks.title != list.title)
                });
                (asks, agent.is_running(), gone)
            }
            None => {
                let there = self.place(talk, cx) == Place::Here && !self.unreached(&talk.key, cx);
                let running = self.run(&talk.key, cx).0;
                (self.asks(&talk.key, cx), running, !there)
            }
        };
        let words = &mut self.own_words[at];
        let over = gone || (words.ran && !running);
        words.ran |= running;
        let why = match &asks {
            None if !over => return,
            Some(asks) if !gone && asks_for_words(&words.list, asks) => {
                let words = self.own_words.remove(at);
                let answer = UiAnswer::Value(words.message.words());
                let wrote = Some(&words.message);
                if self.deliver(talk, asks, answer, wrote, window, cx) {
                    self.words_went(words, window, cx);
                } else if let Some(why) = self.note.take() {
                    self.words_failed(words, why.text, window, cx);
                }
                return;
            }
            // A reconnection brought it back: the choice never got there.
            Some(asks) if asks.id == words.list.id => "command_center.own_words_again",
            _ => "command_center.own_words_lost",
        };
        let words = self.own_words.remove(at);
        self.words_failed(words, language::text(cx, why), window, cx);
    }

    /// Whether the user's words wait for a session with no agent here.
    pub fn own_words_wait(&self) -> bool {
        self.own_words.iter().any(|words| words._agent.is_none())
    }

    /// [`Self::pass_own_words`] for the sessions with no agent here to tell
    /// when. One whose tab was built has it from then on.
    pub fn follow_own_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.own_words.iter().filter(|w| w._agent.is_none());
        let listed: Vec<_> = listed.map(|words| words.talk.clone()).collect();
        for talk in listed {
            let agent = self.watch_for_words(&talk, window, cx);
            let mut own_words = self.own_words.iter_mut();
            if let Some(words) = own_words.find(|words| words.talk == talk) {
                words._agent = agent;
            }
            self.pass_own_words(&talk, window, cx);
        }
    }

    /// The `words` weren't passed on, and `why`.
    fn words_failed(
        &mut self,
        words: OwnWords,
        why: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = Recipient {
            talk: words.talk,
            subagent: None,
        };
        self.come_back(Some(to), None, words.message, why, window, cx);
    }

    fn reads(&self, talk: &Talk, question: &SessionQuestion) -> bool {
        let read = self.read();
        read.is_some_and(|(read, asked)| read == *talk && asked.id == question.id)
    }

    /// The user's `words` reached their question. The next session opens only
    /// while the keyboard waits where they were sent from, with nothing
    /// written since: it comes on its own, and the user may be on something
    /// else by now.
    fn words_went(&mut self, words: OwnWords, window: &mut Window, cx: &mut Context<Self>) {
        let reading = self.reads(&words.talk, &words.list);
        let there = self.waits_here(window, cx);
        self.went(&words.talk, &words.message.words(), cx);
        if !reading {
            return;
        }
        if words.more {
            self.wait_for_more(&words.talk, &words.list, cx);
        } else if there {
            let mut behind = words.behind.iter();
            let next = behind.find(|key| self.for_you.number(key).is_some());
            let next = next.or_else(|| self.for_you.next_after(&words.talk.key));
            let next = next.cloned();
            self.go_to_next(next, window, cx);
        } else if let Some(chosen) = &mut self.chosen {
            chosen.reading = None;
        }
    }

    /// Stop waiting to pass on the words for the list being read, which come
    /// back to be edited.
    fn keep_own_words(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((talk, _)) = self.read().filter(|_| self.pressed()) else {
            return;
        };
        let mut own_words = self.own_words.iter();
        let Some(at) = own_words.position(|words| words.talk == talk) else {
            return;
        };
        let words = self.own_words.remove(at);
        let why = language::text(cx, "command_center.own_words_kept");
        self.words_failed(words, why, window, cx);
        self.focus_message(window, cx);
    }
}

/// Whether `asks` is what choosing [`OWN_WORDS`] of `list` asks: the same
/// again, as a line to write.
fn asks_for_words(list: &SessionQuestion, asks: &SessionQuestion) -> bool {
    takes_own_words(list)
        && asks.title == list.title
        && matches!(asks.kind, QuestionKind::Write { .. })
}

/// Whether `question` is a list that offers to answer in the user's own
/// words.
fn takes_own_words(question: &SessionQuestion) -> bool {
    own_words_row(question).is_some()
}

/// The option of `question`, a list, that asks for the user's own words.
fn own_words_row(question: &SessionQuestion) -> Option<&str> {
    match &question.kind {
        QuestionKind::Choose(options) | QuestionKind::Several(options) => own_words(options),
        _ => None,
    }
}

/// Why a session didn't take a message.
pub(crate) fn refusal(why: NotTaken, cx: &App) -> String {
    language::text(
        cx,
        match why {
            NotTaken::Unfit(why) => return why,
            NotTaken::Empty => "command_center.refused.empty",
            NotTaken::Busy => "command_center.refused.busy",
            NotTaken::OneWaits => "command_center.refused.one_waits",
            NotTaken::Away => "command_center.refused.away",
            NotTaken::Stopped => "command_center.refused.stopped",
        },
    )
}
