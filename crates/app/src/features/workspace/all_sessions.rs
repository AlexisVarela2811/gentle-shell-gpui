//! Every session the app knows, in one list: what the Command center counts,
//! orders and maps, and how each one opens.

use std::collections::{HashMap, hash_map::Entry};

use gentle_core::backend::Backend;
use gentle_core::command_center::{SessionEntry, SessionState, Site, session_state, tell_apart};
use gentle_core::remote_machines::{THIS_MACHINE, Tone};
use pi_rpc::remote::relay::SessionInfo;

use super::*;
use crate::features::backend::for_tab;
use crate::features::remote;
use crate::features::session::command_center::{SubagentState, listed_failure};

/// How a session of [`Workspace::all_sessions`] opens. Once its tab is
/// built, a [`Self::Saved`] session is a [`Self::Pane`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SessionKey {
    /// It runs in this pane.
    Pane(PaneId),
    /// It is the pane at `leaf` of the tab `tab`, not built yet.
    Saved { tab: usize, leaf: usize },
    /// No tab has it: `session` on the machine whose key is `machine`, this
    /// computer's own one also when it is reached by another address.
    Detached { machine: String, session: String },
}

/// A session as it is found, before anything of it is read.
enum Found<'a> {
    Built {
        id: PaneId,
        agent: Entity<SessionView>,
        space: &'a Space,
    },
    Saved {
        tab: usize,
        leaf: usize,
        pane: SavedPane,
        space: &'a Space,
    },
    Detached {
        machine: &'a remote::Machine,
        info: &'a SessionInfo,
    },
}

impl Workspace {
    /// Every session the app knows, each one once: those of the agent tabs,
    /// built or not, in every workspace, then those the servers of this
    /// computer and of the other machines list and no tab has. A machine that
    /// is this computer under another address is this computer. A built
    /// one's state is its session's, unless its tab doesn't follow it
    /// ([`listed_works`]), and any other's what its server listed.
    /// Those of a machine out of reach stay, [`SessionState::Unopened`]: what
    /// they do isn't known. One that closed on its machine is none, though its
    /// tab is still open here.
    /// With them, the open workspaces in their order. Machines and workspaces
    /// called the same say what tells them apart.
    /// Reading them starts, wakes and asks nothing.
    pub(super) fn all_sessions(&self, cx: &App) -> (Vec<SessionEntry<SessionKey>>, Vec<Site>) {
        let found = self.find_sessions(cx).into_iter();
        let mut sessions: Vec<_> = found
            .filter_map(|session| self.session_entry(session, cx))
            .collect();
        let mut spaces: Vec<_> = self.spaces.iter().map(space_site).collect();
        tell_apart(&mut sessions, &mut spaces);
        (sessions, spaces)
    }

    /// How many sessions wait for the user, wherever they run. Every redraw
    /// asks, so it reads only their states.
    pub(super) fn sessions_needing_you(&self, cx: &App) -> usize {
        let found = self.find_sessions(cx).into_iter();
        found
            .filter(|session| match session {
                Found::Built { agent, .. } => {
                    let agent = agent.read(cx);
                    agent.question().is_some() && !agent.out_of_reach(cx)
                }
                Found::Saved { pane, .. } => saved_needs_you(pane, cx),
                Found::Detached { machine, info } => {
                    listed_state(machine, info).0 == SessionState::NeedsYou
                }
            })
            .count()
    }

