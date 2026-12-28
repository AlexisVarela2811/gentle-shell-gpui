//! Unsaved edits when the screen goes without asking: another screen took
//! its place, or a shortcut closed it. They wait for the rest of the run,
//! one profile per machine, and come back with that profile.

use std::collections::HashMap;

use gentle_core::profiles::{OrchestratorMode, Routing};
use gpui_kit::*;

use super::ProfilesView;

/// One profile's edits, as the screen's draft holds them.
pub(super) struct ParkedDraft {
    pub(super) profile: String,
    draft: Routing,
    mode: OrchestratorMode,
    controlled: bool,
}

/// By machine (`None`: this computer).
#[derive(Default)]
struct Parked(HashMap<Option<String>, ParkedDraft>);

impl Global for Parked {}

/// The edits waiting for a profile of `machine`.
pub(super) fn take(machine: Option<&str>, cx: &mut App) -> Option<ParkedDraft> {
    cx.default_global::<Parked>()
        .0
        .remove(&machine.map(str::to_string))
}

impl ProfilesView {
    /// Keep the shown profile's unsaved edits aside before another shows.
    pub(super) fn set_aside(&mut self) {
        if let Some(profile) = &self.selected
            && self.change_count() > 0
        {
            self.parked = Some(ParkedDraft {
                profile: profile.clone(),
                draft: self.draft.clone(),
                mode: self.draft_mode,
                controlled: self.draft_controlled,
            });
        }
    }

    /// The screen is going: keep its unsaved edits, or the ones it was
    /// keeping that never showed.
    pub(super) fn park(&mut self, cx: &mut App) {
        self.set_aside();
        if let Some(edits) = self.parked.take() {
            cx.default_global::<Parked>()
                .0
                .insert(self.machine.clone(), edits);
        }
    }

    /// The profile now shown gets back the edits waiting for it.
    pub(super) fn unpark(&mut self) {
        let shown = self.selected.as_deref();
        if self
            .parked
            .as_ref()
            .is_some_and(|parked| Some(parked.profile.as_str()) == shown)
            && let Some(parked) = self.parked.take()
        {
            self.draft = parked.draft;
            self.draft_mode = parked.mode;
            self.draft_controlled = parked.controlled;
        }
    }
}
