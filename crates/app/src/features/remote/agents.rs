//! Letting the agents of this computer and of another machine write to each
//! other, one switch per machine. Each server owns its half
//! (`pi_rpc::remote::intercom`); here both are asked, in order, over the
//! connections the app has, and what they say is what shows. A credential
//! goes from one server's answer to the other's request and is kept nowhere.
//!
//! On in one machine alone is undone there once both are in reach
//! ([`mend`]): it is what turning it off leaves while the other is away. So
//! is one with this same computer, listed by another of its addresses. A
//! link another computer is making is unfinished on one side, never that.
//!
//! What a machine removed from the list, or one with a new address, leaves to
//! undo is owed ([`Owed`]): kept in the file until the server it is asked of
//! says it did it ([`settle`]). So is turning one off that reached neither.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use gentle_core::intercom::{self as rules, Failure, Half, Link, Side};
use gentle_core::remote_machines::{Machine as Saved, SshAddress, THIS_MACHINE};
use gpui_kit::*;
use pi_rpc::remote::Connection;
use pi_rpc::remote::intercom::{self as wire, Ask, LinkState};
use serde_json::{Value, json};

use super::Remote;
use super::machines::{machine, on_own_thread, reach, write_agents};

/// How long a server may take to answer: a step may run a few Gentle Shell
/// commands there.
const ANSWER_WAIT: Duration = Duration::from_secs(90);

/// How long what is owed waits to be asked again when it couldn't be done. Of
/// the other machine, twice as long each time, up to [`OWED_LONGEST`].
const OWED_RETRY: Duration = Duration::from_secs(60);
const OWED_LONGEST: Duration = Duration::from_secs(60 * 60);

/// How long this computer may take to undo its side of a machine removed
/// before the person is told it isn't done.
const AT_ONCE: Duration = Duration::from_secs(3);

/// What the app knows of one machine's half.
#[derive(Default)]
pub(super) struct Agents {
    /// Whether its server can, as its last `hello` said.
    can: Can,
    /// Its state as last said, and whether it said it over this connection.
    state: Option<wire::State>,
    fresh: bool,
    /// The asks not answered yet, by id.
    waiting: HashMap<String, async_channel::Sender<Value>>,
    work: Option<Work>,
    trouble: Option<Trouble>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Can {
    #[default]
    Unknown,
    Yes,
    /// Its server is from before this.
    Old,
    /// This computer may not run programs there.
    NotOwner,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    Preparing(Side),
    Stopping,
    /// Its intercom is started again.
    Starting,
}

/// Why it couldn't be done, on which machine, and what trying again does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Trouble {
    pub on: Side,
    pub why: Why,
    pub again: Again,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Why {
    Failed(Failure),
    /// It gave no answer, or the connection ended first.
    Silent,
    OtherTailnet,
    /// Neither can be written to: both run Windows.
    NobodyReceives,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Again {
    TurnOn,
    TurnOff,
    /// Start its intercom, which a link that is on needs.
    Start,
}

/// What this computer keeps of a machine: its last tailnet address, which
/// tells its link while it is away, whether it was ever turned on here, and
/// what is still to be undone.
#[derive(Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Kept {
    pub address: Option<IpAddr>,
    #[serde(default)]
    pub asked: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    owed: Vec<Owed>,
    /// How to get to it once it isn't in the list, for what it owes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gone: Option<Saved>,
    /// This computer's side wasn't undone at once.
    #[serde(skip, default = "yes")]
    late: bool,
}

fn yes() -> bool {
    true
}

/// A `stop` no server confirmed yet. This computer's come first.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Owed {
    /// Asked of this computer's server, and not of the other's.
    here: bool,
    /// The machine whose access it takes back.
    address: IpAddr,
}

/// How a machine's row shows it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Row {
    /// Nothing is known until it connects.
    Unknown,
    /// The server of that one is from before this.
    Old(Side),
    Known {
        link: Link,
        /// Both servers say it now, and not as last known.
        now: bool,
        /// Something can be asked: of both to turn it on, of one to turn it off.
        open: bool,
        work: Option<Work>,
        trouble: Option<Trouble>,
        /// It was never turned on here.
        first: bool,
    },
}

/// What a machine's server says of itself while a link of its is on, and
/// whether something is being done there.
pub(crate) fn own(fingerprint: &str, cx: &App) -> Option<(wire::State, Option<Trouble>, bool)> {
    let agents = &found(fingerprint, cx)?.agents;
    let state = agents.state.clone().filter(|_| agents.fresh)?;
    let start = |trouble: &Trouble| trouble.again == Again::Start;
    Some((state, agents.trouble.filter(start), agents.work.is_some()))
}