    fn find_sessions<'a>(&'a self, cx: &'a App) -> Vec<Found<'a>> {
        let machines = remote::get(cx).map_or(&[][..], |state| state.machines());
        let ours = |machine: &str| {
            let mut machines = machines.iter();
            machines.any(|m| m.saved.fingerprint == machine && m.is_this_computer())
        };
        let mut found: Vec<Found> = Vec::new();
        // Where each server session is in `found`, by machine and id.
        let mut held: HashMap<(String, String), usize> = HashMap::new();
        // One of this computer may have two tabs, one by each address, or be
        // in one not built yet too: an open one that is in reach is it. One
        // whose address is cut gives way to what the other address lists.
        let reached = |found: &Found| match found {
            Found::Built { agent, .. } => {
                let agent = agent.read(cx);
                let at = agent.remote_session().map(|at| at.machine.as_str());
                let at = agent.served().map(|_| THIS_MACHINE).or(at);
                // Its own address, not whichever this computer is reached by.
                let cut = machines.iter().any(|machine| {
                    Some(machine.saved.fingerprint.as_str()) == at
                        && machine.is_this_computer()
                        && machine.state != remote::MachineState::Connected
                });
                match agent.out_of_reach(cx) {
                    false => 3,
                    true if !cut => 2,
                    true => 0,
                }
            }
            _ => 1,
        };
        let mut add = |at: Option<(String, String)>, session: Found<'a>| {
            if let Some(at) = at {
                match held.entry(at) {
                    Entry::Occupied(same) => {
                        let same = &mut found[*same.get()];
                        if reached(&session) > reached(same) {
                            *same = session;
                        }
                        return;
                    }
                    Entry::Vacant(new) => new.insert(found.len()),
                };
            }
            found.push(session);
        };
        for space in &self.spaces {
            for tab in &space.tabs {
                match &tab.state {
                    TabState::Built { tree, .. } => {
                        for id in tree.leaves() {
                            let Some(agent) = self.pane_agent(id, cx) else {
                                continue;
                            };
                            let session = agent.read(cx);
                            // Closed on its machine: only its tab is left.
                            if session
                                .remote_session()
                                .is_some_and(|at| closed_there(at, cx))
                            {
                                continue;
                            }
                            let served = session.served().map(|id| (THIS_MACHINE, id));
                            let at = session.remote_session();
                            let follows = at.map(|at| match at.machine.as_str() {
                                machine if ours(machine) => (THIS_MACHINE, at.session.as_str()),
                                machine => (machine, at.session.as_str()),
                            });
                            let at = served.or(follows);
                            let at = at.map(|(machine, id)| (machine.to_owned(), id.to_owned()));
                            add(at, Found::Built { id, agent, space });
                        }
                    }
                    TabState::Unbuilt(saved) => {
                        for (leaf, pane) in saved.layout.leaves().into_iter().enumerate() {
                            if pane.kind != PaneKind::Agent {
                                continue;
                            }
                            let at = pane.served.clone().map(|id| (THIS_MACHINE.into(), id));
                            let tab = tab.id;
                            let saved = Found::Saved {
                                tab,
                                leaf,
                                pane,
                                space,
                            };
                            add(at, saved);
                        }
                    }
                }
            }
        }
        // This computer's own sessions wait for its server to be back.
        let here = remote::this_computer(cx)
            .filter(|machine| machine.state == remote::MachineState::Connected);
        let others = machines
            .iter()
            .filter(|machine| !machine.is_this_computer());
        for machine in here.into_iter().chain(others) {
            for info in &machine.sessions {
                let at = (machine_key(machine).to_owned(), info.id.clone());
                add(Some(at), Found::Detached { machine, info });
            }
        }
        found
    }

    fn session_entry(&self, session: Found, cx: &App) -> Option<SessionEntry<SessionKey>> {
        match session {
            Found::Built { id, agent, space } => self.built_session(id, &agent, space, cx),
            Found::Saved {
                tab,
                leaf,
                pane,
                space,
            } => {
                let (state, asked_at) = saved_state(&pane, cx);
                let failed = state == SessionState::Failed;
                let info = listed_here(&pane, cx).filter(|_| failed);
                Some(SessionEntry {
                    key: SessionKey::Saved { tab, leaf },
                    title: sidebars::saved_title(&pane, cx).to_string(),
                    machine: None,
                    workspace: space_site(space),
                    state,
                    failure: info.map(|(_, info)| listed_failure(info, cx)),
                    running_subagents: 0,
                    subagents: 0,
                    asked_at,
                    since: asked_at,
                    about: Vec::new(),
                })
            }
            Found::Detached { machine, info } => {
                let here = machine.is_this_computer();
                let workspace = if here {
                    self.workspace_holding(info.cwd.as_deref())
                        .map(|index| space_site(&self.spaces[index]))
                } else {
                    self.machine_session_place(machine, info, cx)
                };
                let (state, asked_at) = listed_state(machine, info);
                let failed = state == SessionState::Failed;
                Some(SessionEntry {
                    key: SessionKey::Detached {
                        machine: machine_key(machine).to_owned(),
                        session: info.id.clone(),
                    },
                    title: info.title.clone(),
                    machine: (!here).then(|| machine_site(machine)),
                    workspace: workspace.unwrap_or_else(|| other_folders(cx)),
                    state,
                    failure: failed.then(|| listed_failure(info, cx)),
                    running_subagents: 0,
                    subagents: 0,
                    asked_at,
                    since: asked_at,
                    about: Vec::new(),
                })
            }
        }
    }

    /// The session of pane `id`, whose agent is `agent` (a canvas's is the
    /// one floating in it).
    fn built_session(
        &self,
        id: PaneId,
        agent: &Entity<SessionView>,
        space: &Space,
        cx: &App,
    ) -> Option<SessionEntry<SessionKey>> {
        let pane = self.panes.get(&id)?;
        let session = agent.read(cx);
        let far = session
            .remote_session()
            .filter(|at| at.machine != THIS_MACHINE);
        let machine = far.and_then(|at| {
            let mut machines = remote::get(cx)?.machines().iter();
            machines.find(|m| m.saved.fingerprint == at.machine)
        });
        // Another machine's session lists under that machine, not here; one
        // of this computer followed by another address lists here.
        let away = far.filter(|_| !machine.is_some_and(remote::Machine::is_this_computer));
        let unreached = session.out_of_reach(cx);
        let question = session.question().filter(|_| !unreached);
        let listed_works = listed_works(session, cx);
        let works = listed_works.unwrap_or_else(|| session.busy());
        let failure = session.failure(cx).filter(|_| !works);
        let subagents = session.subagents();
        let running = subagents
            .iter()
            .filter(|helper| helper.state == SubagentState::Running)
            .count();
        Some(SessionEntry {
            key: SessionKey::Pane(id),
            title: far.map_or_else(|| pane.title.to_string(), |at| at.title.clone()),
            machine: away.map(|at| {
                machine.map_or_else(
                    // Not in the list any more: as it was called.
                    || Site {
                        id: at.machine.clone(),
                        name: at.machine_name.clone(),
                        at: String::new(),
                        os: None,
                    },
                    machine_site,
                )
            }),
            workspace: match away {
                Some(at) => machine
                    .and_then(|machine| {
                        let info = machine.sessions.iter().find(|s| s.id == at.session)?;
                        self.machine_session_place(machine, info, cx)
                    })
                    .unwrap_or_else(|| other_folders(cx)),
                None => {
                    // Its tab may be in any workspace.
                    let listed = far.and_then(|at| {
                        let info = machine?.sessions.iter().find(|s| s.id == at.session)?;
                        self.workspace_holding(info.cwd.as_deref())
                    });
                    space_site(listed.map_or(space, |index| &self.spaces[index]))
                }
            },
            state: if unreached && far.is_some() && listed_works != Some(true) {
                SessionState::Unopened
            } else {
                session_state(
                    question.is_some(),
                    works,
                    failure.is_some(),
                    pane.done_unseen,
                    session.listed_asleep(cx),
                    running,
                    session.message_waits(),
                )
            },
            failure,
            running_subagents: running,
            subagents: subagents.len(),
            asked_at: question.as_ref().map(|question| question.asked_at),
            since: question.and_then(|question| question.since),
            about: Vec::new(),
        })
    }

    /// Show the session `key` names: the tab that has it, else a new one
    /// that follows it. Nothing happens when it is gone.
    pub(super) fn open_by_key(
        &mut self,
        key: &SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            SessionKey::Pane(pane) => self.reveal_pane(*pane, window, cx),
            SessionKey::Saved { tab, leaf } => {
                let mut tabs = self.spaces.iter_mut().flat_map(|space| &mut space.tabs);
                if let Some(TabState::Unbuilt(saved)) = tabs
                    .find(|found| found.id == *tab)
                    .map(|found| &mut found.state)
                {
                    saved.focused = *leaf;
                }
                self.go_to_tab(*tab, window, cx);
            }
            SessionKey::Detached { machine, session } => {
                if let Some(at) = session_ref(machine, session, cx) {
                    self.on_open_remote_session(&remote::OpenSession(at), window, cx);
                }
            }
        }
    }

    /// Give the session `key` names its tab, behind what is shown; it stays
    /// without one when it is gone.
    pub(super) fn open_behind(
        &mut self,
        key: &SessionKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            SessionKey::Pane(_) => {}
            SessionKey::Saved { tab, .. } => {
                let place = self.spaces.iter().enumerate().find_map(|(space, found)| {
                    let at = found.tabs.iter().position(|found| found.id == *tab)?;
                    Some((space, at))
                });
                if let Some((space, tab)) = place {
                    self.ensure_tab_built(space, tab, window, cx);
                }
            }
            SessionKey::Detached { machine, session } => {
                if let Some(at) = session_ref(machine, session, cx) {
                    self.open_relay_session_behind(at, window, cx);
                }
            }
        }
    }

    /// Follow, in its tab behind what is shown, an agent this computer's server
    /// runs, when no tab follows one yet: after the app opens again none is
    /// built. It starts and wakes none.
    pub(super) fn follow_one_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut agents = self.panes.keys().filter_map(|id| self.pane_agent(*id, cx));
        let follows = agents.any(|agent| {
            let agent = agent.read(cx);
            agent.started() && !agent.stopped() && agent.runs_here()
        });
        if follows {
            return;
        }
        let awake = |pane: SavedPane| {
            // Where new agents run elsewhere its tab would start one there.
            if !matches!(for_tab(&pane.cwd), Backend::Local) {
                return None;
            }
            let (machine, info) = listed_here(&pane, cx)?;
            let (state, _) = listed_state(machine, info);
            use SessionState::{Idle, NeedsYou, Working};
            matches!(state, Idle | NeedsYou | Working).then(|| info.id.clone())
        };
        let found = self.spaces.iter().enumerate().find_map(|(space, found)| {
            found.tabs.iter().enumerate().find_map(|(tab, found)| {
                let panes = found.state.unbuilt()?.layout.leaves();
                Some((space, tab, panes.into_iter().find_map(awake)?))
            })
        });
        let Some((space, tab, served)) = found else {
            return;
        };
        self.ensure_tab_built(space, tab, window, cx);
        let mut agents = self.sessions().into_iter();
        if let Some(agent) = agents.find(|agent| agent.read(cx).served() == Some(&served)) {
            agent.update(cx, |agent, cx| agent.ensure_started(window, cx));
        }
    }
}

