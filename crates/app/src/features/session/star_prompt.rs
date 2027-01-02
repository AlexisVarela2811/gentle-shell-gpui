//! An optional transcript tail, never a message sent to the agent.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use gentle_core::star_prompt::{Offer, Progress, REPOS};
use gentle_core::transcript::{Item, assistant_visible};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use super::SessionView;
use crate::shared::{button::ActionButton, language, themes, ui};

const KEY: &str = "githubStarPrompt";
const IDLE: Duration = Duration::from_secs(30);

/// One claim per app launch, even when multiple panes finish together.
struct Invitation {
    path: PathBuf,
    progress: Progress,
    claimed: bool,
}
impl Global for Invitation {}

pub(crate) fn init(cx: &mut App) {
    if let Some(path) = themes::store_path() {
        init_at(path, cx);
    }
}

pub(super) fn init_at(path: PathBuf, cx: &mut App) {
    if let Some(invitation) = Invitation::load(path) {
        cx.set_global(invitation);
    }
}

impl Invitation {
    fn load(path: PathBuf) -> Option<Self> {
        let progress = match themes::read_key(&path, KEY) {
            Some(value) => serde_json::from_value(value).ok()?,
            None => Progress::default(),
        };
        Some(Self {
            path,
            progress,
            claimed: false,
        })
    }

    fn save(&mut self) {
        if serde_json::to_value(&self.progress)
            .and_then(|value| {
                themes::write_key(&self.path, KEY, value).map_err(serde_json::Error::io)
            })
            .is_err()
        {
            self.claimed = true;
        }
    }

    fn dismiss(cx: &mut App) {
        let invitation = cx.global_mut::<Self>();
        invitation.progress.dismissed = true;
        invitation.save();
    }
}

#[derive(Default)]
pub(super) struct Prompt {
    timer: Option<Task<()>>,
    offer: Option<Offer>,
    conversation: u64,
    item_count: usize,
}

impl SessionView {
    fn has_pending_stars(&self) -> bool {
        matches!(self.star_prompt.offer, Some(Offer::Busy | Offer::Retry(_)))
            && self.star_prompt.conversation == self.conversation()
    }

    pub(super) fn star_prompt_sent(&mut self, cx: &mut Context<Self>) {
        if self.has_pending_stars() {
            return;
        }
        self.star_prompt = Prompt::default();
        if cx.has_global::<Invitation>() {
            let invitation = cx.global_mut::<Invitation>();
            if !invitation.claimed && invitation.progress.record_send() {
                invitation.save();
            }
        }
    }

