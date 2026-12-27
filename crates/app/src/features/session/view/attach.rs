//! What waits beside an input's text, as it is drawn: the strip of tiles over
//! it, the chips in it, and the veil while files are dragged over it.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InlineTokenContext, InputToken};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::*;

use super::{FileStrip, file_tile, image_tile, number_badge};
use crate::features::session::attach::{IMAGE_TOKEN_ID, Tile};
use crate::features::session::attachments::{self, AttachedFile, Attachment, PastedText};
use crate::shared::{language, ui};

/// The veil a drop target wears while files are dragged over it.
pub(crate) const DROP_VEIL: &str = "drop-veil";

/// Asked to drop a tile.
pub(crate) type Remove = Rc<dyn Fn(Tile, &mut Window, &mut App)>;

/// The strip's tiles: numbered image thumbnails, then the files in the same
/// tile, then the long pastes, each with its ×, which asks to `remove` it,
/// when it can be. None with nothing to show.
pub(crate) fn attach_strip(
    (images, files, pasted): (&[Attachment], &[AttachedFile], &[PastedText]),
    remove: Option<Remove>,
    cx: &App,
) -> Option<Div> {
    if images.is_empty() && files.is_empty() && pasted.is_empty() {
        return None;
    }
    let cross = |id: (&'static str, usize), tile: Tile| {
        let remove = remove.clone()?;
        Some(remove_button(id, move |_, window, cx| {
            remove(tile, window, cx)
        }))
    };
    let images = images.iter().enumerate().map(|(ix, attachment)| {
        image_tile(
            Some(attachment.image.clone()),
            rems(64. / 16.),
            rems(64. / 16.),
        )
        .debug_selector(move || format!("composer-image-{ix}"))
        .child(number_badge(ix + 1))
        .children(
            cross(("attachment-remove", ix), Tile::Image(ix)).map(|cross| {
                cross
                    .debug_selector(move || format!("attachment-remove-{ix}"))
                    .aria_label(
                        language::text(cx, "session.composer.remove_image")
                            .replace("{}", &(ix + 1).to_string()),
                    )
                    .test_support()
            }),
        )
    });
    let says = language::text(cx, "session.composer.remove");
    let files = files.iter().enumerate().map(|(ix, file)| {
        let tip: SharedString = format!(
            "{} ({})",
            file.path.display(),
            attachments::human_size(file.bytes)
        )
        .into();
        file_tile(("file-tile", ix), &file.name, tip, FileStrip::Composer)
            .debug_selector(move || format!("composer-file-{ix}"))
            .children(cross(("file-remove", ix), Tile::File(ix)).map(|cross| {
                cross
                    .debug_selector(move || format!("file-remove-{ix}"))
                    .aria_label(format!("{says} {}", file.name))
                    .test_support()
            }))
    });
    let pastes = pasted.iter().enumerate().map(|(ix, paste)| {
        let unit = if paste.lines == 1 {
            language::text(cx, "session.composer.pasted_lines.one")
        } else {
            language::text(cx, "session.composer.pasted_lines.other")
        };
        pasted_card(ix + 1, paste, &unit).children(
            cross(("pasted-remove", ix), Tile::Pasted(ix)).map(|cross| {
                cross
                    .aria_label(
                        language::text(cx, "session.composer.remove_pasted")
                            .replace("{}", &(ix + 1).to_string()),
                    )
                    .test_support()
            }),
        )
    });
    Some(
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .children(images)
            .children(files)
            .children(pastes),
    )
}

/// A pasted text's or an image's `#N` chip in the input.
pub(crate) fn attach_token(token: &InlineTokenContext) -> InputToken {
    let icon = match token.token().id().as_ref() {
        IMAGE_TOKEN_ID => IconName::Image,
        _ => IconName::FileText,
    };
    token_chip(token, ui::info(), icon)
}

