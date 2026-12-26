//! The shown profile's other actions: this repository, the session's
//! binding, applying it again, and the profile itself.

use crate::shared::button::ActionButton;
use gentle_core::profiles::PinRead;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::*;

use crate::features::profiles::{Leave, NameMode, ProfilesView};
use crate::shared::language;
use crate::shared::ui;

type Run = fn(&mut ProfilesView, &mut Window, &mut Context<ProfilesView>);

/// One entry, and whether it can run now.
struct Entry {
    icon: IconName,
    label: String,
    enabled: bool,
    run: Run,
}

impl ProfilesView {
    pub(super) fn render_more_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let name = self.selected.as_deref().unwrap_or_default();
        let here = |read: Option<&PinRead>| matches!(read, Some(PinRead::Valid(p)) if p == name);
        let pinned = here(self.pin.as_ref().map(|pin| &pin.local));
        let declared = here(self.pin.as_ref().map(|pin| &pin.repo));
        let entry = |icon, label: &'static str, enabled, run: Run| Entry {
            icon,
            label: language::text(cx, label),
            enabled,
            run,
        };
        let mut groups = vec![
            vec![
                entry(
                    IconName::GitBranch,
                    if pinned {
                        "profiles.footer.unpin_repo"
                    } else {
                        "profiles.footer.pin_repo"
                    },
                    self.pin.is_some(),
                    |this, _, cx| this.toggle_repo_pin(cx),
                ),
                entry(
                    IconName::Upload,
                    if declared {
                        "profiles.footer.unpublish"
                    } else {
                        "profiles.footer.publish"
                    },
                    true,
                    |this, _, cx| this.publish(cx),
                ),
                entry(
                    IconName::Unlink,
                    "profiles.footer.clear_session",
                    true,
                    |this, _, cx| this.clear_session(cx),
                ),
            ],
            vec![
                entry(
                    IconName::Copy,
                    "profiles.list.duplicate",
                    true,
                    |this, window, cx| this.leave(Leave::Duplicate, window, cx),
                ),
                entry(
                    IconName::Pencil,
                    "profiles.list.rename",
                    true,
                    |this, window, cx| this.open_name(NameMode::Rename, window, cx),
                ),
                entry(
                    IconName::Upload,
                    "profiles.list.export",
                    true,
                    |this, _, cx| this.export_profile(cx),
                ),
                entry(
                    IconName::Trash,
                    "profiles.list.delete",
                    true,
                    |this, _, cx| this.request_delete(cx),
                ),
            ],
        ];
        // Where the profile already applies its button is gone; saving an
        // edit doesn't apply it, so it can still be applied again.
        let mut again = Vec::new();
        if self.applied_in_session() {
            again.push(entry(
                IconName::CircleCheck,
                "profiles.more.session_again",
                true,
                |this, _, cx| this.use_in_session(cx),
            ));
        }
        if self.applied_as_default() {
            again.push(entry(
                IconName::Star,
                "profiles.more.default_again",
                true,
                |this, _, cx| this.request_make_default(cx),
            ));
        }
        if !again.is_empty() {
            groups.insert(0, again);
        }
        let groups = std::rc::Rc::new(groups);
        let weak = cx.entity().downgrade();
        ui::tab_stop(
            ActionButton::new("profile-more")
                .small()
                .icon(Icon::new(IconName::Ellipsis))
                .tooltip(language::text(cx, "profiles.more.title"))
                .disabled(self.busy),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
            for (at, group) in groups.iter().enumerate() {
                if at > 0 {
                    menu = menu.separator();
                }
                for entry in group {
                    let (weak, run) = (weak.clone(), entry.run);
                    menu = menu.item(
                        PopupMenuItem::new(entry.label.clone())
                            .icon(Icon::new(entry.icon))
                            .disabled(!entry.enabled)
                            .on_click(move |_, window, cx| {
                                let _ = weak.update(cx, |this, cx| run(this, window, cx));
                            }),
                    );
                }
            }
            menu
        })
    }
}