/// The key of the sessions of `machine`: this computer has one, by whichever
/// of its addresses it is reached.
pub(super) fn machine_key(machine: &remote::Machine) -> &str {
    if machine.is_this_computer() {
        THIS_MACHINE
    } else {
        &machine.saved.fingerprint
    }
}

/// The machine that lists the sessions of the one whose key is `machine`:
/// this computer's have one list, by whichever of its addresses.
pub(super) fn lists<'a>(machine: &str, cx: &'a App) -> Option<&'a remote::Machine> {
    let mut machines = remote::get(cx)?.machines().iter();
    let machine = machines.find(|m| m.saved.fingerprint == machine)?;
    if machine.is_this_computer() {
        remote::this_computer(cx)
    } else {
        Some(machine)
    }
}

/// Whether `at` closed on its machine, which is connected and doesn't list it.
pub(super) fn closed_there(at: &remote::SessionRef, cx: &App) -> bool {
    lists(&at.machine, cx).is_some_and(|machine| {
        machine.sessions_known() && machine.sessions.iter().all(|info| info.id != at.session)
    })
}

/// `session` as the machine whose key is `machine` lists it.
pub(super) fn session_ref(machine: &str, session: &str, cx: &App) -> Option<remote::SessionRef> {
    let machine = lists(machine, cx)?;
    let info = machine.sessions.iter().find(|s| s.id == session)?;
    Some(remote::SessionRef {
        machine: machine.saved.fingerprint.clone(),
        machine_name: machine.saved.name.clone(),
        session: info.id.clone(),
        title: info.title.clone(),
    })
}

/// A workspace of this computer.
pub(super) fn space_site(space: &Space) -> Site {
    let root = space.root.to_string_lossy();
    Site::folder(format!("space:{}", space.id), space.name.clone(), &root)
}

pub(super) fn machine_site(machine: &remote::Machine) -> Site {
    Site {
        id: machine.saved.fingerprint.clone(),
        name: machine.saved.name.clone(),
        at: machine.saved.address(),
        os: machine.os().map(str::to_string),
    }
}

/// Where a session runs when no workspace holds its folder, as the sidebar
/// says it.
fn other_folders(cx: &App) -> Site {
    Site {
        id: "other".into(),
        name: language::text(cx, "workspace.sidebar.other_folders"),
        at: String::new(),
        os: None,
    }
}

/// What the session of `pane`, saved in a tab not built yet, does and since
/// when it asks, as this computer's server last listed it. With nothing going
/// on there, its last turn isn't known until its tab is opened.
fn saved_state(pane: &SavedPane, cx: &App) -> (SessionState, Option<u64>) {
    match listed_here(pane, cx).map(|(machine, info)| listed_state(machine, info)) {
        None | Some((SessionState::Idle, _)) => (SessionState::Unopened, None),
        Some(listed) => listed,
    }
}

/// The session of `pane` as this computer's server last listed it.
fn listed_here<'a>(
    pane: &SavedPane,
    cx: &'a App,
) -> Option<(&'a remote::Machine, &'a SessionInfo)> {
    let id = pane.served.as_deref()?;
    let machine = remote::this_computer(cx)?;
    let info = machine.sessions.iter().find(|info| info.id == id)?;
    Some((machine, info))
}

/// Whether `session` works as its server lists it, while its tab doesn't
/// follow it: never started, or left out when its machine came back. None
/// when the tab follows it, or its server says nothing of it now.
fn listed_works(session: &SessionView, cx: &App) -> Option<bool> {
    if session.started() && !session.reconnecting() {
        return None;
    }
    let far = session.remote_session();
    let far = far.map(|at| (at.machine.as_str(), at.session.as_str()));
    let (machine, id) = session.served().map(|id| (THIS_MACHINE, id)).or(far)?;
    let machine = lists(machine, cx).filter(|machine| machine.sessions_known())?;
    let info = machine.sessions.iter().find(|info| info.id == id)?;
    Some(listed_state(machine, info).0 == SessionState::Working)
}

/// Whether the session of `pane`, in a tab not built yet, failed.
pub(super) fn saved_failed(pane: &SavedPane, cx: &App) -> bool {
    saved_state(pane, cx).0 == SessionState::Failed
}

/// Whether the session of `pane`, in a tab not built yet, waits for the user.
pub(super) fn saved_needs_you(pane: &SavedPane, cx: &App) -> bool {
    saved_state(pane, cx).0 == SessionState::NeedsYou
}

/// What `machine` lists its session `info` as doing, and since when it asks.
/// Out of reach, nothing it listed is known to go on.
fn listed_state(machine: &remote::Machine, info: &SessionInfo) -> (SessionState, Option<u64>) {
    if machine.state != remote::MachineState::Connected {
        return (SessionState::Unopened, None);
    }
    let state = match machine.status(info).map(|status| status.tone) {
        Some(Tone::Waiting) => SessionState::NeedsYou,
        Some(Tone::Error) => SessionState::Failed,
        Some(Tone::Working) => SessionState::Working,
        Some(Tone::Asleep) => SessionState::Asleep,
        Some(Tone::Quiet) | None => SessionState::Idle,
    };
    let asks = state == SessionState::NeedsYou;
    (state, info.since.filter(|_| asks))
}

#[cfg(all(test, unix))]
pub(super) mod tests {
    use std::cell::Cell;
    use std::os::unix::net::UnixStream;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use gentle_core::command_center::SessionState;
    use gentle_core::remote_machines::{SshAddress, THIS_MACHINE};
    use gentle_core::tab_attention::TabStatus;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use pi_rpc::remote::relay::{self, Activity, SessionInfo};
    use pi_rpc::remote::{Connection, Stream, plain};
    use pi_rpc::{Incoming, UiMethod, UiRequest};
    use serde_json::{Value, json};

