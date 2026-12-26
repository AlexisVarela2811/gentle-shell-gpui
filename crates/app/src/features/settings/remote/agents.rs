//! Under each machine: the switch that lets its agents and this computer's
//! write to each other, what it asks before the first time, and what is wrong
//! with it, with one thing to do. What concerns one machine alone, whatever
//! it is linked to, shows under that machine.

use gentle_core::intercom::{Failure, Link, Side};
use gentle_core::remote_machines::THIS_MACHINE;
use pi_rpc::remote::intercom::{LinkState, State};

use super::*;
use crate::features::remote::{Again, AgentsRow, Trouble, Why, Work};

/// The port every server's intercom tries first, until it says which it has.
const PORT: u16 = 47473;

/// The catalog key of what went wrong, and whether trying again can help.
fn trouble_text(why: Why) -> (&'static str, bool) {
    match why {
        Why::Silent => ("settings.remote.agents.silent", true),
        Why::OtherTailnet => ("settings.remote.agents.other_tailnet", false),
        Why::NobodyReceives => ("settings.remote.agents.nobody_receives", false),
        Why::Failed(failure) => match failure {
            Failure::OldShell => ("settings.remote.agents.old_shell", false),
            Failure::NoTailnet => ("settings.remote.agents.no_tailnet", true),
            Failure::PortTaken => ("settings.remote.agents.port_taken", true),
            Failure::NotRunning => ("settings.remote.agents.not_running", true),
            Failure::Firewall => ("settings.remote.agents.firewall", true),
            Failure::Unreachable => ("settings.remote.agents.unreachable", true),
            Failure::SomethingElse => ("settings.remote.agents.something_else", true),
            Failure::ByHandElsewhere => ("settings.remote.agents.by_hand_elsewhere", true),
            Failure::Broken => ("settings.remote.agents.broken", true),
        },
    }
}

/// The machines removed here whose agents this computer still lets write to
/// its own, since it couldn't be undone at once.
pub(super) fn still_allowed(cx: &App) -> Vec<Div> {
    let said = remote::still_allowed(cx).into_iter().map(|name| {
        let text = language::text(cx, "settings.remote.agents.still_allowed").replace("{}", &name);
        div()
            .debug_selector(|| "remote-agents-still-allowed".into())
            .child(remote_notice(IconName::TriangleAlert, ui::warning(), text))
    });
    said.collect()
}

fn muted(text: String) -> Div {
    div().text_xs().text_color(ui::muted()).child(text)
}

impl SettingsView {
    /// The switch of `saved`, and what concerns it alone.
    pub(super) fn agents_rows(
        &self,
        ix: usize,
        saved: &remote::SavedMachine,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        let fingerprint = saved.fingerprint.as_str();
        let name = if saved.is_this_machine() {
            language::text(cx, "settings.remote.agents.here")
        } else {
            saved.name.clone()
        };
        let mut rows = Vec::new();
        if let Some(row) = remote::agents_row(fingerprint, cx) {
            rows.push(self.agents_switch(ix, saved, &row, cx));
        }
        if let Some((state, trouble, busy)) = remote::own_agents(fingerprint, cx) {
            let own = (&state, trouble, busy);
            rows.extend(own_notes(ix, fingerprint, &name, own, cx));
        }
        rows
    }