    pub(super) fn wait_to_offer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An explicit action belongs to the chat, not just its original reply.
        if self.has_pending_stars() && self.star_prompt.conversation == self.identity.shown() {
            if self.finished_answer() {
                self.star_prompt.item_count = self.transcript.items.len();
            }
            return;
        }
        if cx
            .try_global::<Invitation>()
            .is_some_and(|i| !i.claimed && i.progress.eligible())
            && !self.is_remote()
            && self.finished_answer()
        {
            self.star_prompt.conversation = self.identity.shown();
            self.star_prompt.item_count = self.transcript.items.len();
            self.arm_star_prompt(window, cx);
        }
    }

    fn finished_answer(&self) -> bool {
        self.transcript.items.last().is_some_and(|item| {
            matches!(
                item,
                Item::Assistant {
                    streaming: false,
                    error: None,
                    ..
                }
            ) && assistant_visible(item, false)
        })
    }

    pub(super) fn star_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.star_prompt.timer.is_some() {
            self.arm_star_prompt(window, cx);
        }
    }

    fn arm_star_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.star_prompt.timer = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(IDLE).await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.star_prompt.timer = None;
                if !window.is_window_active()
                    || !this.focus_handle.contains_focused(window, cx)
                    || !this.list.at_bottom()
                    || !this.composer.read(cx).value().is_empty()
                    || !this.attachments.is_empty()
                    || !this.files.is_empty()
                    || !this.extension.dialogs.is_empty()
                    || !this.same_answer()
                    || cx.global::<Invitation>().claimed
                {
                    return;
                }
                cx.global_mut::<Invitation>().claimed = true;
                this.star_prompt.offer = Some(Offer::Ready);
                cx.notify();
            });
        }));
    }

    fn same_answer(&self) -> bool {
        self.star_prompt.conversation == self.conversation()
            && self.star_prompt.item_count == self.transcript.items.len()
            && !self.stoppable()
            && self.finished_answer()
    }

    pub(super) fn star_offer(&self) -> Option<Offer> {
        self.star_prompt.offer.filter(|_| self.same_answer())
    }

    fn star_repos(&mut self, cx: &mut Context<Self>) {
        if self.star_offer().is_none() {
            return;
        }
        let Some(batch) = self.star_prompt.offer.as_mut().and_then(Offer::begin) else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { batch.run(star) })
                .await;
            // A successful click still counts if the originating tab was closed.
            if result == Offer::Thanks {
                cx.update(Invitation::dismiss);
            }
            let _ = this.update(cx, |this, cx| {
                if this.star_prompt.offer == Some(Offer::Busy) {
                    this.star_prompt.offer = Some(result);
                    cx.notify();
                }
            });
            if result == Offer::Thanks {
                cx.background_executor().timer(Duration::from_secs(4)).await;
                let _ = this.update(cx, |this, cx| {
                    this.star_prompt.offer = None;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn star_row(&self, offer: Offer, cx: &mut Context<Self>) -> Div {
        let row = v_flex()
            .w_full()
            .min_w_0()
            .border_t_1()
            .border_color(ui::border())
            .pt_4()
            .gap_2()
            .text_size(rems(13. / 16.))
            .text_color(ui::fg());
        if offer == Offer::Thanks {
            return row.child(language::text(cx, "session.star.thanks"));
        }
        let title = match offer {
            Offer::Retry(_) => language::text(cx, "session.star.failed")
                .replace("{count}", &offer.completed().to_string()),
            _ => language::text(cx, "session.star.invite"),
        };
        let label = match offer {
            Offer::Busy => language::text(cx, "session.star.busy"),
            Offer::Retry(_) => language::text(cx, "session.star.retry"),
            _ => language::text(cx, "session.star.action"),
        };
        row.child(title)
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_1p5()
                    .children(REPOS.map(|repo| {
                        div()
                            .rounded_md()
                            .bg(ui::surface())
                            .px_2()
                            .py_1()
                            .font_family(ui::mono())
                            .text_size(rems(11. / 16.))
                            .child(repo)
                    })),
            )
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .gap_2()
                    .pt_1()
                    .child(
                        ActionButton::new("star-repos")
                            .debug_selector(|| "star-repos".into())
                            .small()
                            .outline()
                            .text_color(ui::petal())
                            .icon(Icon::new(IconName::Github))
                            .label(label)
                            .disabled(offer == Offer::Busy)
                            .on_click(cx.listener(|this, _, _, cx| this.star_repos(cx))),
                    )
                    .child(
                        ActionButton::new("dismiss-star-prompt")
                            .debug_selector(|| "dismiss-star-prompt".into())
                            .small()
                            .ghost()
                            .label(language::text(cx, "session.star.dismiss"))
                            .disabled(offer == Offer::Busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                Invitation::dismiss(cx);
                                this.star_prompt.offer = None;
                                cx.notify();
                            })),
                    ),
            )
    }
}

// Only called by the explicit action, never by rendering or an idle timer.
fn star_command(gh: &std::path::Path, repo: &str) -> std::process::Command {
    let mut command = pi_rpc::command(gh);
    command
        .args([
            "api",
            "--hostname",
            "github.com",
            "--method",
            "PUT",
            &format!("user/starred/Gentleman-Programming/{repo}"),
        ])
        .env("PATH", pi_rpc::child_path())
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn star(repo: &str) -> bool {
    let Some(gh) = pi_rpc::find_program("gh") else {
        return false;
    };
    let Ok(mut child) = star_command(&gh, repo).spawn() else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, Offer, star_command};
    use gentle_core::transcript::Block;
    use gpui_kit::TestAppContext;

    #[gpui::test]
    fn pending_stars_survive_new_turns_only_in_the_original_chat(cx: &mut TestAppContext) {
        let (view, cx) = super::super::view_tests::rooted_tab(cx);
        view.update_in(cx, |view, window, cx| {
            view.apply_state(&serde_json::json!({"sessionId":"first"}));
            let mut offer = Offer::Ready;
            let batch = offer.begin().unwrap();
            view.star_prompt.conversation = view.conversation();
            for pending in [offer, batch.run(|repo| repo != "engram")] {
                view.star_prompt.offer = Some(pending);
                view.star_prompt_sent(cx);
                view.transcript.items.push(Item::Assistant {
                    blocks: vec![Block::Text("Next answer".into())],
                    streaming: false,
                    error: None,
                });
                view.wait_to_offer(window, cx);
                assert_eq!(view.star_offer(), Some(pending));
            }
            assert_eq!(view.star_offer().unwrap().completed(), 3);
            view.apply_state(&serde_json::json!({"sessionId":"second"}));
            view.wait_to_offer(window, cx);
            assert_eq!(view.star_offer(), None);
        });
    }

    #[test]
    fn github_cli_inherits_the_desktop_search_path() {
        let command = star_command("gh".as_ref(), "engram");
        let path = command.get_envs().find(|(key, _)| *key == "PATH");
        assert_eq!(
            path.and_then(|(_, value)| value),
            Some(pi_rpc::child_path().as_os_str())
        );
    }
}
