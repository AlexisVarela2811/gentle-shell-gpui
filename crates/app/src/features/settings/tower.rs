//! Gentle Tower: whether the Gentle Shell the app runs has Tower's web app,
//! and building it when its release shipped without it (`setup::tower`).

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::layout::{Tone, actions, note, row, section_described};
use crate::features::setup::Words;
use crate::features::setup::tower::{self, TowerStatus};
use crate::shared::{language, ui};

/// Build output lines kept on screen.
const LOG_KEEP: usize = 8;

#[derive(Default)]
pub(super) struct Tower {
    status: Option<TowerStatus>,
    busy: bool,
    log: Vec<String>,
    note: Option<(String, bool)>,
    task: Option<Task<()>>,
}

impl SettingsView {
    pub(super) fn refresh_tower(&mut self, cx: &mut Context<Self>) {
        self.tower.task = Some(cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { tower::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.tower.status = Some(status);
                cx.notify();
            });
        }));
    }

    fn enable_tower(&mut self, cx: &mut Context<Self>) {
        if self.tower.busy {
            return;
        }
        self.tower.busy = true;
        self.tower.log.clear();
        self.tower.note = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let words = Words::read(cx);
        self.tower.task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                tower::install(
                    &move |line: String| {
                        let _ = tx.send_blocking(line);
                    },
                    &words,
                )
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    // Download progress lines replace each other.
                    if line.trim_start().ends_with(" MB")
                        && this.tower.log.last().is_some_and(|l| l.ends_with(" MB"))
                    {
                        this.tower.log.pop();
                    }
                    this.tower.log.push(line);
                    let extra = this.tower.log.len().saturating_sub(LOG_KEEP);
                    this.tower.log.drain(..extra);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let status = cx
                .background_executor()
                .spawn(async { tower::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.tower.busy = false;
                this.tower.status = Some(status);
                this.tower.note = Some(match result {
                    Ok(()) => (
                        language::text(cx, "settings.integrations.tower.enabled"),
                        true,
                    ),
                    Err(error) => (error, false),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn tower_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Building2,
            "Gentle Tower",
            language::text(cx, "settings.integrations.tower.description"),
        );
        let Some(status) = &self.tower.status else {
            return section.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent_icon()))
                    .child(language::text(cx, "settings.integrations.tower.looking")),
            );
        };
        let busy = self.tower.busy;
        // Missing, and no pinned source to build it from: only an update of
        // Gentle Shell brings it, so there is nothing to enable.
        let unpinned = (!status.built)
            .then_some(status.version.as_deref())
            .flatten()
            .filter(|version| gentle_core::tower::source(version).is_none());
        let (state, color) = match (&status.package, status.built) {
            (None, _) => (
                language::text(cx, "settings.integrations.tower.shell_missing"),
                ui::faint(),
            ),
            (Some(_), true) => (
                language::text(cx, "settings.integrations.tower.ready"),
                ui::success(),
            ),
            (Some(_), false) => (
                language::text(cx, "settings.integrations.tower.web_app_missing"),
                ui::warning(),
            ),
        };
        section
            .child(h_flex().pb_2().child(ui::chip(state, color)))
            .child(row(
                "Gentle Shell",
                status.version.clone().unwrap_or_else(|| "—".into()),
            ))
            .when_some(status.package.as_ref(), |d, package| {
                d.child(row(
                    language::text(cx, "settings.integrations.tower.package"),
                    package.display().to_string(),
                ))
            })
            .child(
                actions()
                    .mt_3()
                    .child(
                        ActionButton::new("tower-refresh")
                            .small()
                            .secondary()
                            .icon(Icon::new(IconName::RefreshCw))
                            .label(language::text(
                                cx,
                                "settings.integrations.tower.check_again",
                            ))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_tower(cx))),
                    )
                    .when(
                        status.package.is_some() && !status.built && unpinned.is_none(),
                        |d| {
                            d.child(
                                ActionButton::new("tower-enable")
                                    .small()
                                    .primary()
                                    .icon(Icon::new(IconName::ArrowDown))
                                    .label(language::text(cx, "settings.integrations.tower.enable"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.enable_tower(cx))),
                            )
                        },
                    ),
            )
            .when_some(unpinned, |d, version| {
                d.child(div().pt_2().child(note(
                    Tone::Warning,
                    format!(
                        "{} {version} {}",
                        language::text(cx, "setup.tower.unpinned_prefix"),
                        language::text(cx, "setup.tower.unpinned_suffix")
                    ),
                )))
            })
            .when(busy, |d| {
                d.child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::accent_icon()))
                        .child(language::text(cx, "settings.integrations.tower.building")),
                )
            })
            .when(!self.tower.log.is_empty(), |d| {
                d.child(
                    ui::well_box().mt_2().px_3().py_2().gap_0p5().children(
                        self.tower
                            .log
                            .iter()
                            .map(|line| div().text_color(ui::muted()).child(line.clone())),
                    ),
                )
            })
            .when_some(self.tower.note.clone(), |d, (text, ok)| {
                d.child(
                    div()
                        .pt_2()
                        .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
                )
            })
    }
}