    fn agents_switch(
        &self,
        ix: usize,
        saved: &remote::SavedMachine,
        row: &AgentsRow,
        cx: &mut Context<Self>,
    ) -> Div {
        let text = |key: &'static str| language::text(cx, key);
        let named = |key: &'static str, side: Side| {
            let name = match side {
                Side::Here => text("settings.remote.agents.here"),
                Side::There => saved.name.clone(),
            };
            text(key).replace("{}", &name)
        };
        let title = text("settings.remote.agents.title");
        let fingerprint = saved.fingerprint.clone();
        let (mut on, mut open, mut ask, mut failed) = (false, false, false, None);
        let hint = match *row {
            AgentsRow::Unknown => Some(named("settings.remote.agents.unknown", Side::There)),
            AgentsRow::Old(side) => Some(named("settings.remote.agents.old_server", side)),
            AgentsRow::Known {
                link,
                now,
                open: can,
                work,
                trouble,
                first,
            } => {
                on = !matches!(link, Link::Off | Link::OnlyOn(Side::There))
                    || matches!(work, Some(Work::Preparing(_)));
                open = can;
                ask = first;
                failed = trouble;
                match (work, link) {
                    (Some(Work::Preparing(side)), _) => {
                        Some(named("settings.remote.agents.preparing", side))
                    }
                    (Some(Work::Stopping), _) => Some(text("settings.remote.agents.stopping")),
                    // Said by its intercom's own line.
                    (Some(Work::Starting), _) => None,
                    (None, Link::OnlyOn(side)) => {
                        Some(named("settings.remote.agents.only_on", side))
                    }
                    (None, Link::On) if !now => {
                        Some(named("settings.remote.agents.last_on", Side::There))
                    }
                    (None, Link::Off) if !now => {
                        Some(named("settings.remote.agents.last_off", Side::There))
                    }
                    (None, Link::Unfinished) if trouble.is_none() => {
                        Some(text("settings.remote.agents.unfinished"))
                    }
                    _ => None,
                }
            }
        };
        // Asked in place; what changes meanwhile takes the question away.
        let asking = open && !on && self.remote.linking.as_deref() == Some(fingerprint.as_str());
        let switch = switch(
            SharedString::from(format!("remote-agents:{fingerprint}")),
            on,
            cx.listener({
                let fingerprint = fingerprint.clone();
                move |this, on: &bool, _, cx| {
                    let asked = this.remote.linking.take().as_ref() == Some(&fingerprint);
                    if !*on {
                        remote::turn_agents_off(&fingerprint, cx);
                    } else if !ask {
                        remote::turn_agents_on(&fingerprint, cx);
                    } else if !asked {
                        this.remote.linking = Some(fingerprint.clone());
                    }
                    cx.notify();
                }
            }),
        )
        .accessibility_label(format!("{}: {title}", saved.name))
        .disabled(!open);
        let hint = (!asking).then_some(hint).flatten().map(SharedString::from);
        let shown = format!(
            "remote-agents:{fingerprint}:{on}:{}",
            hint.as_deref().unwrap_or("")
        );
        let question = asking.then(|| {
            v_flex()
                .debug_selector(|| "remote-agents-question".into())
                .pb_3()
                .gap_2()
                .child(muted(text("settings.remote.agents.question")))
                .child(
                    h_flex()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            Button::new(("remote-agents-on", ix))
                                .debug_selector(|| "remote-agents-turn-on".into())
                                .primary()
                                .small()
                                .label(text("settings.remote.agents.turn_on"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remote.linking = None;
                                    remote::turn_agents_on(&fingerprint, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("remote-agents-cancel", ix))
                                .debug_selector(|| "remote-agents-cancel".into())
                                .ghost()
                                .small()
                                .label(text("settings.remote.agents.cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.remote.linking = None;
                                    cx.notify();
                                })),
                        ),
                )
        });
        let (key, name) = (saved.fingerprint.as_str(), saved.name.as_str());
        v_flex()
            .child(setting(
                title,
                hint,
                div().debug_selector(|| shown.clone()).child(switch),
            ))
            .children(question)
            .children(
                failed.map(|trouble| trouble_note(("switch", ix), key, name, (trouble, false), cx)),
            )
    }
}

/// What went wrong on the machine `trouble` names, and Try again where it can
/// help.
fn trouble_note(
    id: (&'static str, usize),
    fingerprint: &str,
    name: &str,
    (trouble, busy): (Trouble, bool),
    cx: &App,
) -> Div {
    let (name, on) = match trouble.on {
        Side::Here => (
            language::text(cx, "settings.remote.agents.here"),
            THIS_MACHINE,
        ),
        Side::There => (name.to_string(), fingerprint),
    };
    let port = remote::agents_port(on, cx).unwrap_or(PORT);
    let (key, again) = trouble_text(trouble.why);
    let text = language::text(cx, key)
        .replace("{}", &name)
        .replace("{port}", &port.to_string());
    let shown = format!("remote-agents-trouble:{text}");
    let fingerprint = fingerprint.to_string();
    v_flex()
        .pb_2()
        .gap_1()
        .debug_selector(|| shown)
        .child(error_notice(text))
        .when(again, |note| {
            note.child(
                h_flex().child(
                    Button::new(SharedString::from(format!(
                        "remote-agents-again-{}-{}",
                        id.0, id.1
                    )))
                    .debug_selector(|| "remote-agents-again".into())
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::RefreshCw))
                    .label(language::text(cx, "settings.remote.agents.try_again"))
                    .disabled(busy)
                    .on_click(move |_, _, cx| remote::try_again(&fingerprint, trouble.again, cx)),
                ),
            )
        })
}

/// What a machine's server says that changes what its links can do, whatever
/// machine they are with.
fn own_notes(
    ix: usize,
    fingerprint: &str,
    name: &str,
    (state, trouble, busy): (&State, Option<Trouble>, bool),
    cx: &App,
) -> Vec<Div> {
    let text = |key: &'static str| language::text(cx, key).replace("{}", name);
    let warn = |text: String| {
        div()
            .pb_2()
            .child(remote_notice(IconName::TriangleAlert, ui::warning(), text))
    };
    let mut notes = Vec::new();
    if state.unreadable {
        notes.push(warn(text("settings.remote.agents.unreadable")));
    }
    if !state.links.iter().any(|link| link.state == LinkState::On) {
        return notes;
    }
    // What starting it again failed with is newer than what it said before.
    let failed = state.failed.as_deref().map(|code| Trouble {
        on: Side::There,
        why: Why::Failed(Failure::from_code(code).unwrap_or(Failure::Broken)),
        again: Again::Start,
    });
    if let Some(trouble) = trouble.or(failed) {
        notes.push(trouble_note(
            ("own", ix),
            fingerprint,
            name,
            (trouble, busy),
            cx,
        ));
    } else if state.by_hand {
        notes.push(muted(text("settings.remote.agents.by_hand")).pb_2());
    }
    if !state.receives {
        notes.push(muted(text("settings.remote.agents.windows")).pb_2());
    }
    match state.old_sessions {
        0 => {}
        1 => notes.push(warn(text("settings.remote.agents.old_session"))),
        n => notes.push(warn(
            text("settings.remote.agents.old_sessions").replace("{n}", &n.to_string()),
        )),
    }
    notes
}
