//! The menu over a file link in the pane (S12, S13): its entries for a file
//! and for a folder, named for the system it runs on, and the menu itself,
//! in the Windows menu style: a rounded surface with a hairline, roomy rows
//! led by their label and no icons, the current one in the brand rose.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::shared::{language, themes::palette, ui};

/// The systems the menu names its reveal entry for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum System {
    Macos,
    Windows,
    Linux,
}

impl System {
    /// The one the app runs on.
    pub(super) fn here() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    /// The catalog key of the reveal entry, as the file tree names it.
    fn reveal_key(self) -> &'static str {
        match self {
            Self::Macos => "files.tree.reveal_finder",
            Self::Windows => "files.tree.reveal_explorer",
            Self::Linux => "files.tree.reveal_manager",
        }
    }
}

/// What choosing an entry of the menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// A file in the app's viewer, at its line.
    Viewer,
    /// The path in the system's own opener.
    System,
    /// The path in the file manager, selected.
    Reveal,
    /// PR #1310, round 5: a web link in the browser.
    OpenLink,
}

impl Choice {
    /// The catalog key of the entry on `system`.
    pub(super) fn key(self, system: System) -> &'static str {
        match self {
            Self::Viewer => "terminal.link_menu.open",
            Self::System => "terminal.link_menu.open_with",
            Self::Reveal => system.reveal_key(),
            Self::OpenLink => "terminal.link_menu.open_link",
        }
    }
}

/// The entries of the menu, in order. A folder has nothing to show in the
/// viewer, so the other two only.
pub(super) fn choices(dir: bool) -> &'static [Choice] {
    if dir {
        &[Choice::System, Choice::Reveal]
    } else {
        &[Choice::Viewer, Choice::System, Choice::Reveal]
    }
}

/// The text of the entries, in [`choices`]' order, as the menu draws them
/// for `system`.
pub(super) fn labels(dir: bool, system: System, cx: &App) -> Vec<String> {
    choices(dir)
        .iter()
        .map(|choice| language::text(cx, choice.key(system)))
        .collect()
}

/// PR #1310, round 5: the text of a web link's menu, its one entry, as
/// the menu draws it for `system`.
pub(super) fn web_labels(system: System, cx: &App) -> Vec<String> {
    [Choice::OpenLink]
        .iter()
        .map(|choice| language::text(cx, choice.key(system)))
        .collect()
}

/// What the menu tells the pane: an entry was chosen, the pointer
/// entered one, left the menu, or it closes.
pub(super) enum MenuEvent {
    Choose(Choice),
    /// PR #1310, round 4: the pointer entered an entry, the interaction
    /// that asks for the menu's keys.
    Entered,
    /// PR #1310, round 4: the pointer left the menu's surface. The menu
    /// occludes what is behind it, so its frame's own hover's end never
    /// comes; the pane tells a leave within its reach from one without.
    Left,
    Dismiss,
}

/// The background of an entry: the brand rose while it is the current
/// selection (the keyboard's or the pointer's), the menu's own surface
/// otherwise.
pub(super) fn entry_background(selected: bool) -> Option<Hsla> {
    selected.then(ui::petal)
}

/// The text of an entry: over the rose, the palette's text for the accent
/// (white on a light theme), which reads on it at 4.5:1; the foreground
/// otherwise.
pub(super) fn entry_foreground(selected: bool) -> Hsla {
    if selected {
        palette(|p| p.on_accent)
    } else {
        ui::fg()
    }
}

/// The link menu: the entries in [`choices`]' order, the one highlighted
/// (by the arrows or by the pointer) and the focus its keys need. Its keys
/// and a press outside it end in it, so none of them reaches the program.
pub(super) struct Menu {
    pub(super) focus_handle: FocusHandle,
    entries: Vec<(Choice, SharedString)>,
    selected: Option<usize>,
}