/// The port the intercom of a machine listens on, as its server last said.
pub(crate) fn port(fingerprint: &str, cx: &App) -> Option<u16> {
    let port = found(fingerprint, cx)?.agents.state.as_ref()?.port;
    (port != 0).then_some(port)
}

impl super::Machine {
    /// The key of the machine whose agents and this computer's write to each
    /// other, by what the intercom calls it (`box.app`).
    pub(crate) fn linked_as(name: &str, cx: &App) -> Option<String> {
        only(cx, |machine| {
            let halves = halves(&machine.saved.fingerprint, cx);
            let on = halves.is_some_and(|(here, there)| rules::link(here, there) == Link::On);
            let state = machine.agents.state.as_ref();
            on && state.is_some_and(|state| rules::machine_name(&state.name) == name)
        })
    }

    /// The key of the machine an `ssh` to `destination` reaches, by its exact
    /// names and addresses: the ones it has on the tailnet and, for an agent
    /// that runs `here`, the one it was added with. This computer's ssh config
    /// isn't read.
    pub(crate) fn reached_by_ssh(destination: &str, here: bool, cx: &App) -> Option<String> {
        let to = SshAddress::parse(destination).ok()?;
        let (host, at) = (to.host(), to.host().parse::<IpAddr>().ok());
        // The computer that runs it, whatever goes through there.
        if host.eq_ignore_ascii_case("localhost") || at.is_some_and(|at| at.is_loopback()) {
            return None;
        }
        let same = |name: &str| !name.is_empty() && name.eq_ignore_ascii_case(host);
        // Its whole name, or the label that is its own.
        let named = |name: &str| {
            let whole = name.parse::<IpAddr>().is_ok();
            same(name) || !whole && name.split('.').next().is_some_and(same)
        };
        only(cx, |machine| {
            let saved = &machine.saved;
            let state = machine.agents.state.as_ref();
            let known = state.is_some_and(|state| {
                let tailnet = state.tailnet.as_deref().unwrap_or_default();
                same(&state.name) || same(&format!("{}.{tailnet}", state.name))
            });
            let added = match (saved.tailnet(), saved.ssh()) {
                (Some(tailnet), _) => named(&tailnet.host),
                (None, Some(ssh)) => here && same(ssh.host()),
                (None, None) => here && same(&saved.host),
            };
            known || added || at.is_some() && at == address(&saved.fingerprint, cx)
        })
    }
}

/// The key of the only machine in the list that `is` it, unless it is this
/// computer.
fn only(cx: &App, is: impl Fn(&super::Machine) -> bool) -> Option<String> {
    let list = &cx.try_global::<Remote>()?.machines.list;
    let mut found = list.iter().filter(|machine| is(machine));
    let (machine, None) = (found.next()?, found.next()) else {
        return None;
    };
    let other = !machine.saved.is_this_machine() && !is_here(machine, cx);
    other.then(|| machine.saved.fingerprint.clone())
}

/// The machines removed from the list whose access here isn't taken back
/// yet, though it should be by now.
pub(crate) fn still_allowed(cx: &App) -> Vec<String> {
    let Some(remote) = cx.try_global::<Remote>() else {
        return Vec::new();
    };
    let kept = remote.machines.agents.iter();
    let kept = kept.filter(|(key, kept)| {
        kept.late && kept.owed.iter().any(|owed| owed.here) && found(key, cx).is_none()
    });
    let mut names: Vec<String> = kept
        .filter_map(|(_, kept)| Some(kept.gone.as_ref()?.name.clone()))
        .collect();
    names.sort();
    names
}

/// The switch of the machine whose key is `fingerprint`; `None` for this
/// computer and for one that has none. This same computer, reached another
/// way, has it only while a link of before is still to be turned off.
pub(crate) fn row(fingerprint: &str, cx: &App) -> Option<Row> {
    let there = found(fingerprint, cx).filter(|machine| !machine.saved.is_this_machine())?;
    let here = found(THIS_MACHINE, cx)?;
    let known = &cx.global::<Remote>().machines.agents;
    let kept = known.get(fingerprint).cloned().unwrap_or_default();
    let now = here.agents.fresh && there.agents.fresh;
    let (at, other) = (address(THIS_MACHINE, cx), kept.address);
    // What is owed is off for the person, or on in the other one alone.
    let owed: Vec<Owed> = (owing(fingerprint, cx).iter())
        .flat_map(|key| known[key].owed.clone())
        .collect();
    let undoing = owed.iter().any(|owed| owed.here);
    let link = match owed.is_empty() {
        true => halves(fingerprint, cx).map(|(here, there)| rules::link(here, there)),
        false if undoing => Some(Link::Off),
        false => Some(Link::OnlyOn(Side::There)),
    };
    match (here.agents.can, there.agents.can) {
        (_, Can::NotOwner) => return None,
        (_, Can::Old) | (Can::Old, _) if is_here(there, cx) => return None,
        (_, Can::Old) => return Some(Row::Old(Side::There)),
        (Can::Old, _) => return Some(Row::Old(Side::Here)),
        _ => {}
    }
    let Some(link) = link else {
        return (!is_here(there, cx)).then_some(Row::Unknown);
    };
    let reach = match link {
        Link::Off => now,
        _ => (here.agents.fresh && other.is_some()) || (there.agents.fresh && at.is_some()),
    };
    let trouble = there.agents.trouble;
    let trouble = trouble.filter(|trouble| trouble.again != Again::Start);
    let undoing = (undoing && trouble.is_none()).then_some(Work::Stopping);
    let work = there.agents.work.or(undoing);
    let still_on = trouble.is_some_and(|trouble| trouble.again == Again::TurnOff);
    if link == Link::Off && !still_on && is_here(there, cx) {
        return None;
    }
    Some(Row::Known {
        link,
        now,
        open: reach && work.is_none(),
        work,
        trouble,
        first: !kept.asked,
    })
}

