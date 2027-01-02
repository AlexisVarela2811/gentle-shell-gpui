//! How the library shows in the player: the switch to it, saving, exporting
//! and the groove beside the controls, and the saved pieces and playlists.

use std::rc::Rc;

use gentle_core::music::library::{Library, Piece, Playlist};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Escape, Input};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::popover::{Popover, PopoverState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::Music;
use super::library::{Doomed, Naming, Tab};
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

type Run = Rc<dyn Fn(&mut Music, &mut Window, &mut Context<Music>)>;

impl Music {
    /// The switch between what plays and the library.
    pub(super) fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let labels = ["music.tab.now", "music.tab.library"].map(|key| language::text(cx, key));
        let this = cx.entity().downgrade();
        h_flex().flex_none().child(ui::segmented(
            "music-tab",
            language::text(cx, "music.title"),
            &labels,
            Some(usize::from(self.shelf.tab == Tab::Library)),
            move |at, _, cx| {
                let tab = if *at == 0 { Tab::Now } else { Tab::Library };
                let _ = this.update(cx, |this, cx| this.show_tab(tab, cx));
            },
        ))
    }

    /// Keep the piece you hear, or that it is kept.
    pub(super) fn render_save(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let saved = self.is_saved();
        let (icon, tip) = if saved {
            (IconName::Check, "music.saved_tip")
        } else {
            (IconName::Save, "music.save_tip")
        };
        ui::tab_stop(
            ActionButton::new("music-save")
                .ghost()
                .small()
                .icon(Icon::new(icon))
                .tooltip(language::text(cx, tip))
                .debug_selector(move || {
                    let state = if saved { "saved" } else { "unsaved" };
                    format!("music-save-{state}")
                })
                .loading(self.shelf.changing)
                .disabled(saved)
                .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
        )
    }

    /// The groove and the export of the piece you hear.
    pub(super) fn render_extras(&self, cx: &mut Context<Self>) -> Option<Div> {
        let groove = self.render_groove(cx);
        // Only a state that says which piece this is can vouch for its file.
        let export = self.audible().map(|audible| {
            let name = audible.name.clone();
            ui::tab_stop(
                ActionButton::new("music-export")
                    .small()
                    .icon(Icon::new(IconName::Download))
                    .label(language::text(cx, "music.export"))
                    .tooltip(language::text(cx, "music.export_tip"))
                    .debug_selector(|| "music-export".into())
                    .loading(self.shelf.exporting.is_some())
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.export(name.clone(), None, cx)),
                    ),
            )
        });
        if groove.is_none() && export.is_none() {
            return None;
        }
        Some(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().children(groove))
                .children(export),
        )
    }

    /// The groove picker: the one that plays, or the chosen one until it does.
    fn render_groove(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let grooves = self.grooves()?.clone();
        let pending = self.shelf.pending_groove.as_ref();
        let pending = pending.map(|pending| pending.name.clone());
        let current = pending.clone().or_else(|| grooves.current.clone());
        let shown = current
            .clone()
            .unwrap_or_else(|| language::text(cx, "music.groove.own"));
        let next_bar = language::text(cx, "music.groove.pending");
        let title = language::text(cx, "music.groove.title");
        let mut label = format!("{title}: {shown}");
        if pending.is_some() {
            label = format!("{label} · {next_bar}");
        }
        let trigger = ui::tab_stop(
            ActionButton::new("music-groove")
                .small()
                .max_w_full()
                .min_w_0()
                .overflow_hidden()
                .label(label)
                .dropdown_caret(true)
                .debug_selector({
                    let waits = pending.is_some();
                    move || format!("music-groove{}", if waits { "-pending" } else { "" })
                }),
        );
        let this = cx.entity().downgrade();
        let popover = Popover::new("music-groove-picker")
            .anchor(Anchor::TopLeft)
            .trigger(trigger)
            .w(rems(420. / 16.))
            .appearance(false)
            .content(move |_, window, cx| {
                let choices = &grooves.choices;
                let start = choices
                    .iter()
                    .position(|groove| Some(&groove.name) == current.as_ref())
                    .unwrap_or(0);
                let keys = ui::PopoverKeys::new("music-groove-keys", start, window, cx);
                let (cursor, scroll) = (keys.cursor(cx), keys.scroll(cx));
                let names: Rc<[String]> = choices.iter().map(|g| g.name.clone()).collect();
                let this = this.clone();
                let pick = move |at: usize,
                                 popover: &mut PopoverState,
                                 window: &mut Window,
                                 cx: &mut Context<PopoverState>| {
                    popover.dismiss(window, cx);
                    let name = names[at].clone();
                    let _ = this.update(cx, |this, cx| this.choose_groove(name, cx));
                };
                let rows = choices.iter().enumerate().map(|(at, groove)| {
                    let chosen = Some(&groove.name) == current.as_ref();
                    let waits = Some(&groove.name) == pending.as_ref();
                    let pick = pick.clone();
                    let content = v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .text_size(rems(13. / 16.))
                                .text_color(ui::fg())
                                .child(groove.name.clone())
                                .when(waits, |row| {
                                    row.child(
                                        div()
                                            .text_xs()
                                            .text_color(ui::faint())
                                            .child(next_bar.clone()),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .child(groove.description.clone()),
                        );
                    ui::picker_row(
                        ("music-groove-row", at),
                        at == cursor,
                        chosen,
                        None,
                        content,
                    )
                    .aria_label(format!("{}: {}", groove.name, groove.description))
                    .on_hover(keys.hover(at))
                    .on_click(
                        cx.listener(move |popover, _, window, cx| pick(at, popover, window, cx)),
                    )
                    .test_support()
                });
                let list = v_flex()
                    .id("music-groove-list")
                    .role(Role::ListBox)
                    .aria_label(title.clone())
                    .max_h(window.viewport_size().height * 0.6)
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .p(rems(6. / 16.))
                    .children(rows);
                let list = keys.list(list, choices.len(), pick);
                ui::island(cx).w_full().child(ui::popover_in(
                    ElementId::Name("music-groove-in".into()),
                    div()
                        .relative()
                        .child(list)
                        .vertical_scrollbar(&scroll)
                        .debug_selector(|| "music-groove-card".into()),
                ))
            });
        Some(popover.into_any_element())
    }

    pub(super) fn render_library(&self, cx: &mut Context<Self>) -> Div {
        let shelf = v_flex().track_focus(&self.shelf.focus).gap_1();
        let Some(library) = &self.shelf.library else {
            // Read, and it couldn't be: the note under it says why.
            return shelf.when(self.shelf.changing, |shelf| {
                shelf.py_4().items_center().child(ui::spinner(
                    gpui_kit::component::Size::Small,
                    ui::accent_icon(),
                ))
            });
        };
        if library.pieces.is_empty() && library.playlists.is_empty() {
            return shelf.child(empty(cx));
        }
        let names: Rc<[Playlist]> = library.playlists.clone().into();
        shelf
            .when(!library.playlists.is_empty(), |shelf| {
                shelf
                    .child(ui::section_label(language::text(
                        cx,
                        "music.library.playlists",
                    )))
                    .children(
                        library
                            .playlists
                            .iter()
                            .enumerate()
                            .map(|(at, playlist)| self.render_playlist(at, playlist, library, cx)),
                    )
                    .child(div().h_2())
            })
            .child(ui::section_label(language::text(
                cx,
                "music.library.pieces",
            )))
            .children(library.pieces.is_empty().then(|| empty(cx)))
            .children(library.pieces.iter().enumerate().map(
                |(at, piece)| match &self.shelf.naming {
                    Some((Naming::Piece(id) | Naming::Playlist(id), ..)) if *id == piece.id => {
                        self.render_naming(cx).into_any_element()
                    }
                    _ => self.render_piece(at, piece, &names, cx).into_any_element(),
                },
            ))
    }

    /// The name field, in the place of its piece.
    fn render_naming(&self, cx: &mut Context<Self>) -> Div {
        let Some((naming, input, _)) = &self.shelf.naming else {
            return div();
        };
        let icon = match naming {
            Naming::Piece(_) => IconName::Pencil,
            Naming::Playlist(_) => IconName::Plus,
        };
        ui::field()
            .debug_selector(|| "music-naming".into())
            // Only the field, not the player.
            .on_action(cx.listener(|this, _: &Escape, window, cx| this.stop_naming(window, cx)))
            .child(Icon::new(icon).small().text_color(ui::faint()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(input).appearance(false).small()),
            )
            .child(
                ui::key_button("music-name-save", "↵")
                    .aria_label(language::text(cx, "music.library.name_save"))
                    .on_click(cx.listener(|this, _, _, cx| this.submit_name(cx)))
                    .test_support(),
            )
    }

    fn render_piece(
        &self,
        at: usize,
        piece: &Piece,
        playlists: &Rc<[Playlist]>,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut details = piece.details.clone();
        if !piece.mood.is_empty() {
            details = format!("{details} · \u{201c}{}\u{201d}", piece.mood);
        }
        let more = more_button(
            ("music-piece-more", at),
            &piece.name,
            self.shelf.changing,
            cx,
        );
        let (piece, playlists) = (piece.clone(), playlists.clone());
        let this = cx.entity().downgrade();
        let row = self.render_row(
            ("music-piece-play", at),
            ("play-piece", piece.id.clone()),
            &piece.name,
            details,
            cx,
        );
        row.child(
            more.dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                let (id, name) = (piece.id.clone(), piece.name.clone());
                let rename = item(&this, "music.library.rename", IconName::Pencil, cx, {
                    let (id, name) = (id.clone(), name.clone());
                    move |this, window, cx| {
                        this.start_naming(Naming::Piece(id.clone()), name.clone(), window, cx)
                    }
                });
                let export = item(&this, "music.library.export", IconName::Download, cx, {
                    let (id, name) = (id.clone(), name.clone());
                    move |this, _, cx| this.export(name.clone(), Some(id.clone()), cx)
                });
                let delete = item(&this, "music.library.delete_item", IconName::Trash, cx, {
                    let (id, name) = (id.clone(), name.clone());
                    move |this, window, cx| {
                        let (id, name) = (id.clone(), name.clone());
                        this.confirm_delete(Doomed::Piece { id, name }, window, cx)
                    }
                });
                let add = {
                    let (this, playlists) = (this.clone(), playlists.clone());
                    move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
                        add_menu(menu, &this, &id, &playlists, cx)
                    }
                };
                menu.item(rename)
                    .submenu_with_icon(
                        Some(Icon::new(IconName::Plus)),
                        language::text(cx, "music.library.add"),
                        window,
                        cx,
                        add,
                    )
                    .item(export)
                    .separator()
                    .item(delete.danger())
            }),
        )
    }

    /// A playlist, and its pieces under it once unfolded.
    fn render_playlist(
        &self,
        at: usize,
        playlist: &Playlist,
        library: &Library,
        cx: &mut Context<Self>,
    ) -> Div {
        let name = playlist.name.clone();
        let pieces: Vec<&Piece> = library.pieces_of(playlist).collect();
        let open = self.shelf.unfolded.as_ref() == Some(&name);
        let count = match pieces.len() {
            1 => language::text(cx, "music.library.count_one"),
            n => language::text(cx, "music.library.count").replace("{count}", &n.to_string()),
        };
        let this = cx.entity().downgrade();
        let fold = ui::tab_stop(
            ActionButton::new(("music-playlist-fold", at))
                .ghost()
                .xsmall()
                .icon(Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                }))
                .tooltip(language::text(cx, "music.library.fold").replace("{name}", &name))
                .debug_selector(move || format!("music-playlist-fold-{at}"))
                .aria_expanded(open)
                .on_click(cx.listener({
                    let name = name.clone();
                    move |this, _, _, cx| {
                        let shown = this.shelf.unfolded.take();
                        this.shelf.unfolded = (shown.as_ref() != Some(&name)).then(|| name.clone());
                        cx.notify();
                    }
                })),
        );
        let more = more_button(("music-playlist-more", at), &name, self.shelf.changing, cx);
        let row = self
            .render_row(
                ("music-playlist-play", at),
                ("play-playlist", name.clone()),
                &name,
                count,
                cx,
            )
            .child(fold)
            .child(more.dropdown_menu_with_anchor(Anchor::TopRight, {
                let name = name.clone();
                move |menu, _, cx| {
                    let name = name.clone();
                    let label = "music.library.delete_playlist_item";
                    let delete = item(
                        &this,
                        label,
                        IconName::Trash,
                        cx,
                        move |this, window, cx| {
                            let name = name.clone();
                            this.confirm_delete(Doomed::Playlist { name }, window, cx)
                        },
                    );
                    menu.item(delete.danger())
                }
            }));
        v_flex().gap_1().child(row).when(open, |list| {
            list.child(
                v_flex().pl(rems(30. / 16.)).gap_1().children(
                    pieces.into_iter().enumerate().map(|(piece_at, piece)| {
                        self.render_listed(at, piece_at, &name, piece, cx)
                    }),
                ),
            )
        })
    }

    /// A piece in an unfolded playlist.
    fn render_listed(
        &self,
        at: usize,
        piece_at: usize,
        playlist: &str,
        piece: &Piece,
        cx: &mut Context<Self>,
    ) -> Div {
        let tip = language::text(cx, "music.library.remove")
            .replace("{name}", &piece.name)
            .replace("{playlist}", playlist);
        let (id, playlist) = (piece.id.clone(), playlist.to_string());
        h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(ui::muted())
                    .child(piece.name.clone()),
            )
            .child(ui::tab_stop(
                ActionButton::new(SharedString::from(format!("music-listed-{at}-{piece_at}")))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Minus))
                    .tooltip(tip)
                    .debug_selector(move || format!("music-listed-remove-{at}-{piece_at}"))
                    .disabled(self.shelf.changing)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.take_from_playlist(id.clone(), playlist.clone(), cx)
                    })),
            ))
    }

    /// The common part of a piece's and a playlist's row: play it, its name
    /// and a line about it. `plays` is the action and what it takes.
    fn render_row(
        &self,
        id: (&'static str, usize),
        plays: (&'static str, String),
        name: &str,
        details: String,
        cx: &mut Context<Self>,
    ) -> Div {
        let (action, value) = plays;
        let tip = language::text(cx, "music.library.play").replace("{name}", name);
        let plays = name.to_string();
        h_flex()
            .gap_2()
            .child(ui::tab_stop(
                ActionButton::new(id)
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::Play))
                    .tooltip(tip)
                    .debug_selector(move || format!("{}-{}", id.0, id.1))
                    .disabled(self.job.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.play_saved(action, value.clone(), plays.clone(), cx)
                    })),
            ))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(rems(13. / 16.))
                            .text_color(ui::fg())
                            .truncate()
                            .child(name.to_string()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(ui::muted())
                            .truncate()
                            .child(details),
                    ),
            )
    }
}