impl Menu {
    /// The menu for `entries` (each with its label), empty of a highlight.
    pub(super) fn new(entries: Vec<(Choice, SharedString)>, cx: &mut App) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            entries,
            selected: None,
        }
    }

    /// S12: the arrows move the highlight, wrapping around at both ends;
    /// Enter chooses the highlighted entry, Escape closes. Every one of
    /// these keys ends here.
    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let count = self.entries.len();
        let current = self.selected;
        let wraps =
            |from: usize, step: isize| ((from as isize + step).rem_euclid(count as isize)) as usize;
        match event.keystroke.key.as_str() {
            "up" => {
                let next = current.map_or(count.saturating_sub(1), |ix| wraps(ix, -1));
                self.highlight(next, cx);
            }
            "down" => {
                let next = current.map_or(0, |ix| wraps(ix, 1));
                self.highlight(next, cx);
            }
            "enter" => {
                if let Some((choice, _)) = self.selected.and_then(|ix| self.entries.get(ix)) {
                    cx.emit(MenuEvent::Choose(*choice));
                }
            }
            "escape" => cx.emit(MenuEvent::Dismiss),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn highlight(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.selected = Some(ix);
        cx.notify();
    }

    /// The current selection: the entry the arrows or the pointer put the
    /// brand rose on.
    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) fn highlighted(&self) -> Option<Choice> {
        self.selected
            .and_then(|ix| self.entries.get(ix))
            .map(|(choice, _)| *choice)
    }

    #[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
    pub(super) fn labels(&self) -> Vec<&str> {
        self.entries
            .iter()
            .map(|(_, label)| label.as_ref())
            .collect()
    }

    /// The pointer entered (`hovered`) or left an entry: entering makes it
    /// the current one; leaving clears it, unless the keyboard is in use, so
    /// the highlight stays where the next arrow key moves on from.
    fn on_hover(&mut self, ix: usize, hovered: &bool, window: &mut Window, cx: &mut Context<Self>) {
        if *hovered {
            self.highlight(ix, cx);
            cx.emit(MenuEvent::Entered);
        } else if self.selected == Some(ix) && !window.last_input_was_keyboard() {
            self.selected = None;
            cx.notify();
        }
    }

    /// S12: a click on an entry chooses it.
    fn on_click(
        &mut self,
        ix: usize,
        _event: &ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = Some(ix);
        if let Some((choice, _)) = self.entries.get(ix) {
            cx.emit(MenuEvent::Choose(*choice));
        }
    }

    /// S12: a press outside the menu closes it.
    fn on_mouse_down_out(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(MenuEvent::Dismiss);
    }

    /// One entry, in the Windows menu style: a roomy row of the menu's
    /// radius, its label leading and no icon; the current one in the brand
    /// rose with the text that reads on it.
    fn entry(
        &self,
        ix: usize,
        label: &SharedString,
        radius: Pixels,
        cx: &Context<Self>,
    ) -> AnyElement {
        let selected = self.selected == Some(ix);
        div()
            .id(ElementId::NamedInteger(
                "terminal-link-menu-entry".into(),
                ix as u64,
            ))
            .debug_selector(move || format!("terminal-link-menu-entry-{ix}"))
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .aria_selected(selected)
            .h(rems(1.625))
            .px_2()
            .rounded(radius)
            .items_center()
            .cursor_pointer()
            .when_some(entry_background(selected), |this, bg| this.bg(bg))
            .text_color(entry_foreground(selected))
            .on_hover(
                cx.listener(move |this, hovered, window, cx| {
                    this.on_hover(ix, hovered, window, cx)
                }),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(
                cx.listener(move |this, event, window, cx| this.on_click(ix, event, window, cx)),
            )
            .child(label.clone())
            .into_any_element()
    }
}

impl EventEmitter<MenuEvent> for Menu {}