fn found<'a>(fingerprint: &str, cx: &'a App) -> Option<&'a super::Machine> {
    let list = &cx.try_global::<Remote>()?.machines.list;
    list.iter()
        .find(|machine| machine.saved.fingerprint == fingerprint)
}

/// Whether `there`, which isn't this computer's own entry, is this computer
/// reached another way.
fn is_here(there: &super::Machine, cx: &App) -> bool {
    let now = |here: &super::Machine| here.agents.fresh && there.agents.fresh;
    let at = address(&there.saved.fingerprint, cx);
    there.is_this_computer()
        || found(THIS_MACHINE, cx).is_some_and(now)
            && at.is_some()
            && at == address(THIS_MACHINE, cx)
}

fn key(side: Side, there: &str) -> &str {
    match side {
        Side::Here => THIS_MACHINE,
        Side::There => there,
    }
}

fn address(fingerprint: &str, cx: &App) -> Option<IpAddr> {
    cx.global::<Remote>()
        .machines
        .agents
        .get(fingerprint)?
        .address
}

fn half(state: &wire::State, other: Option<IpAddr>) -> Half {
    let link = state.links.iter().find(|link| Some(link.address) == other);
    match link.map(|link| link.state) {
        None => Half::Off,
        Some(LinkState::Unfinished) => Half::Unfinished,
        Some(LinkState::On) => Half::On,
    }
}

/// Both halves of the link with `there`, as last said. One that said nothing
/// yet counts as the other, which has to know of a link; `None` when that
/// tells nothing.
fn halves(there: &str, cx: &App) -> Option<(Half, Half)> {
    let half = |of: &str, other: &str| {
        let state = found(of, cx)?.agents.state.as_ref()?;
        Some(half(state, address(other, cx)))
    };
    match (half(THIS_MACHINE, there), half(there, THIS_MACHINE)) {
        (Some(here), Some(there)) => Some((here, there)),
        (Some(one), None) | (None, Some(one)) if one != Half::Off => Some((one, one)),
        _ => None,
    }
}

/// Its server's `hello` says whether it can: how its links stand is asked.
pub(super) fn attached(fingerprint: &str, hello: &Value, cx: &mut App) {
    let Some(machine) = machine(fingerprint, cx) else {
        return;
    };
    machine.agents.fresh = false;
    machine.agents.can = if wire::supports(hello) {
        Can::Yes
    } else if hello["exec"] == true {
        Can::Old
    } else {
        Can::NotOwner
    };
    if machine.agents.can != Can::Yes {
        return;
    }
    // This computer's server is the first any of it is asked of.
    let kept = &cx.global::<Remote>().machines.agents;
    let owing = if fingerprint == THIS_MACHINE {
        let kept = kept.iter().filter(|(_, kept)| !kept.owed.is_empty());
        kept.map(|(key, _)| key.clone()).collect()
    } else {
        owing(fingerprint, cx)
    };
    for key in owing {
        settle(&key, None, false, cx);
    }
    // Its answer is taken by [`heard`], with every other.
    let fingerprint = fingerprint.to_string();
    cx.spawn(async move |cx| ask(&fingerprint, Ask::State, cx).await)
        .detach();
}

/// Whether an answer of this computer's server is awaited.
#[cfg(test)]
pub(super) fn awaits(cx: &App) -> bool {
    found(THIS_MACHINE, cx).is_some_and(|machine| !machine.agents.waiting.is_empty())
}

