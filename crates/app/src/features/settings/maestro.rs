//! UI testing: Maestro, set up and managed from one place. Install (Java when
//! missing, the CLI, the agent's tools), test the connection, disconnect, or
//! remove what the app installed. The work itself is `setup::maestro`.

use crate::shared::button::ActionButton;
use gpui_kit::assets::IconName;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::layout::{Tone, actions, note, row, section_described};
use super::{SettingsEvent, SettingsView};
use crate::features::setup::Words;
use crate::features::setup::maestro::{self, MaestroStatus};
use crate::shared::{language, ui};

/// Install output lines kept on screen.
const LOG_KEEP: usize = 8;

/// The section's own state.
#[derive(Default)]
pub(super) struct Maestro {
    status: Option<MaestroStatus>,
    /// What is running ("Installing Maestro…").
    job: Option<String>,
    log: Vec<String>,
    /// The last test or job result: text and whether it went well.
    note: Option<(String, bool)>,
    task: Option<Task<()>>,
}

/// What a job does on the background executor.
type Work = fn(&(dyn Fn(String) + Send + Sync), &Words) -> Result<(), String>;

impl SettingsView {
    /// Look at the machine again (CLI, Java, the agent's `mcp.json`).
    pub(super) fn refresh_maestro(&mut self, cx: &mut Context<Self>) {
        self.maestro.task = Some(cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { maestro::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.maestro.status = Some(status);
                cx.notify();
            });
        }));
    }

    /// Run `work`, streaming its output; `changes_agent` restarts the tabs'
    /// backends afterwards (when idle), so they pick the tools up or drop them.
    fn run_maestro(
        &mut self,
        label: String,
        work: Work,
        changes_agent: bool,
        cx: &mut Context<Self>,
    ) {
        if self.maestro.job.is_some() {
            return;
        }
        self.maestro.job = Some(label.clone());
        self.maestro.log.clear();
        self.maestro.note = None;
        let (tx, rx) = async_channel::unbounded::<String>();
        let words = Words::read(cx);
        self.maestro.task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move {
                let log = move |line: String| {
                    let _ = tx.send_blocking(line);
                };
                // The sender drops with `log` when this returns, ending the
                // stream below.
                work(&log, &words)
            });
            while let Ok(line) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    // Download progress lines replace each other.
                    if line.trim_start().ends_with(" MB")
                        && this.maestro.log.last().is_some_and(|l| l.ends_with(" MB"))
                    {
                        this.maestro.log.pop();
                    }
                    this.maestro.log.push(line);
                    let extra = this.maestro.log.len().saturating_sub(LOG_KEEP);
                    this.maestro.log.drain(..extra);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            let result = done.await;
            let status = cx
                .background_executor()
                .spawn(async { maestro::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.maestro.job = None;
                this.maestro.status = Some(status);
                this.maestro.note = Some(match result {
                    Ok(()) => (
                        format!(
                            "{label}: {}",
                            language::text(cx, "settings.integrations.maestro.done")
                        ),
                        true,
                    ),
                    Err(error) => (error, false),
                });
                if changes_agent {
                    cx.emit(SettingsEvent::Changed);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn test_maestro(&mut self, cx: &mut Context<Self>) {
        if self.maestro.job.is_some() {
            return;
        }
        self.maestro.job = Some(language::text(cx, "settings.integrations.maestro.job_test"));
        self.maestro.note = None;
        let words = Words::read(cx);
        self.maestro.task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { maestro::test_connection(&words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.maestro.job = None;
                this.maestro.note = Some(match result {
                    Ok(line) => {
                        let ok = line.contains("connected");
                        (line, ok)
                    }
                    Err(error) => (error, false),
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn maestro_section(&self, cx: &mut Context<Self>) -> Div {
        let section = section_described(
            IconName::Smartphone,
            language::text(cx, "settings.integrations.maestro.section"),
            language::text(cx, "settings.integrations.maestro.description"),
        );
        let Some(status) = &self.maestro.status else {
            return section.child(
                h_flex()
                    .gap_2()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(Spinner::new().xsmall().color(ui::accent_icon()))
                    .child(language::text(cx, "settings.integrations.maestro.looking")),
            );
        };
        let busy = self.maestro.job.is_some();
        let (state, color) = match (status.cli.is_some(), status.connected) {
            (true, true) => (
                language::text(cx, "settings.integrations.maestro.ready"),
                ui::success(),
            ),
            (true, false) => (
                language::text(cx, "settings.integrations.maestro.installed_offline"),
                ui::warning(),
            ),
            (false, true) => (
                language::text(cx, "settings.integrations.maestro.connected_no_cli"),
                ui::danger(),
            ),
            (false, false) => (
                language::text(cx, "settings.integrations.maestro.not_installed"),
                ui::faint(),
            ),
        };
        let action = |id: &'static str, icon: IconName, label: String| {
            ActionButton::new(id)
                .small()
                .secondary()
                .icon(Icon::new(icon))
                .label(label)
                .disabled(busy)
        };
        section
            .child(h_flex().pb_2().child(ui::chip(state, color)))
            .child(row(
                language::text(cx, "settings.integrations.maestro.cli"),
                status
                    .cli
                    .as_ref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| {
                        language::text(cx, "settings.integrations.maestro.cli_missing")
                    }),
            ))
            .child(row(
                language::text(cx, "settings.integrations.maestro.java"),
                status
                    .java
                    .as_ref()
                    .map(|(home, major)| format!("Java {major} · {}", home.display()))
                    .unwrap_or_else(|| {
                        language::text(cx, "settings.integrations.maestro.java_missing")
                    }),
            ))
            .child(row(
                language::text(cx, "settings.integrations.maestro.agent_tools"),
                if status.connected {
                    language::text(cx, "settings.integrations.maestro.connected")
                } else {
                    language::text(cx, "settings.integrations.maestro.not_connected")
                },
            ))
            .child(
                actions()
                    .mt_3()
                    .when(status.connected, |d| {
                        d.child(
                            action(
                                "maestro-test",
                                IconName::CircleCheck,
                                language::text(cx, "settings.integrations.maestro.test"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.test_maestro(cx))),
                        )
                        .child(
                            action(
                                "maestro-disconnect",
                                IconName::Unlink,
                                language::text(cx, "settings.integrations.maestro.disconnect"),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let label =
                                    language::text(cx, "settings.integrations.maestro.disconnect");
                                this.run_maestro(label, maestro::disconnect, true, cx)
                            })),
                        )
                    })
                    .when(status.app_owned, |d| {
                        d.child(
                            action(
                                "maestro-remove",
                                IconName::Trash,
                                language::text(cx, "settings.integrations.maestro.remove"),
                            )
                            .tooltip(language::text(
                                cx,
                                "settings.integrations.maestro.remove_tooltip",
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let label =
                                    language::text(cx, "settings.integrations.maestro.remove");
                                this.run_maestro(label, maestro::remove, status_connected(this), cx)
                            })),
                        )
                    })
                    .child(
                        action(
                            "maestro-docs",
                            IconName::ArrowUpRight,
                            language::text(cx, "settings.integrations.maestro.docs"),
                        )
                        .on_click(|_, _, cx| cx.open_url("https://docs.maestro.dev")),
                    )
                    .child(
                        action(
                            "maestro-refresh",
                            IconName::RefreshCw,
                            language::text(cx, "settings.integrations.maestro.check_again"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.refresh_maestro(cx))),
                    )
                    .when(!status.connected || status.cli.is_none(), |d| {
                        d.child(
                            ActionButton::new("maestro-install")
                                .small()
                                .primary()
                                .icon(Icon::new(IconName::ArrowDown))
                                .label(if status.cli.is_some() {
                                    language::text(
                                        cx,
                                        "settings.integrations.maestro.connect_agent",
                                    )
                                } else {
                                    language::text(cx, "settings.integrations.maestro.install")
                                })
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let label = language::text(
                                        cx,
                                        "settings.integrations.maestro.job_install",
                                    );
                                    this.run_maestro(label, maestro::install, true, cx)
                                })),
                        )
                    }),
            )
            .when_some(self.maestro.job.clone(), |d, job| {
                d.child(
                    h_flex()
                        .pt_2()
                        .gap_2()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(Spinner::new().xsmall().color(ui::accent_icon()))
                        .child(format!("{job}…")),
                )
            })
            .when(!self.maestro.log.is_empty(), |d| {
                d.child(
                    ui::well_box().mt_2().px_3().py_2().gap_0p5().children(
                        self.maestro
                            .log
                            .iter()
                            .map(|line| div().text_color(ui::muted()).child(line.clone())),
                    ),
                )
            })
            .when_some(self.maestro.note.clone(), |d, (text, ok)| {
                d.child(
                    div()
                        .pt_2()
                        .child(note(if ok { Tone::Success } else { Tone::Danger }, text)),
                )
            })
    }
}

fn status_connected(view: &SettingsView) -> bool {
    view.maestro
        .status
        .as_ref()
        .is_some_and(|status| status.connected)
}