impl Focusable for Menu {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The kit's menu radius (8 px at 100 %, with the interface size) for
        // the surface and its rows alike.
        let radius = cx.theme().radius;
        let entries = self.entries.clone();
        ui::island(cx)
            .id("terminal-link-menu-list")
            .role(Role::Menu)
            .occlude()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down_out(cx.listener(Self::on_mouse_down_out))
            .on_hover(cx.listener(|_, hovered, _, cx| {
                if !hovered {
                    cx.emit(MenuEvent::Left);
                }
            }))
            .flex()
            .flex_col()
            .rounded(cx.theme().radius)
            .p_1()
            .gap_y_0p5()
            .text_sm()
            .min_w(rems(8.))
            .children(
                entries
                    .iter()
                    .enumerate()
                    .map(|(ix, (_, label))| self.entry(ix, label, radius, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::Hsla;
    use gpui_kit::TestAppContext;

    use super::{System, entry_background, entry_foreground, labels, web_labels};
    use crate::shared::{themes::palette, ui};

    /// PR #1310, round 5 (S3, S5): a web link's menu has one entry, "Open
    /// link", in English and in Spanish.
    #[gpui::test]
    fn a_web_links_menu_has_the_open_link_entry_alone(cx: &mut TestAppContext) {
        let english = cx.update(|cx| {
            crate::shared::language::use_for_test("en", cx);
            web_labels(System::here(), cx)
        });
        assert_eq!(english, ["Open link"]);
        let spanish = cx.update(|cx| {
            crate::shared::language::use_for_test("es", cx);
            web_labels(System::here(), cx)
        });
        assert_eq!(spanish, ["Abrir enlace"]);
    }

    /// S13: the current entry is drawn in the brand rose with the palette's
    /// text over it; the other entries leave the menu's surface as it is.
    #[test]
    fn a_highlighted_entry_takes_the_brand_rose() {
        assert_eq!(entry_background(true), Some(ui::petal()));
        assert_eq!(entry_background(false), None);
        assert_eq!(entry_foreground(false), ui::fg());
        assert_eq!(entry_foreground(true), palette(|p| p.on_accent));
    }

    /// S13: that text reads on the rose in every built-in theme, the light
    /// ones too.
    #[test]
    fn the_text_of_the_highlighted_entry_reads_on_the_rose_in_every_theme() {
        use gentle_core::contrast::{AA_TEXT, Rgb, ratio};
        let catalog = crate::shared::themes::load_catalog(Vec::new(), Vec::new());
        let too_low = catalog
            .iter()
            .filter_map(|theme| {
                let p = ui::Palette::new(theme, crate::shared::themes::Glass::DEFAULT);
                let rgb = |c: Hsla| {
                    let c = gpui_kit::Rgba::from(c);
                    Rgb([c.r, c.g, c.b].map(f64::from))
                };
                let ratio = ratio(rgb(p.on_accent), rgb(p.accent));
                (ratio < AA_TEXT).then(|| format!("{} {ratio:.2}", theme.name))
            })
            .collect::<Vec<_>>();
        assert!(!catalog.is_empty());
        assert!(too_low.is_empty(), "{}", too_low.join("\n"));
    }

    /// S12: each system's menu, from one machine: a file's three entries and
    /// a folder's two, with the file manager's own reveal text, in English
    /// and in Spanish.
    #[gpui::test]
    fn the_link_menu_names_its_entries_for_each_system(cx: &mut TestAppContext) {
        let english = |dir: bool, system: System| {
            cx.update(|cx| crate::shared::language::use_for_test("en", cx));
            cx.update(|cx| labels(dir, system, cx))
        };
        assert_eq!(
            english(false, System::Macos),
            ["Open file", "Open with default app", "Reveal in Finder"]
        );
        assert_eq!(
            english(false, System::Windows),
            [
                "Open file",
                "Open with default app",
                "Reveal in File Explorer"
            ]
        );
        assert_eq!(
            english(false, System::Linux),
            [
                "Open file",
                "Open with default app",
                "Reveal in File Manager"
            ]
        );
        assert_eq!(
            english(true, System::Macos),
            ["Open with default app", "Reveal in Finder"]
        );
        assert_eq!(
            english(true, System::Windows),
            ["Open with default app", "Reveal in File Explorer"]
        );
        assert_eq!(
            english(true, System::Linux),
            ["Open with default app", "Reveal in File Manager"]
        );

        let spanish = |dir: bool, system: System| {
            cx.update(|cx| crate::shared::language::use_for_test("es", cx));
            cx.update(|cx| labels(dir, system, cx))
        };
        assert_eq!(
            spanish(false, System::Macos),
            [
                "Abrir archivo",
                "Abrir con la app predeterminada",
                "Mostrar en el Finder"
            ]
        );
        assert_eq!(
            spanish(false, System::Windows),
            [
                "Abrir archivo",
                "Abrir con la app predeterminada",
                "Mostrar en el Explorador de archivos"
            ]
        );
        assert_eq!(
            spanish(false, System::Linux),
            [
                "Abrir archivo",
                "Abrir con la app predeterminada",
                "Mostrar en el gestor de archivos"
            ]
        );
        assert_eq!(
            spanish(true, System::Macos),
            ["Abrir con la app predeterminada", "Mostrar en el Finder"]
        );
        assert_eq!(
            spanish(true, System::Windows),
            [
                "Abrir con la app predeterminada",
                "Mostrar en el Explorador de archivos"
            ]
        );
        assert_eq!(
            spanish(true, System::Linux),
            [
                "Abrir con la app predeterminada",
                "Mostrar en el gestor de archivos"
            ]
        );
    }
}