/// The connection to it is gone, and the answers still awaited with it. What
/// it said stays, as last known.
pub(super) fn lost(agents: &mut Agents) {
    agents.fresh = false;
    agents.waiting.clear();
    // What it didn't undo, it is asked again once it is back.
    if agents
        .trouble
        .is_some_and(|trouble| trouble.again == Again::TurnOff)
    {
        agents.trouble = None;
    }
}

/// Take `message` when it is about this: an answer, or how its links stand
/// after a change.
pub(super) fn heard(fingerprint: &str, message: &Value, cx: &mut App) -> bool {
    let Some(machine) = machine(fingerprint, cx) else {
        return false;
    };
    let agents = &mut machine.agents;
    let waiting = message["id"]
        .as_str()
        .and_then(|id| agents.waiting.remove(id));
    if message["type"] != "intercom" && waiting.is_none() {
        return false;
    }
    if let Some(state) = wire::State::parse(message) {
        let at = state.address;
        agents.fresh = true;
        if state.failed.is_none() && agents.trouble.is_some_and(|it| it.again == Again::Start) {
            agents.trouble = None;
        }
        agents.state = Some(state);
        if let Some(at) = at.filter(|at| address(fingerprint, cx) != Some(*at)) {
            moved(fingerprint, at, cx);
            keep(fingerprint, |kept| kept.address = Some(at), cx);
            // One that was in the list before is known by it.
            for key in owing(fingerprint, cx) {
                settle(&key, None, false, cx);
            }
        }
        mend(cx);
        cx.refresh_windows();
    }
    if let Some(waiting) = waiting {
        let _ = waiting.try_send(message.clone());
    }
    true
}

/// Change what is kept of a machine, and save it when it changed. One that
/// can't be saved is asked again after a restart.
fn keep(fingerprint: &str, change: impl FnOnce(&mut Kept), cx: &mut App) {
    let machines = &mut cx.global_mut::<Remote>().machines;
    let kept = machines.agents.entry(fingerprint.to_string()).or_default();
    let before = kept.clone();
    change(kept);
    if *kept != before {
        write_agents(machines);
    }
}

/// The machine whose key is `of` says it is `at` now. A link is made with the
/// address it had before: it is owed to both machines to undo it.
fn moved(of: &str, at: IpAddr, cx: &mut App) {
    let Some(old) = address(of, cx).filter(|old| *old != at) else {
        return;
    };
    let machines = &cx.global::<Remote>().machines;
    let others = machines.list.iter().map(|other| &other.saved);
    let others = others.filter(|other| !other.is_this_machine());
    let others: Vec<String> = others
        .map(|other| other.fingerprint.clone())
        .filter(|other| of == THIS_MACHINE || of == other)
        .collect();
    for there in others {
        let here_was = if of == THIS_MACHINE {
            Some(old)
        } else {
            address(THIS_MACHINE, cx)
        };
        let there_was = if of == THIS_MACHINE {
            address(&there, cx)
        } else {
            Some(old)
        };
        let linked = |of: &str, other: Option<IpAddr>| {
            let state = found(of, cx)?.agents.state.as_ref()?;
            Some(half(state, other) != Half::Off)
        };
        let kept = &cx.global::<Remote>().machines.agents;
        let asked = kept.get(&there).is_some_and(|kept| kept.asked);
        // One that said nothing yet may have it, if it was ever on.
        let linked = linked(THIS_MACHINE, there_was).unwrap_or(asked)
            || linked(&there, here_was).unwrap_or(asked);
        if linked {
            owe(&there, there_was, here_was, cx);
            settle(&there, None, false, cx);
        }
    }
}

/// Both sides of the link with `there` are to be undone: here the one with
/// `other`'s address, there the one with this computer's, `own`.
fn owe(there: &str, other: Option<IpAddr>, own: Option<IpAddr>, cx: &mut App) {
    let sides = [(true, other), (false, own)];
    let owed = sides.map(|(here, address)| address.map(|address| Owed { here, address }));
    let add = |kept: &mut Kept| {
        for owed in owed.into_iter().flatten() {
            if !kept.owed.contains(&owed) {
                kept.owed.push(owed);
            }
        }
        // Stable: what is asked here goes first.
        kept.owed.sort_by_key(|owed| !owed.here);
    };
    keep(there, add, cx);
}

/// The machines kept that owe something about the one whose key is `there`:
/// itself, and the same one as it was in the list before, by its address.
fn owing(there: &str, cx: &App) -> Vec<String> {
    let kept = &cx.global::<Remote>().machines.agents;
    let at = kept.get(there).and_then(|kept| kept.address);
    let same = kept.iter().filter(|(key, kept)| {
        !kept.owed.is_empty() && (*key == there || at.is_some() && kept.address == at)
    });
    same.map(|(key, _)| key.clone()).collect()
}