    use super::super::command_center::tests::{
        act, at_home, change_saved, entry, heard, launched, nodes, restored,
    };
    use super::super::{SessionEvent, SessionView, Workspace, language};
    use super::SessionKey;
    use crate::features::remote::{self, SavedMachine};
    use crate::features::session::InertTestBackend;

    pub(in super::super) fn pair() -> (Connection, Connection) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        (
            Connection::plain(Stream::Unix(ours), "server".into()).unwrap(),
            Connection::plain(Stream::Unix(theirs), "app".into()).unwrap(),
        )
    }

    pub(in super::super) fn listed(id: &str, activity: Activity, cwd: Option<&str>) -> SessionInfo {
        SessionInfo {
            activity: Some(activity),
            since: Some(7),
            cwd: cwd.map(str::to_owned),
            ..SessionInfo::named(id, id)
        }
    }

    /// Where the settings are, the other machine, and the servers' ends.
    pub(in super::super) type Served = (crate::TestDir, SavedMachine, [Connection; 2]);

    /// This computer's server lists `here` and the machine `box`'s lists
    /// `there`. The connections are the servers' ends.
    pub(in super::super) fn serve(
        here: Vec<SessionInfo>,
        there: Vec<SessionInfo>,
        cx: &mut VisualTestContext,
    ) -> Served {
        // The connections read on their own threads.
        cx.executor().allow_parking();
        let dir = crate::TestDir::new();
        let saved = SavedMachine::over_ssh(&SshAddress::parse("ssh://me@box").unwrap());
        let ((ours, first), (theirs, second)) = (pair(), pair());
        cx.update(|_, cx| {
            let (store, home) = (dir.0.join("settings.json"), dir.0.join("remote"));
            remote::load(Some(store), Some(home), false, cx);
            remote::serve_machine(saved.clone(), theirs, &plain::hello(), there, cx);
            remote::serve_this_machine(ours, here, cx);
        });
        (dir, saved, [first, second])
    }

    fn temp() -> String {
        std::env::temp_dir().to_string_lossy().into_owned()
    }

    /// S1, L15: the tabs not built yet, and the sessions the servers list
    /// without a tab, here and on another machine, count too, each session
    /// once. Reading them starts nothing and asks nobody.
    #[gpui_kit::test]
    fn every_known_session_is_listed_once_and_counts(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        let asleep = SessionInfo {
            hibernated: true,
            ..listed("off", Activity::Idle, Some("/srv/app"))
        };
        let inside = temp();
        let (_dir, other_machine, servers) = serve(
            vec![
                listed("asks", Activity::Waiting, Some(&inside)),
                listed("quiet", Activity::Idle, Some(&inside)),
                listed("loose", Activity::Waiting, Some(&inside)),
                listed("elsewhere", Activity::Working, Some("/no/workspace")),
            ],
            vec![listed("far", Activity::Waiting, None), asleep],
            &mut cx,
        );
        act(&workspace, &mut cx, |ws, _, cx| {
            change_saved(ws, 11, |pane| pane.served = Some("asks".into()));
            change_saved(ws, 12, |pane| pane.served = Some("quiet".into()));
            cx.notify();
        });

        let tab = |tab| SessionKey::Saved { tab, leaf: 0 };
        let detached = |machine: &str, session: &str| SessionKey::Detached {
            machine: machine.into(),
            session: session.into(),
        };
        let there = other_machine.fingerprint.as_str();
        workspace.read_with(&cx, |ws, cx| {
            use SessionState::{Asleep, NeedsYou, Unopened, Working};
            let other = language::text(cx, "workspace.sidebar.other_folders");
            let on_box = Some(other_machine.name.clone());
            let found: Vec<_> = ws
                .all_sessions(cx)
                .0
                .into_iter()
                .map(|e| {
                    let machine = e.machine.map(|machine| machine.name);
                    (e.key, machine, e.workspace.name, e.state, e.asked_at)
                })
                .collect();
            let (a, b): (String, String) = ("A".into(), "B".into());
            assert_eq!(
                found,
                [
                    (tab(11), None, a.clone(), NeedsYou, Some(7)),
                    (tab(12), None, a.clone(), Unopened, None),
                    (tab(21), None, b, Unopened, None),
                    (detached(THIS_MACHINE, "loose"), None, a, NeedsYou, Some(7)),
                    (
                        detached(THIS_MACHINE, "elsewhere"),
                        None,
                        other.clone(),
                        Working,
                        None
                    ),
                    (
                        detached(there, "far"),
                        on_box.clone(),
                        other,
                        NeedsYou,
                        Some(7)
                    ),
                    (detached(there, "off"), on_box, "app".into(), Asleep, None),
                ]
            );
            assert_eq!(ws.sessions_needing_you(cx), 3);
            // Its tab's dot says it, in every presentation, and its workspace.
            for tab in ws.sidebar_tabs(0, cx) {
                assert_eq!(tab.needs_you, tab.id == 11, "tab {}", tab.id);
            }
            let strip = |tab: usize| ws.strip_status(&ws.spaces[0].tabs[tab], cx);
            assert_eq!((strip(0), strip(1)), (Some(TabStatus::NeedsYou), None));
            assert_eq!(ws.space_activity(&ws.spaces[0], cx).needs_you, 1);
        });
        assert_eq!(entry(&mut cx).0, "Command center · 3 sessions need you");
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
        for server in &servers {
            assert!(server.incoming().try_recv().is_err(), "asked a server");
        }

        // Built, it counts by what its session asks: nothing.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.ensure_tab_built(0, 0, window, cx)
        });
        workspace.read_with(&cx, |ws, cx| {
            let (found, _) = ws.all_sessions(cx);
            assert_eq!(found.len(), 7, "still once");
            assert!(matches!(found[0].key, SessionKey::Pane(_)));
            assert_eq!(ws.sessions_needing_you(cx), 2);
        });
    }

    /// A session of this computer saved in a tab not built yet and open in
    /// another one, by this computer's other address, is the open one.
    #[gpui_kit::test]
    fn an_open_tab_wins_over_one_not_built(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let one = || vec![listed("one", Activity::Waiting, Some(&temp()))];
        let (_dir, mac, _servers) = serve(one(), one(), &mut cx);
        let mut hello = plain::hello();
        hello["instance"] = json!("run");
        let _ends = [THIS_MACHINE, &mac.fingerprint].map(|machine| {
            let (app, server) = pair();
            cx.update(|_, cx| remote::reconnect(machine, Some(app), &hello, cx));
            server
        });
        let at = remote::SessionRef {
            machine: mac.fingerprint.clone(),
            machine_name: mac.name.clone(),
            session: "one".into(),
            title: "one".into(),
        };
        let open = act(&workspace, &mut cx, |ws, window, cx| {
            change_saved(ws, 11, |pane| pane.served = Some("one".into()));
            ws.on_open_remote_session(&remote::OpenSession(at), window, cx);
            ws.focused_pane().unwrap()
        });
        workspace.read_with(&cx, |ws, cx| {
            let found = ws.all_sessions(cx).0.into_iter();
            let keys: Vec<_> = found.map(|entry| entry.key).collect();
            let tab = |tab| SessionKey::Saved { tab, leaf: 0 };
            assert_eq!(keys, [SessionKey::Pane(open), tab(12), tab(21)]);
        });
    }

    /// The Command center's list, as a screen reader hears it.
    fn rows(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        act(workspace, cx, |_, _, cx| cx.notify());
        let mut rows = nodes("command-center-row", cx);
        rows.sort_by_key(|row| row["element_id"].as_str().unwrap().to_owned());
        let label = |row: &Value| row["aria"]["label"].as_str().unwrap().to_owned();
        rows.iter().map(label).collect()
    }

    /// A tab attached to its session: the questions `waiting` there come
    /// with the snapshot, and `live` once its agent went on.
    fn attached(
        tab: &Entity<SessionView>,
        waiting: &[&str],
        live: &[&str],
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) {
        let ask = |id: &&str| {
            Incoming::Ui(UiRequest {
                id: id.to_string(),
                timeout: None,
                method: UiMethod::Confirm {
                    title: "Push?".into(),
                    message: "To main".into(),
                },
            })
        };
        let snapshot = json!({"type": pi_rpc::remote::SNAPSHOT, "messages": [],
            "state": {"isStreaming": true}});
        let mut records = vec![Incoming::Event(snapshot)];
        records.extend(waiting.iter().map(ask));
        if !live.is_empty() {
            records.push(Incoming::Event(json!({"type": "agent_start"})));
        }
        records.extend(live.iter().map(ask));
        act(workspace, cx, |_, window, cx| {
            tab.update(cx, |tab, cx| tab.handle_batch(records, window, cx))
        });
    }

    fn resolved(
        tab: &Entity<SessionView>,
        id: &str,
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) {
        let record = json!({"type": pi_rpc::remote::RESOLVED, "id": id});
        act(workspace, cx, |_, window, cx| {
            tab.update(cx, |tab, cx| {
                tab.handle_batch([Incoming::Event(record)], window, cx)
            })
        });
    }

    /// Two sessions that wait, not open yet: the older one, at 7, and the
    /// newer one, at 9, on this computer or on another machine. Their keys,
    /// and what tells the older one's row.
    fn two_waiting(
        there: bool,
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> (Served, [SessionKey; 2], fn(&str) -> bool) {
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1500.), gpui_kit::px(1000.)));
        let inside = temp();
        let older = listed("older", Activity::Waiting, Some(&inside));
        let newer = SessionInfo {
            since: Some(9),
            ..listed("newer", Activity::Waiting, Some(&inside))
        };
        let (listed, none) = (vec![newer, older], Vec::new());
        let (here, away) = if there {
            (none, listed)
        } else {
            (listed, none)
        };
        let served = serve(here, away, cx);
        let keys = if there {
            ["older", "newer"].map(|session| SessionKey::Detached {
                machine: served.1.fingerprint.clone(),
                session: session.into(),
            })
        } else {
            act(workspace, cx, |ws, _, _| {
                change_saved(ws, 11, |pane| pane.served = Some("older".into()));
                change_saved(ws, 21, |pane| pane.served = Some("newer".into()));
            });
            [11, 21].map(|tab| SessionKey::Saved { tab, leaf: 0 })
        };
        // The older one's tab is in A, the newer one's in B.
        let older: fn(&str) -> bool = if there {
            // Not the "Other folders" both are in.
            |row| row.contains(" older")
        } else {
            |row| format!("{row},").contains(" A,")
        };
        (served, keys, older)
    }

    /// The tab of `key`, opened from the Command center.
    pub(in super::super) fn opened(
        key: &SessionKey,
        workspace: &Entity<Workspace>,
        cx: &mut VisualTestContext,
    ) -> Entity<SessionView> {
        let tab = act(workspace, cx, |ws, window, cx| {
            ws.open_by_key(key, window, cx);
            ws.active_session().unwrap()
        });
        act(workspace, cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        tab
    }

    /// S5: opening the session that waits the longest and going back without
    /// answering leaves it first. What it asks from then on is as late as it
    /// comes.
    #[gpui_kit::test]
    fn opening_a_session_keeps_since_when_it_waits(cx: &mut TestAppContext) {
        for there in [false, true] {
            let (workspace, mut cx, _) = launched(cx);
            let (_served, keys, older) = two_waiting(there, &workspace, &mut cx);
            let listed = rows(&workspace, &mut cx);
            assert!(listed.len() == 2 && older(&listed[0]), "{listed:?}");

            let tab = opened(&keys[0], &workspace, &mut cx);
            attached(&tab, &["q", "q2"], &[], &workspace, &mut cx);
            let listed = rows(&workspace, &mut cx);
            assert!(listed.len() == 2 && older(&listed[0]), "{listed:?}");
            let asked = |tab: &Entity<SessionView>, cx: &VisualTestContext| {
                tab.read_with(cx, |tab, _| tab.question().unwrap().asked_at)
            };
            let since = |tab: &Entity<SessionView>, cx: &VisualTestContext| {
                tab.read_with(cx, |tab, _| tab.question().unwrap().since)
            };
            assert_eq!((asked(&tab, &cx), since(&tab, &cx)), (7, Some(7)));
            resolved(&tab, "q", &workspace, &mut cx);
            assert!(asked(&tab, &cx) > 9, "the first one's time");
            assert_eq!(
                since(&tab, &cx),
                None,
                "it waited before, who knows since when"
            );
            let listed = rows(&workspace, &mut cx);
            assert!(older(&listed[1]), "{listed:?}");

            // Its server still lists what waited before.
            let tab = opened(&keys[1], &workspace, &mut cx);
            attached(&tab, &[], &["live"], &workspace, &mut cx);
            assert!(asked(&tab, &cx) > 9, "a live one's own time");
            assert_eq!(since(&tab, &cx), Some(asked(&tab, &cx)));
        }
    }

    /// S5: a session put off stays last once its tab is built.
    #[gpui_kit::test]
    fn later_stays_when_the_tab_is_built(cx: &mut TestAppContext) {
        for there in [false, true] {
            let (workspace, mut cx, _) = launched(cx);
            let (_served, keys, older) = two_waiting(there, &workspace, &mut cx);
            rows(&workspace, &mut cx);
            let first = cx.debug_bounds("command-center-row-1").unwrap().center();
            cx.simulate_click(first, gpui_kit::Modifiers::none());
            act(&workspace, &mut cx, |ws, window, cx| {
                let (view, _) = ws.command_center.as_ref().unwrap();
                view.update(cx, |view, cx| view.later(window, cx));
            });
            let listed = rows(&workspace, &mut cx);
            assert!(older(&listed[1]), "{listed:?}");
            let tab = opened(&keys[0], &workspace, &mut cx);
            attached(&tab, &["q"], &[], &workspace, &mut cx);
            let listed = rows(&workspace, &mut cx);
            assert!(listed.len() == 2 && older(&listed[1]), "{listed:?}");
        }
    }

    /// S3, S8: the map shows the sessions with no tab as their servers list
    /// them, by machine and folder. Finding, unfolding and choosing them asks
    /// no server and starts no agent.
    #[gpui_kit::test]
    fn the_map_only_reads_what_servers_list(cx: &mut TestAppContext) {
        let (workspace, mut cx, started) = launched(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1500.), gpui_kit::px(1000.)));
        let asleep = SessionInfo {
            hibernated: true,
            ..listed("off", Activity::Idle, None)
        };
        let quiet = ["first", "second", "third"].map(|id| listed(id, Activity::Idle, None));
        let mut there = vec![listed("far", Activity::Waiting, None), asleep];
        there.extend(quiet);
        let here = vec![listed("loose", Activity::Working, Some(&temp()))];
        let (_dir, _machine, servers) = serve(here, there, &mut cx);
        let heard_of = |kind: &str, cx: &mut VisualTestContext| {
            act(&workspace, cx, |_, _, cx| cx.notify());
            let label = |row: &Value| row["aria"]["label"].as_str().unwrap().to_owned();
            let mut heard: Vec<_> = nodes(kind, cx).iter().map(label).collect();
            heard.sort();
            heard
        };
        let click = |part: &'static str, cx: &mut VisualTestContext| {
            let at = cx.debug_bounds(part).expect(part).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            act(&workspace, cx, |_, _, cx| cx.notify());
        };
        let machines = heard_of("command-center-machine", &mut cx);
        let system = match std::env::consts::OS {
            "macos" => "macOS",
            _ => "Linux",
        };
        let here = format!("This computer, {system}, 4 sessions");
        assert_eq!(machines, [here.as_str(), "box, 5 sessions"]);
        let cards = heard_of("command-center-card", &mut cx);
        assert_eq!(cards.len(), 8, "{cards:?}");
        assert!(cards[0].starts_with("1. far, needs you · "), "{cards:?}");
        assert!(cards[0].ends_with(", Other folders"), "{cards:?}");
        for card in ["loose, working, A", "first, idle, Other folders"] {
            assert!(cards.contains(&card.into()), "{cards:?}");
        }
        assert_eq!(heard_of("command-center-fold", &mut cx), ["Show 1 asleep"]);
        click("command-center-fold-box", &mut cx);
        let pills = heard_of("command-center-pill", &mut cx);
        assert!(
            pills.contains(&"off, asleep, Other folders".into()),
            "{pills:?}"
        );
        click("command-center-find", &mut cx);
        cx.simulate_input("off");
        assert_eq!(
            heard_of("command-center-card", &mut cx),
            ["off, asleep, Other folders"]
        );
        // How many there are is of all of them, not of the ones found.
        assert!(heard(&mut cx).contains("9 sessions · 2 machines"));
        click("command-center-card-5", &mut cx);
        assert!(heard(&mut cx).contains("Load it to read it here"));
        assert!(at_home(&workspace, &mut cx));
        assert_eq!(started.get(), 0);
        for server in &servers {
            assert!(server.incoming().try_recv().is_err(), "asked a server");
        }
    }

    /// What the map says of its machines and of its sessions, all of them
    /// unfolded, as a screen reader hears it.
    fn mapped(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        act(workspace, cx, |_, _, cx| cx.notify());
        let label = |row: &Value| row["aria"]["label"].as_str().unwrap().to_owned();
        for fold in ["command-center-fold-here", "command-center-fold-box"] {
            let folded = nodes("command-center-fold", cx);
            if let Some(at) = cx.debug_bounds(fold)
                && folded.iter().any(|fold| label(fold).starts_with("Show"))
            {
                cx.simulate_click(at.center(), gpui_kit::Modifiers::none());
                act(workspace, cx, |_, _, cx| cx.notify());
            }
        }
        let kinds = ["machine", "card", "pill"].map(|kind| format!("command-center-{kind}"));
        let mut heard: Vec<_> = kinds.iter().flat_map(|kind| nodes(kind, cx)).collect();
        heard.drain(..).map(|row| label(&row)).collect()
    }

    /// S3, L34: two machines with one name are two machines, and every place
    /// that names one says which. A box says its system when its server did.
    #[gpui_kit::test]
    fn two_machines_with_one_name_are_told_apart(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1500.), gpui_kit::px(1000.)));
        let there = vec![listed("first", Activity::Waiting, Some("/srv/app"))];
        let (_dir, first, _servers) = serve(Vec::new(), there, &mut cx);
        let address = SshAddress::parse("ssh://me@elsewhere").unwrap();
        let mut second = SavedMachine::over_ssh(&address);
        second.name = first.name.clone();
        let (ours, _theirs) = pair();
        cx.update(|_, cx| {
            let there = vec![listed("second", Activity::Idle, Some("/srv/app"))];
            let mut hello = plain::hello();
            hello["os"] = json!("windows");
            remote::serve_machine(second, ours, &hello, there, cx)
        });
        let heard = mapped(&workspace, &mut cx);
        for machine in [
            "box (me@box), 1 session",
            "box (me@elsewhere), Windows, 1 session",
        ] {
            assert!(heard.contains(&machine.to_string()), "{heard:?}");
        }
        let first = heard.iter().find(|row| row.starts_with("1. first, "));
        assert!(first.unwrap().ends_with(", app"), "{heard:?}");
        let listed = rows(&workspace, &mut cx);
        assert!(listed[0].starts_with("1. first, box (me@box) · app, "));
        let click = |cx: &mut VisualTestContext, part: &'static str| {
            let at = cx.debug_bounds(part).expect(part).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            act(&workspace, cx, |_, _, cx| cx.notify());
        };
        click(&mut cx, "command-center-target");
        assert!(heard_in(&mut cx, "second · box (me@elsewhere) · app"));
        click(&mut cx, "command-center-target-4");
        assert!(heard_in(&mut cx, "\"box (me@elsewhere) · app\""), "context");
    }

    fn heard_in(cx: &mut VisualTestContext, words: &str) -> bool {
        heard(cx).contains(words)
    }

    /// L34: two folders with one name on a machine are two projects, and each
    /// session says which one is its own.
    #[gpui_kit::test]
    fn two_folders_with_one_name_are_told_apart(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1500.), gpui_kit::px(1400.)));
        let sessions = ["a", "b"].map(|client| {
            let folder = format!("/srv/client-{client}/api");
            listed(client, Activity::Idle, Some(&folder))
        });
        let (_dir, _machine, _servers) = serve(Vec::new(), sessions.into(), &mut cx);
        let heard = mapped(&workspace, &mut cx);
        for session in ["a, idle, api (client-a)", "b, idle, api (client-b)"] {
            assert!(heard.contains(&session.to_string()), "{heard:?}");
        }
    }

    /// L34: two workspaces of this computer with one name are two too, also
    /// as the one a new session opens in.
    #[gpui_kit::test]
    fn two_workspaces_with_one_name_are_told_apart(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1500.), gpui_kit::px(1000.)));
        act(&workspace, &mut cx, |ws, _, _| {
            for (space, folder) in ws.spaces.iter_mut().zip(["/work/one/api", "/work/two/api"]) {
                space.name = "api".into();
                space.root = folder.into();
            }
        });
        let ours = |heard: &[String], project: &str| {
            let project = format!(", {project}");
            heard.iter().filter(|row| row.ends_with(&project)).count()
        };
        let heard = mapped(&workspace, &mut cx);
        assert_eq!(ours(&heard, "api (one)"), 2, "{heard:?}");
        assert_eq!(ours(&heard, "api (two)"), 1, "{heard:?}");
        assert!(heard_in(&mut cx, "New session in api (one)"));

        // Also while it has no session, as the map says the other one.
        act(&workspace, &mut cx, |ws, _, cx| {
            ws.spaces[1].tabs.clear();
            ws.current = 1;
            cx.notify();
        });
        let heard = mapped(&workspace, &mut cx);
        assert_eq!(ours(&heard, "api (one)"), 2, "{heard:?}");
        assert!(heard_in(&mut cx, "New session in api (two)"));
    }

    /// "Later" outlives a machine out of reach, and ends with the session it
    /// was said of.
    #[gpui_kit::test]
    fn later_ends_with_its_session(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let ((_dir, other_machine, _servers), _, older) = two_waiting(true, &workspace, &mut cx);
        rows(&workspace, &mut cx);
        let first = cx.debug_bounds("command-center-row-1").unwrap().center();
        cx.simulate_click(first, gpui_kit::Modifiers::none());
        act(&workspace, &mut cx, |ws, window, cx| {
            let (view, _) = ws.command_center.as_ref().unwrap();
            view.update(cx, |view, cx| view.later(window, cx));
        });
        let waiting = |session: &str, since: u64| SessionInfo {
            since: Some(since),
            ..listed(session, Activity::Waiting, None)
        };
        let machine = other_machine.fingerprint.as_str();
        let mut kept = Vec::new();
        for (closed, last) in [(false, true), (true, false)] {
            cx.update(|_, cx| remote::reconnect(machine, None, &plain::hello(), cx));
            assert!(rows(&workspace, &mut cx).is_empty());
            let (app, server) = pair();
            cx.update(|_, cx| remote::reconnect(machine, Some(app), &plain::hello(), cx));
            let mut lists = |sessions: &[SessionInfo]| {
                server.send(&relay::sessions(sessions)).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    let rows = rows(&workspace, &mut cx);
                    if rows.len() == sessions.len() {
                        return rows;
                    }
                    assert!(Instant::now() < deadline, "{rows:?}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            if closed {
                lists(&[waiting("newer", 9)]);
            }
            let listed = lists(&[waiting("newer", 9), waiting("older", 7)]);
            assert_eq!(older(&listed[1]), last, "closed: {closed}, {listed:?}");
            kept.push(server);
        }
    }

    /// The count follows what a server lists while the Command center shows.
    /// A machine out of reach says nothing about now.
    #[gpui_kit::test]
    fn the_count_follows_what_a_server_lists(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let (_dir, other_machine, _servers) = serve(Vec::new(), Vec::new(), &mut cx);
        let until = |wanted: usize, cx: &mut VisualTestContext| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while workspace.read_with(cx, |ws, cx| ws.sessions_needing_you(cx)) != wanted {
                assert!(Instant::now() < deadline, "never {wanted}");
                std::thread::sleep(Duration::from_millis(5));
                cx.run_until_parked();
            }
        };
        let machine = other_machine.fingerprint.as_str();
        let (app, server) = pair();
        cx.update(|_, cx| remote::reconnect(machine, Some(app), &plain::hello(), cx));
        let waiting = [listed("far", Activity::Waiting, None)];
        server.send(&relay::sessions(&waiting)).unwrap();
        until(1, &mut cx);
        assert_eq!(entry(&mut cx).0, "Command center · 1 session needs you");
        cx.update(|_, cx| remote::reconnect(machine, None, &plain::hello(), cx));
        until(0, &mut cx);
    }

    /// S6: a machine that drops out of reach doesn't close the session being
    /// written to: it is still the one chosen, and what was written stays.
    #[gpui_kit::test]
    fn a_session_out_of_reach_is_not_closed(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(1500.), gpui_kit::px(1000.)));
        let far = vec![listed("far", Activity::Idle, None)];
        let (_dir, other_machine, _servers) = serve(Vec::new(), far, &mut cx);
        act(&workspace, &mut cx, |_, _, cx| cx.notify());
        let click = |cx: &mut VisualTestContext, part: &'static str| {
            act(&workspace, cx, |_, _, cx| cx.notify());
            let at = cx.debug_bounds(part).expect(part).center();
            cx.simulate_click(at, gpui_kit::Modifiers::none());
            act(&workspace, cx, |_, _, cx| cx.notify());
        };
        click(&mut cx, "command-center-target");
        click(&mut cx, "command-center-target-3");
        cx.simulate_input("for far away");
        let machine = other_machine.fingerprint.as_str();
        let state = remote::MachineState::Unreachable("no route".into());
        cx.update(|_, cx| remote::set_machine_state(machine, state, cx));
        act(&workspace, &mut cx, |_, _, cx| cx.notify());
        cx.simulate_keystrokes("enter");
        act(&workspace, &mut cx, |_, _, cx| cx.notify());
        let said = heard(&mut cx);
        assert!(
            said.contains("Its machine is out of reach. Your message"),
            "{said}"
        );
        assert!(said.contains("for far away"));
        assert!(!said.contains("This session closed"), "{said}");
        assert!(said.contains("Its machine is out of reach.\""), "{said}");
    }

    /// Each key opens its session: the tab that has it, or a tab following
    /// the one no tab has.
    #[gpui_kit::test]
    fn each_session_opens_by_its_key(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let here = vec![listed("loose", Activity::Idle, Some(&temp()))];
        let (_dir, ..) = serve(here, Vec::new(), &mut cx);
        let keys = workspace.read_with(&cx, |ws, cx| {
            let found = ws.all_sessions(cx).0.into_iter();
            found.map(|entry| entry.key).collect::<Vec<_>>()
        });
        assert_eq!(keys.len(), 4);
        let mut open = |key: &SessionKey| {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.show_command_center(window, cx);
                ws.open_by_key(key, window, cx);
            });
            assert!(!at_home(&workspace, &mut cx), "{key:?}");
            workspace.read_with(&cx, |ws, cx| {
                let session = ws.active_session().unwrap();
                (
                    ws.tab().unwrap().id,
                    ws.focused_pane().unwrap(),
                    session.read(cx).served().map(str::to_owned),
                )
            })
        };
        let (tab, pane, _) = open(&keys[0]);
        assert_eq!(tab, 11);
        assert_eq!(open(&keys[2]).0, 21, "in another workspace");
        assert_eq!(open(&keys[3]).2.as_deref(), Some("loose"));
        assert_eq!(open(&SessionKey::Pane(pane)).1, pane);
    }

    /// Whatever a session tells the window draws the count again: a question
    /// only the terminal can answer changes nothing else in the chrome.
    #[gpui_kit::test]
    fn a_session_that_changes_draws_the_count_again(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = restored(cx);
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(0, window, cx)
        });
        let session = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
        let told = Rc::new(Cell::new(0));
        let seen = told.clone();
        let _watch = cx.update(|_, cx| {
            cx.observe(&workspace, move |_: Entity<Workspace>, _| {
                seen.set(seen.get() + 1)
            })
        });
        session.update(&mut cx, |_, cx| cx.emit(SessionEvent::ChromeChanged));
        cx.run_until_parked();
        assert_eq!(told.get(), 1);
    }

    /// A message accepted for a sleeping session goes once it is attached,
    /// also when the connection drops before its snapshot came and comes back
    /// with the session still asleep, which leaves its hidden tab out.
    #[gpui_kit::test]
    fn an_accepted_message_outlives_a_dropped_connection(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let asleep = || SessionInfo {
            hibernated: true,
            ..listed("off", Activity::Idle, None)
        };
        let (_dir, other_machine, _servers) = serve(Vec::new(), vec![asleep()], &mut cx);
        let machine = other_machine.fingerprint.clone();
        let key = SessionKey::Detached {
            machine: machine.clone(),
            session: "off".into(),
        };
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_by_key(&key, window, cx)
        });
        let tab = workspace.read_with(&cx, |ws, _| ws.active_session().unwrap());
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        // Back, with the session listed asleep: its tab isn't attached.
        let back = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| remote::reconnect(&machine, None, &plain::hello(), cx));
            for _ in 0..3 {
                act(&workspace, cx, |_, _, _| ());
            }
            let (app, server) = pair();
            cx.update(|_, cx| remote::reconnect(&machine, Some(app), &plain::hello(), cx));
            server.send(&relay::sessions(&[asleep()])).unwrap();
            server
        };
        // What the server was sent of `kind`, once there is any or `wait` ran
        // out.
        let sent = |server: &Connection, kind: &str, wait: u64, cx: &mut VisualTestContext| {
            let incoming = server.incoming();
            let deadline = Instant::now() + Duration::from_millis(wait);
            let mut found = Vec::new();
            loop {
                act(&workspace, cx, |_, _, _| ());
                while let Ok(message) = incoming.try_recv() {
                    if message.to_string().contains(kind) {
                        found.push(message);
                    }
                }
                if !found.is_empty() || Instant::now() > deadline {
                    return found;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let first = back(&mut cx);
        assert!(sent(&first, "\"attach\"", 300, &mut cx).is_empty(), "woken");
        assert!(tab.read_with(&cx, |tab, _| tab.reconnecting()));
        let accepted = cx
            .update(|window, cx| tab.update(cx, |tab, cx| tab.send_message("wake up", window, cx)));
        assert!(accepted.is_ok());
        assert_eq!(sent(&first, "\"attach\"", 10_000, &mut cx).len(), 1);
        let second = back(&mut cx);
        assert_eq!(
            sent(&second, "\"attach\"", 10_000, &mut cx).len(),
            1,
            "left out"
        );
        let snapshot = relay::snapshot("off", json!([]), json!({"sessionId": "off"}), Vec::new());
        second.send(&snapshot).unwrap();
        assert_eq!(sent(&second, "wake up", 10_000, &mut cx).len(), 1);
        second.send(&snapshot).unwrap();
        assert!(sent(&second, "wake up", 300, &mut cx).is_empty(), "again");
    }

    /// S1: a session its server put to sleep sleeps on while the Command
    /// center shows in place of its tab, also when its machine comes back.
    #[gpui_kit::test]
    fn the_command_center_wakes_no_session(cx: &mut TestAppContext) {
        let (workspace, mut cx, _) = launched(cx);
        let asleep = |title: &str| SessionInfo {
            title: title.into(),
            hibernated: true,
            ..listed("off", Activity::Idle, None)
        };
        let (_dir, other_machine, _servers) = serve(Vec::new(), vec![asleep("off")], &mut cx);
        let machine = other_machine.fingerprint.clone();
        let key = SessionKey::Detached {
            machine: machine.clone(),
            session: "off".into(),
        };
        // The other machine's tab follows its session for real.
        cx.update(|_, cx| cx.remove_global::<InertTestBackend>());
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.open_by_key(&key, window, cx)
        });
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.show_command_center(window, cx)
        });
        let (app, server) = pair();
        cx.update(|_, cx| remote::reconnect(&machine, Some(app), &plain::hello(), cx));
        let list = [asleep("back")];
        server.send(&relay::sessions(&list)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let back = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| {
                let mut machines = remote::get(cx).unwrap().machines().iter();
                let found = machines.find(|m| m.saved.fingerprint == machine).unwrap();
                found.sessions.iter().any(|info| info.title == "back")
            })
        };
        while !back(&mut cx) {
            assert!(Instant::now() < deadline, "never listed");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        let incoming = server.incoming();
        let attached = |wait: Duration, cx: &mut VisualTestContext| {
            let deadline = Instant::now() + wait;
            loop {
                act(&workspace, cx, |_, _, _| ());
                while let Ok(message) = incoming.try_recv() {
                    if message["type"] == "attach" {
                        return true;
                    }
                }
                if Instant::now() > deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert!(!attached(Duration::from_millis(300), &mut cx), "woken");
        assert!(at_home(&workspace, &mut cx));
        // Its tab, shown, is what wakes it.
        act(&workspace, &mut cx, |ws, window, cx| {
            ws.activate(usize::MAX, window, cx)
        });
        assert!(attached(Duration::from_secs(10), &mut cx));
    }
}