/// How to save the first one.
fn empty(cx: &App) -> Div {
    v_flex()
        .debug_selector(|| "music-library-empty".into())
        .py_4()
        .gap_1()
        .items_center()
        .text_center()
        .child(Icon::new(IconName::Music).text_color(ui::faint()))
        .child(
            div()
                .text_sm()
                .text_color(ui::fg())
                .child(language::text(cx, "music.library.empty")),
        )
        .child(
            div()
                .text_xs()
                .text_color(ui::muted())
                .child(language::text(cx, "music.library.empty_hint")),
        )
}

fn more_button(id: (&'static str, usize), name: &str, busy: bool, cx: &App) -> ActionButton {
    ui::tab_stop(
        ActionButton::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Ellipsis))
            .tooltip(language::text(cx, "music.library.more").replace("{name}", name))
            .debug_selector(move || format!("{}-{}", id.0, id.1))
            .disabled(busy),
    )
}

/// A menu entry that acts on the player.
fn item(
    this: &WeakEntity<Music>,
    label: &'static str,
    icon: IconName,
    cx: &App,
    run: impl Fn(&mut Music, &mut Window, &mut Context<Music>) + 'static,
) -> PopupMenuItem {
    entry(this, language::text(cx, label), Rc::new(run)).icon(Icon::new(icon))
}

fn entry(this: &WeakEntity<Music>, label: String, run: Run) -> PopupMenuItem {
    let this = this.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = this.update(cx, |this, cx| run(this, window, cx));
    })
}

/// The playlists to add the piece `id` to (the ones that have it, marked),
/// and a new one.
fn add_menu(
    menu: PopupMenu,
    this: &WeakEntity<Music>,
    id: &str,
    playlists: &[Playlist],
    cx: &App,
) -> PopupMenu {
    let menu = playlists.iter().fold(menu, |menu, playlist| {
        let has_it = playlist.pieces.iter().any(|piece| piece == id);
        let (id, name) = (id.to_string(), playlist.name.clone());
        let add = entry(
            this,
            name.clone(),
            Rc::new(move |this, _, cx| this.add_to_playlist(id.clone(), name.clone(), cx)),
        );
        menu.item(add.checked(has_it).disabled(has_it))
    });
    let id = id.to_string();
    menu.when(!playlists.is_empty(), PopupMenu::separator)
        .item(item(
            this,
            "music.library.new_playlist",
            IconName::Plus,
            cx,
            move |this, window, cx| {
                this.start_naming(Naming::Playlist(id.clone()), String::new(), window, cx)
            },
        ))
}