/// Ask for what `there` owes until it is done, now or, when `later`, after a
/// while. `last` is the connection a machine just removed had. Each call
/// starts the waits over.
fn settle(there: &str, last: Option<Arc<Connection>>, later: bool, cx: &mut App) {
    let key = there.to_string();
    let task = cx.spawn(async move |cx| {
        let mut last = last;
        if later {
            cx.background_executor().timer(OWED_RETRY).await;
        }
        // Until the other machine is asked again, and how long after that.
        let (mut left, mut wait) = (Duration::ZERO, OWED_RETRY);
        loop {
            let paid = pay(&key, last.take(), left.is_zero(), cx).await;
            let here = cx.update(|cx| {
                let kept = &cx.global::<Remote>().machines.agents;
                let owed = &kept.get(&key).filter(|kept| !kept.owed.is_empty())?.owed;
                let here = owed.iter().any(|owed| owed.here);
                // One in reach that can't do it: the person may help.
                if let (Err((on, why @ Why::Failed(_))), Some(machine)) = (paid, machine(&key, cx))
                    && machine.agents.work.is_none()
                {
                    let again = Again::TurnOff;
                    machine.agents.trouble = Some(Trouble { on, why, again });
                }
                cx.refresh_windows();
                Some(here)
            });
            let Some(here) = here else {
                break;
            };
            if left.is_zero() {
                left = wait;
                wait = (wait * 2).min(OWED_LONGEST);
            }
            let next = if here { OWED_RETRY.min(left) } else { left };
            cx.background_executor().timer(next).await;
            left -= next;
        }
        cx.update(|cx| {
            if let Some(machine) = machine(&key, cx)
                && (machine.agents.trouble).is_some_and(|it| it.again == Again::TurnOff)
            {
                machine.agents.trouble = None;
            }
            mend(cx);
            cx.refresh_windows();
        });
    });
    let settling = &mut cx.global_mut::<Remote>().machines.settling;
    settling.insert(there.to_string(), task);
}

/// Ask once for each thing `there` owes, this computer's side first and the
/// other's only when `both`; the first that wasn't done and why.
async fn pay(
    there: &str,
    mut last: Option<Arc<Connection>>,
    both: bool,
    cx: &mut AsyncApp,
) -> Result<(), (Side, Why)> {
    let owed = cx.update(|cx| {
        let kept = &cx.global::<Remote>().machines.agents;
        kept.get(there).map(|kept| kept.owed.clone())
    });
    let mut paid = Ok(());
    for stop in owed.unwrap_or_default() {
        // It may have been confirmed to another meanwhile.
        let still = cx.update(|cx| {
            let kept = &cx.global::<Remote>().machines.agents;
            (kept.get(there)).is_some_and(|kept| kept.owed.contains(&stop))
        });
        if !still || !(stop.here || both) {
            continue;
        }
        let address = stop.address;
        let listed = match stop.here {
            true => Some(THIS_MACHINE.to_string()),
            false => cx.update(|cx| listed_as(there, cx)),
        };
        let told = match listed {
            Some(server) => ask(&server, Ask::Stop { address }, cx).await,
            None => tell(there, &mut last, address, cx).await,
        };
        cx.update(|cx| match told {
            Ok(_) => keep(there, |kept| kept.owed.retain(|owed| *owed != stop), cx),
            Err(why) => {
                let side = if stop.here { Side::Here } else { Side::There };
                if stop.here {
                    keep(there, |kept| kept.late = true, cx);
                }
                paid = paid.and(Err((side, why)));
            }
        });
    }
    cx.update(|cx| {
        let listed = found(there, cx).is_some();
        let machines = &mut cx.global_mut::<Remote>().machines;
        let done = |kept: &Kept| kept.owed.is_empty() && kept.gone.is_some();
        if !listed && machines.agents.get(there).is_some_and(done) {
            machines.agents.remove(there);
            write_agents(machines);
        }
    });
    paid
}

/// The machine in the list that `there` is, by its key or its address.
fn listed_as(there: &str, cx: &App) -> Option<String> {
    let machines = &cx.global::<Remote>().machines;
    let at = address(there, cx);
    let list = machines.list.iter().map(|machine| &machine.saved);
    let mut list = list.filter(|saved| !saved.is_this_machine());
    let same = |saved: &&Saved| {
        saved.fingerprint == there || at.is_some() && address(&saved.fingerprint, cx) == at
    };
    list.find(same).map(|saved| saved.fingerprint.clone())
}

