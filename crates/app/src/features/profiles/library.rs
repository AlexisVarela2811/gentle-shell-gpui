//! The library's own state: the maker it is filtered by, what the person
//! folded or opened, and the keyboard in the list. The rules (search,
//! groups, jobs) are `gentle_core::profiles`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gentle_core::list_nav;
use gentle_core::profiles::{Job, LibraryRow, group_profiles, in_use, library_rows};
use gentle_core::provider_brand::Brand;
use gpui_kit::*;

use super::ProfilesView;

#[derive(Default)]
pub(super) struct Library {
    /// The maker chip that is on.
    pub(super) maker: Option<Brand>,
    /// Groups the person folded (`true`) or opened, by their word.
    pub(super) folds: HashMap<Option<String>, bool>,
    /// The jobs opened to set one agent.
    pub(super) open_jobs: Vec<Job>,
    /// Where the list and the editor don't fit together, whether the editor
    /// is the one shown.
    pub(super) editing: bool,
    /// The screen's width, measured last frame, in px at 100 % (0 until
    /// measured).
    pub(super) width: Rc<Cell<f32>>,
    pub(super) scroll: ScrollHandle,
    /// The shown profile's row was scrolled to.
    pub(super) revealed: bool,
    /// The search takes the keyboard once the list is drawn.
    pub(super) focus_search: bool,
    /// One focus handle per row, made as it first draws.
    focus: RefCell<HashMap<String, FocusHandle>>,
}

impl Library {
    pub(super) fn opening() -> Self {
        Self {
            focus_search: true,
            ..Self::default()
        }
    }

    pub(super) fn row_focus(&self, row: &str, cx: &App) -> FocusHandle {
        self.focus
            .borrow_mut()
            .entry(row.to_string())
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }
}

/// A job's name and what it does.
pub(super) fn job_texts(job: Job) -> (&'static str, &'static str) {
    match job {
        Job::Orchestrator => (
            "profiles.job.orchestrator",
            "profiles.job.orchestrator_hint",
        ),
        Job::Explore => ("profiles.job.explore", "profiles.job.explore_hint"),
        Job::Build => ("profiles.job.build", "profiles.job.build_hint"),
        Job::Verify => ("profiles.job.verify", "profiles.job.verify_hint"),
        Job::Review => ("profiles.job.review", "profiles.job.review_hint"),
        Job::Judges => ("profiles.job.judges", "profiles.job.judges_hint"),
        Job::Other => ("profiles.job.other", "profiles.job.other_hint"),
    }
}

impl ProfilesView {
    /// The list as drawn: see [`library_rows`].
    pub(super) fn rows(&self, cx: &App) -> Vec<LibraryRow> {
        let repo = self.pin_winner();
        let used = in_use(
            &self.file.profiles,
            self.in_session.as_deref(),
            self.file.active.as_deref(),
            repo.as_deref(),
        );
        library_rows(
            &self.file.profiles,
            &self.profile_search.read(cx).value(),
            self.library.maker,
            &used,
            &self.library.folds,
        )
    }

    /// A row's key, for its focus; a heading that doesn't fold has none.
    pub(super) fn row_key(&self, row: &LibraryRow) -> Option<String> {
        match row {
            LibraryRow::Profile(ix) => Some(format!("profile {}", self.file.profiles[*ix].0)),
            LibraryRow::Group(group) if group.folds => {
                Some(format!("group {}", group.word.as_deref().unwrap_or("")))
            }
            _ => None,
        }
    }

    /// Open the shown profile's group, and scroll to its row on the next
    /// draw.
    pub(super) fn reveal_selected(&mut self) {
        self.library.revealed = false;
        let shown = self.selected.as_deref();
        let Some(at) = self.file.names().position(|name| Some(name) == shown) else {
            return;
        };
        if self.in_session.as_deref() == shown
            || self.file.active.as_deref() == shown
            || self.pin_winner().as_deref() == shown
        {
            return;
        }
        for group in group_profiles(self.file.names()) {
            if group.profiles.contains(&at) {
                let folded = self.library.folds.get(&group.word).copied();
                if folded.unwrap_or_else(|| group.starts_folded()) {
                    self.library.folds.insert(group.word, false);
                }
            }
        }
    }

    pub(super) fn fold(&mut self, word: Option<String>, folded: bool, cx: &mut Context<Self>) {
        self.library.folds.insert(word, folded);
        cx.notify();
    }

    /// Show every profile again: no search, no maker.
    pub(super) fn show_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library.maker = None;
        self.profile_search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.focus(window, cx);
        });
        cx.notify();
    }

    /// ↓ in the search goes to the list.
    pub(super) fn search_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if keystroke.key != "down"
            || keystroke.modifiers.modified()
            || !self.profile_search.focus_handle(cx).is_focused(window)
        {
            return false;
        }
        let first = self.rows(cx).iter().find_map(|row| self.row_key(row));
        let Some(first) = first else { return false };
        self.library.row_focus(&first, cx).focus(window, cx);
        cx.notify();
        true
    }

    /// ↑/↓/Home/End move along the rows; → and ← open and fold the group
    /// they are on. Enter and Space are the rows' own click.
    pub(super) fn list_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let rows = self.rows(cx);
        let keyed: Vec<(usize, String)> = rows
            .iter()
            .enumerate()
            .filter_map(|(ix, row)| Some((ix, self.row_key(row)?)))
            .collect();
        let Some(at) = keyed
            .iter()
            .position(|(_, key)| self.library.row_focus(key, cx).is_focused(window))
        else {
            return;
        };
        let next = match event.keystroke.key.as_str() {
            "up" => list_nav::cycle(at, keyed.len(), false),
            "down" => list_nav::cycle(at, keyed.len(), true),
            "home" => 0,
            "end" => keyed.len() - 1,
            side @ ("left" | "right") => {
                if let LibraryRow::Group(group) = &rows[keyed[at].0] {
                    self.fold(group.word.clone(), side == "left", cx);
                    cx.stop_propagation();
                }
                return;
            }
            _ => return,
        };
        let (row, key) = &keyed[next];
        self.library.row_focus(key, cx).focus(window, cx);
        self.library.scroll.scroll_to_item(*row);
        cx.stop_propagation();
        cx.notify();
    }
}