/// `token` as a chip in `tint`, its `icon` first.
pub(super) fn token_chip(token: &InlineTokenContext, tint: Hsla, icon: IconName) -> InputToken {
    let chip = InputToken::new(token).icon(icon).text_color(tint);
    if token.is_selected() {
        chip
    } else {
        chip.bg(tint.opacity(0.12)).border_color(tint.opacity(0.22))
    }
}

/// The target itself (S10), in place of the `surface_hover` tint that reads as
/// a card: one veil over all of it, no card and no border, the inbox tray and
/// two lines of words centred. The same serves a drag from Finder and one
/// from the file tree (S12).
pub(crate) fn drop_veil(cx: &App) -> Div {
    // The veil fades in (`ui::veil`: no travel); the icon and the words
    // pop in over it, and with reduced motion both are just there.
    let veil = ui::veil(DROP_VEIL).map_element(|veil| veil.debug_selector(|| DROP_VEIL.into()));
    let words = ui::pop_in(
        "drop-veil-words",
        v_flex()
            .items_center()
            .child(
                Icon::new(IconName::Inbox)
                    .with_size(px(44.))
                    .text_color(ui::petal()),
            )
            .child(
                div()
                    .mt(rems(14. / 16.))
                    .text_size(rems(20. / 16.))
                    .line_height(rems(28. / 16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .child(language::text(cx, "session.view.drop_files")),
            )
            .child(
                div()
                    .mt(rems(5. / 16.))
                    .text_size(rems(13. / 16.))
                    .line_height(rems(19. / 16.))
                    .text_color(ui::muted())
                    .child(language::text(cx, "session.view.drop_hint")),
            ),
    );
    div().absolute().inset_0().child(veil).child(
        div()
            .absolute()
            .inset_0()
            .pb(rems(8. / 16.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(words),
    )
}

/// The × in an attachment's top-right corner.
fn remove_button(
    id: impl Into<ElementId>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .role(Role::Button)
        .absolute()
        .top(rems(3. / 16.))
        .right(rems(3. / 16.))
        .size(rems(18. / 16.))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(ui::well())
        .cursor_pointer()
        .hover(|s| s.bg(ui::danger()))
        .tooltip(|window, cx| {
            Tooltip::new(language::text(cx, "session.composer.remove")).build(window, cx)
        })
        .on_click(on_click)
        .child(Icon::new(IconName::X).xsmall().text_color(ui::fg()))
}

/// Pasted text `n` waiting to be sent: a page with its first lines in tiny
/// type, then `#N` and how many lines it has, in the `unit` the interface
/// language counts lines in.
fn pasted_card(n: usize, paste: &PastedText, unit: &str) -> Div {
    let lines = format!("+{} {unit}", paste.lines);
    h_flex()
        .relative()
        .flex_shrink_0()
        .h(rems(64. / 16.))
        .pl(rems(7. / 16.))
        .pr(rems(30. / 16.))
        .gap_2p5()
        .rounded_lg()
        .border_1()
        .border_color(ui::border_strong())
        .bg(ui::surface())
        .child(
            div()
                .flex_shrink_0()
                .w(rems(38. / 16.))
                .h(rems(48. / 16.))
                .p(rems(4. / 16.))
                .rounded_md()
                .overflow_hidden()
                .border_1()
                .border_color(ui::border())
                .bg(ui::well())
                .font_family(ui::mono())
                .text_size(ui::code_rems(5.))
                .line_height(ui::code_rems(6.))
                .text_color(ui::faint())
                .whitespace_nowrap()
                .child(paste.preview.clone()),
        )
        .child(
            v_flex()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            Icon::new(IconName::FileText)
                                .xsmall()
                                .text_color(ui::muted()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ui::fg())
                                .child(format!("#{n}")),
                        ),
                )
                .child(
                    div()
                        .text_size(rems(11. / 16.))
                        .text_color(ui::muted())
                        .child(lines),
                ),
        )
}