/// Tell the server of `there`, which isn't in the list any more, to stop, over
/// the connection it had or a new one, and wait until it says it did.
async fn tell(
    there: &str,
    last: &mut Option<Arc<Connection>>,
    address: IpAddr,
    cx: &mut AsyncApp,
) -> Result<Value, Why> {
    let connection = match last.take() {
        Some(connection) => connection,
        None => {
            let to = cx.update(|cx| {
                let machines = &mut cx.global_mut::<Remote>().machines;
                let saved = machines.agents.get(there)?.gone.clone()?;
                Some((saved, machines.identity().ok()))
            });
            let (saved, identity) = to.ok_or(Why::Silent)?;
            let reached = on_own_thread(move || reach(&saved, identity.as_ref())).await;
            Arc::new(reached.map_err(|_| Why::Silent)?.0)
        }
    };
    let id = next_id();
    let incoming = connection.incoming();
    let sent = connection.send(&Ask::Stop { address }.message(&id));
    sent.map_err(|_| Why::Silent)?;
    let (say, answer) = async_channel::bounded(1);
    let _reading = cx.spawn(async move |_| {
        while let Ok(message) = incoming.recv().await {
            if message["id"] == id.as_str() {
                let _ = say.try_send(message);
                return;
            }
        }
    });
    let late = answer.clone();
    let _late = cx.spawn(async move |cx| {
        cx.background_executor().timer(ANSWER_WAIT).await;
        late.close();
    });
    told(answer.recv().await.map_err(|_| Why::Silent)?)
}

/// What a server answered, or why it couldn't.
fn told(answer: Value) -> Result<Value, Why> {
    if let Some((code, _)) = wire::failure(&answer) {
        return Err(Why::Failed(
            Failure::from_code(code).unwrap_or(Failure::Broken),
        ));
    }
    if answer["type"] != "intercom" {
        return Err(Why::Failed(Failure::Broken));
    }
    Ok(answer)
}

/// Send one ask and wait for its answer.
async fn ask(fingerprint: &str, ask: Ask, cx: &mut AsyncApp) -> Result<Value, Why> {
    let (id, answer) = cx
        .update(|cx| {
            let machine = machine(fingerprint, cx)?;
            let connection = machine.connection.clone()?;
            let id = next_id();
            let (say, answer) = async_channel::bounded(1);
            connection.send(&ask.message(&id)).ok()?;
            machine.agents.waiting.insert(id.clone(), say);
            Some((id, answer))
        })
        .ok_or(Why::Silent)?;
    // An answer that never comes leaves nobody waiting.
    let late = fingerprint.to_string();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(ANSWER_WAIT).await;
        cx.update(|cx| {
            if let Some(machine) = machine(&late, cx) {
                machine.agents.waiting.remove(&id);
            }
        });
    })
    .detach();
    told(answer.recv().await.map_err(|_| Why::Silent)?)
}

fn next_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!("agents-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn set_work(there: &str, work: Option<Work>, cx: &mut App) {
    if let Some(machine) = machine(there, cx) {
        machine.agents.work = work;
        cx.refresh_windows();
    }
}

/// Take `work` for `there` unless some is under way, forgetting what failed.
fn begin(there: &str, work: Work, cx: &mut App) -> bool {
    match machine(there, cx).map(|machine| &mut machine.agents) {
        Some(agents) if agents.work.is_none() => {
            agents.trouble = None;
            agents.work = Some(work);
            cx.refresh_windows();
            true
        }
        _ => false,
    }
}

fn end(there: &str, trouble: Option<Trouble>, cx: &mut App) {
    if let Some(machine) = machine(there, cx) {
        machine.agents.trouble = trouble;
    }
    set_work(there, None, cx);
    // It was asked for with the rest, and is asked again later.
    for key in owing(there, cx) {
        settle(&key, None, true, cx);
    }
    mend(cx);
}

/// Do what is owed about `there` before anything else is asked: what is asked
/// later would undo what comes now.
async fn pay_first(there: &str, cx: &mut AsyncApp) -> Result<(), (Side, Why)> {
    for key in cx.update(|cx| owing(there, cx)) {
        cx.update(|cx| {
            let settling = &mut cx.global_mut::<Remote>().machines.settling;
            settling.remove(&key);
        });
        pay(&key, None, true, cx).await?;
    }
    Ok(())
}

/// Turn it on in both machines, or leave it off in both.
pub(crate) fn turn_on(there: &str, cx: &mut App) {
    if found(there, cx).is_some_and(|machine| is_here(machine, cx)) {
        return;
    }
    if !begin(there, Work::Preparing(Side::Here), cx) {
        return;
    }
    let there = there.to_string();
    cx.spawn(async move |cx| {
        let made = make(&there, cx).await;
        if made.is_err() {
            // Each server undoes its half; one out of reach does it by itself.
            let _ = undo(&there, cx).await;
        }
        cx.update(|cx| {
            if made.is_ok() {
                keep(&there, |kept| kept.asked = true, cx);
            }
            let again = Again::TurnOn;
            let trouble = made.err().map(|(on, why)| Trouble { on, why, again });
            end(&there, trouble, cx);
        });
    })
    .detach();
}

async fn make(there: &str, cx: &mut AsyncApp) -> Result<(), (Side, Why)> {
    let at = |side: Side, cx: &mut AsyncApp| {
        cx.update(|cx| set_work(there, Some(Work::Preparing(side)), cx));
    };
    let listed = |cx: &mut AsyncApp| match cx.update(|cx| found(there, cx).is_some()) {
        true => Ok(()),
        // Removed meanwhile: what it left is being undone.
        false => Err((Side::There, Why::Silent)),
    };
    let mut states = Vec::new();
    for side in [Side::Here, Side::There] {
        at(side, cx);
        let started = ask(key(side, there), Ask::Start, cx).await;
        let state = started
            .map(|answer| wire::State::parse(&answer))
            .map_err(|why| (side, why))?;
        let state = state.ok_or((side, Why::Silent))?;
        let address = state
            .address
            .ok_or((side, Why::Failed(Failure::NoTailnet)))?;
        states.push((side, address, state));
    }
    pay_first(there, cx).await?;
    let [here, other] = &states[..] else {
        return Err((Side::There, Why::Silent));
    };
    if here.2.tailnet.is_some() && other.2.tailnet.is_some() && here.2.tailnet != other.2.tailnet {
        return Err((Side::There, Why::OtherTailnet));
    }
    if !here.2.receives && !other.2.receives {
        return Err((Side::There, Why::NobodyReceives));
    }
    for (giver, holder) in [(other, here), (here, other)] {
        if !giver.2.receives {
            continue;
        }
        at(giver.0, cx);
        listed(cx)?;
        let invite = Ask::Invite {
            address: holder.1,
            name: holder.2.name.clone(),
        };
        let invited = ask(key(giver.0, there), invite, cx).await;
        let (token, fingerprint) = invited
            .and_then(|answer| wire::invitation(&answer).ok_or(Why::Silent))
            .map_err(|why| (giver.0, why))?;
        at(holder.0, cx);
        listed(cx)?;
        let accept = Ask::Accept {
            address: giver.1,
            port: giver.2.port,
            name: giver.2.name.clone(),
            token,
            fingerprint,
        };
        ask(key(holder.0, there), accept, cx)
            .await
            .map_err(|why| (blamed(giver.0, holder.0, why), why))?;
    }
    for side in [here, other] {
        let to = if side.0 == Side::Here { other } else { here };
        at(side.0, cx);
        listed(cx)?;
        ask(key(side.0, there), Ask::Finish { address: to.1 }, cx)
            .await
            .map_err(|why| (side.0, why))?;
    }
    Ok(())
}

/// Which machine to look at when `holder` couldn't get to `giver`.
fn blamed(giver: Side, holder: Side, why: Why) -> Side {
    match why {
        Why::Failed(
            Failure::Firewall | Failure::NotRunning | Failure::Unreachable | Failure::SomethingElse,
        ) => giver,
        _ => holder,
    }
}

/// Turn it off in every machine in reach: this one first, at once. The other
/// one, when it is away, is told once it is back ([`mend`]).
pub(crate) fn turn_off(there: &str, cx: &mut App) {
    if !begin(there, Work::Stopping, cx) {
        return;
    }
    let there = there.to_string();
    cx.spawn(async move |cx| {
        let undone = undo(&there, cx).await;
        cx.update(|cx| {
            // Neither said it did it, for both went away: once they are back
            // a link that is on in both says nothing of this ([`mend`]).
            let on = |halves| matches!(halves, (Half::On, Half::On));
            if undone.is_ok() && halves(&there, cx).is_some_and(on) {
                owe(&there, address(&there, cx), address(THIS_MACHINE, cx), cx);
            }
            end(&there, undone.err(), cx)
        });
    })
    .detach();
}

async fn undo(there: &str, cx: &mut AsyncApp) -> Result<(), Trouble> {
    let again = Again::TurnOff;
    let owed = pay_first(there, cx).await;
    // One out of reach is told once it is back.
    let mut undone = match owed {
        Err((on, why @ Why::Failed(_))) => Err(Trouble { on, why, again }),
        _ => Ok(()),
    };
    for (side, other) in [(Side::Here, Side::There), (Side::There, Side::Here)] {
        let (of, other) = (key(side, there), key(other, there));
        let to = cx.update(|cx| {
            let fresh = found(of, cx).is_some_and(|machine| machine.agents.fresh);
            // Without the other's address there is no link, and its own says
            // only that this app needs its intercom no more.
            let to = address(other, cx).or_else(|| address(of, cx));
            to.filter(|_| fresh)
        });
        let Some(address) = to else { continue };
        if let Err(why) = ask(of, Ask::Stop { address }, cx).await {
            // One that went away meanwhile is told once it is back.
            let here = cx.update(|cx| found(of, cx).is_some_and(|m| m.agents.fresh));
            if here && undone.is_ok() {
                undone = Err(Trouble {
                    on: side,
                    why,
                    again,
                });
            }
        }
    }
    undone
}

/// Turn off every link that is on in one machine alone, or with this same
/// computer, when both are in reach. Both are asked again first: what was
/// heard may be older than what the other said.
fn mend(cx: &mut App) {
    let Some(remote) = cx.try_global::<Remote>() else {
        return;
    };
    let wrong = |there: &str, cx: &App| {
        let fresh = |of: &str| found(of, cx).is_some_and(|machine| machine.agents.fresh);
        let link = halves(there, cx).map(|(here, there)| rules::link(here, there));
        let stray = match link {
            None | Some(Link::Off) => false,
            Some(Link::OnlyOn(_)) => true,
            Some(_) => found(there, cx).is_some_and(|machine| is_here(machine, cx)),
        };
        fresh(THIS_MACHINE) && fresh(there) && stray
    };
    // Turning off that failed waits for the person, or it would try for ever.
    let idle = |agents: &Agents| {
        agents.work.is_none() && agents.trouble.is_none_or(|it| it.again != Again::TurnOff)
    };
    let machines = remote.machines.list.iter();
    let halfway: Vec<String> = machines
        .filter(|machine| !machine.saved.is_this_machine() && idle(&machine.agents))
        .map(|machine| machine.saved.fingerprint.clone())
        .filter(|there| wrong(there, cx) && owing(there, cx).is_empty())
        .collect();
    for there in halfway {
        if !begin(&there, Work::Stopping, cx) {
            continue;
        }
        cx.spawn(async move |cx| {
            for of in [THIS_MACHINE, &there] {
                let _ = ask(of, Ask::State, cx).await;
            }
            let undone = if cx.update(|cx| wrong(&there, cx)) {
                undo(&there, cx).await
            } else {
                Ok(())
            };
            cx.update(|cx| end(&there, undone.err(), cx));
        })
        .detach();
    }
}

/// Do again what failed.
pub(crate) fn try_again(fingerprint: &str, again: Again, cx: &mut App) {
    match again {
        Again::TurnOn => turn_on(fingerprint, cx),
        Again::TurnOff => turn_off(fingerprint, cx),
        Again::Start => {
            if !begin(fingerprint, Work::Starting, cx) {
                return;
            }
            let of = fingerprint.to_string();
            cx.spawn(async move |cx| {
                let started = ask(&of, Ask::Start, cx).await;
                // Which of the two it is, its own row says.
                let on = Side::There;
                let trouble = started.err().map(|why| Trouble { on, why, again });
                cx.update(|cx| end(&of, trouble, cx));
            })
            .detach();
        }
    }
}

/// The machine is about to leave this computer's list, where its switch is:
/// its link is undone on both sides, this one first, however long that takes.
pub(super) fn removed(there: &str, cx: &mut App) {
    let Some(machine) = found(there, cx) else {
        return;
    };
    let (saved, last) = (machine.saved.clone(), machine.connection.clone());
    let kept = &cx.global::<Remote>().machines.agents;
    let asked = kept.get(there).is_some_and(|kept| kept.asked);
    // One that said nothing yet may have it, if it was ever on.
    if halves(there, cx).map_or(asked, |halves| halves != (Half::Off, Half::Off)) {
        owe(there, address(there, cx), address(THIS_MACHINE, cx), cx);
    }
    let machines = &mut cx.global_mut::<Remote>().machines;
    let Some(kept) = machines.agents.get_mut(there) else {
        return;
    };
    if kept.owed.is_empty() {
        machines.agents.remove(there);
        return write_agents(machines);
    }
    (kept.asked, kept.late, kept.gone) = (false, false, Some(saved));
    write_agents(machines);
    settle(there, last, false, cx);
    let there = there.to_string();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(AT_ONCE).await;
        cx.update(|cx| {
            let machines = &mut cx.global_mut::<Remote>().machines;
            if let Some(kept) = machines.agents.get_mut(&there) {
                kept.late = true;
                cx.refresh_windows();
            }
        });
    })
    .detach();
}

/// What was kept in `text`.
pub(super) fn parse(text: &str) -> HashMap<String, Kept> {
    serde_json::from_str(text).unwrap_or_default()
}

pub(super) fn to_text(kept: &HashMap<String, Kept>) -> String {
    json!(kept).to_string()
}
