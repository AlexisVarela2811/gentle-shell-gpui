//! Store actions: writing `profiles.json`, Save, Use in this session, Make
//! default, the repository pin, Publish, Export and Import, and the name and
//! leave flows. On the RPC path the same actions are whole-store `set_config`
//! writes guarded by the last `writeRevision`, and Publish is the `pins`
//! store's `repo` layer. Make default and Use in this session are Gentle
//! Shell's `apply_profile` when it advertises it; otherwise Make default
//! stays on the files. Clearing the session binding is its
//! `clear_profile_binding` where advertised, else `/gentle:profiles clear`.

use std::path::{Path, PathBuf};

use gentle_core::profiles::{
    PROFILE_EXPORT_FILE, PinRead, ProfileExport, ProfilesFile, Routing, normalize_routing,
    parse_model_ref, parse_profile_export, parse_profiles, serialize_profile_export,
};
use gpui_kit::*;
use pi_rpc::desktop_rpc::{
    ApplyProfileResult, ClearBindingStatus, ConfigStore, ProfileApplyMode, ProfileNote,
    ProfileNoteLevel,
};

use super::apply::{DefaultPlan, MakeDefaultOutcome, make_default, plan_make_default};
use super::env::{ApplyAnswer, ConfigOutcome, ProfileApply};
use super::files::{
    DiskWriteError, ProfileEdit, apply_profile_edit, fallbacks_write, files_job_start,
    follow_fallbacks, profiles_write, read_orchestrator_settings, update_profiles_on_disk,
    write_atomic,
};
use super::pins::{
    clear_pin, follow_renamed_pin, local_pin_write, read_pin_status, renamed_pin_write,
    repo_pin_write, write_pin,
};
use super::{Backend, Confirm, Leave, NameMode, ProfilesEvent, ProfilesView, Tone};
use crate::shared::language;

/// The committed declaration, as the RPC path names it.
const DECLARATION: &str = ".pi/gentle-ai/profile.json";

/// The stores Make default may have written through `apply_profile`.
const APPLIED_STORES: [ConfigStore; 5] = [
    ConfigStore::Profiles,
    ConfigStore::Pins,
    ConfigStore::Models,
    ConfigStore::Subagents,
    ConfigStore::ManagedAssets,
];

/// The folder Export opens in: Gentle Shell's config home on this computer,
/// where `/gentle:profiles import` finds it, once the homes are resolved
/// (`None` until then); another machine's tab has none here, so `home`.
pub(super) fn export_folder(
    config_home: Option<&Path>,
    remote: bool,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if remote {
        home
    } else {
        config_home.map(Path::to_path_buf)
    }
}

/// Gentle Shell's notes as one status line, in order.
fn notes_text(notes: &[ProfileNote]) -> String {
    notes
        .iter()
        .map(|note| note.text.trim())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How Gentle Shell's `switchLiveOrchestrator` (gentle-pi
/// `extensions/gentle-ai.ts`) says Pi refused the profile's model for want
/// of credentials: "no authentication is configured for {provider}; this
/// session keeps its current model."
const NO_AUTHENTICATION: &str = "no authentication is configured for ";

/// [`NO_AUTHENTICATION`] for `provider`, up to its `;`.
fn no_authentication(provider: &str) -> String {
    format!("{NO_AUTHENTICATION}{provider};")
}

/// [`notes_text`] without the lines saying `provider` has no
/// authentication: the warning that replaces them says it.
pub(super) fn notes_besides(notes: &[ProfileNote], provider: &str) -> String {
    let said = no_authentication(provider);
    let kept: Vec<ProfileNote> = notes
        .iter()
        .map(|note| ProfileNote {
            level: note.level,
            text: note
                .text
                .lines()
                .filter(|line| !line.contains(&said))
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect();
    notes_text(&kept)
}

/// The provider whose missing sign-in keeps the session off the profile's
/// `orchestrator` (provider, id), from `current` (the session's model, when
/// known): Gentle Shell's notes say it has no authentication for it
/// ([`NO_AUTHENTICATION`]), or, for Use in this session (`mode`), that
/// provider offers none of the session's models (`providers`, once
/// reported). Make default touches the session only as its notes say.
/// `None` when the session is on the orchestrator or a sign-in isn't why.
pub(super) fn missing_sign_in(
    orchestrator: (&str, &str),
    current: Option<(&str, &str)>,
    providers: &[&str],
    notes: &[ProfileNote],
    mode: ProfileApplyMode,
) -> Option<String> {
    let provider = orchestrator.0;
    if current == Some(orchestrator) {
        return None;
    }
    let said = no_authentication(provider);
    let told = notes.iter().any(|note| note.text.contains(&said));
    let unoffered = mode == ProfileApplyMode::Session
        && !providers.is_empty()
        && !providers.contains(&provider);
    (told || unoffered).then(|| provider.to_string())
}

impl ProfilesView {
    /// Adopt a freshly read `ProfilesFile` from disk, keeping the selection
    /// and its unsaved edits as a load does (`apply_loaded`).
    fn adopt_disk_file(&mut self, latest: ProfilesFile) {
        let dirty = self.change_count() > 0;
        self.file = latest;
        self.reselect(dirty);
    }

    /// Write one profile edit to profiles.json (re-reading the file first on
    /// the direct-file path so changes from another session survive) or replace
    /// the `profiles` store over RPC (guarded by `expected_revision`), then
    /// adopt the resulting store.
    fn write_store(
        &mut self,
        edit: ProfileEdit,
        next: ProfilesFile,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        if self.is_rpc() {
            let write = match profiles_write(&next) {
                Ok(write) => write,
                Err(error) => {
                    return self.say(
                        format!(
                            "{} {error}",
                            language::text(cx, "profiles.error.not_saved_prefix")
                        ),
                        Tone::Bad,
                    );
                }
            };
            self.rpc_write(write, cx, move |this, result, cx| {
                // The Shell's normalized store is the truth; the draft it was
                // built from stands in only if that cannot be read back.
                this.file = result
                    .state
                    .value
                    .as_ref()
                    .and_then(|value| parse_profiles(&value.to_string()))
                    .map_or(next, |(file, _)| file);
                done(this, cx);
                // A pin's evaluation depends on which profiles exist.
                this.reread(&[ConfigStore::Pins], cx);
            });
            return;
        }
        let Some(env) = self.env.clone() else { return };
        let base = self.file.clone();
        self.run_io(
            cx,
            move || update_profiles_on_disk(&env.profiles_path(), &base, &edit),
            move |this, result, cx| match result {
                Ok(merged) => {
                    this.file = merged;
                    cx.emit(ProfilesEvent::Changed);
                    done(this, cx);
                }
                Err(DiskWriteError::Conflict { latest }) => {
                    // Unsaved edits survive only on a profile that still
                    // exists; adopting a file without it drops them.
                    let suffix = if this.change_count() > 0
                        && this.selected.as_ref().is_some_and(|s| !latest.has(s))
                    {
                        "profiles.error.conflict_deleted_suffix"
                    } else {
                        "profiles.error.conflict_suffix"
                    };
                    this.adopt_disk_file(*latest);
                    this.say(
                        format!(
                            "{}{}{}",
                            language::text(cx, "profiles.error.conflict_prefix"),
                            ConfigStore::Profiles,
                            language::text(cx, suffix)
                        ),
                        Tone::Bad,
                    );
                }
                Err(DiskWriteError::Failed(error)) => this.say(
                    format!(
                        "{} {error}",
                        language::text(cx, "profiles.say.written_failed_prefix")
                    ),
                    Tone::Bad,
                ),
            },
        );
    }

    /// The draft (routing, orchestrator mode and Controlled Engineering) as
    /// the edit and resulting store (create or update), or `None` when it
    /// already matches.
    fn saved_draft(&self) -> Result<Option<(ProfileEdit, ProfilesFile)>, String> {
        let Some(name) = &self.selected else {
            return Ok(None);
        };
        let normalized = normalize_routing(&self.draft.to_json()).unwrap_or_default();
        let stored = self
            .file
            .get(name)
            .map(|r| normalize_routing(&r.to_json()).unwrap_or_default());
        let workflow_saved = self.file.orchestrator_mode(name) == self.draft_mode
            && self.file.controlled_engineering(name) == self.draft_controlled;
        if stored.as_ref() == Some(&normalized) && workflow_saved {
            return Ok(None);
        }
        let edit = ProfileEdit::Save {
            name: name.clone(),
            config: self.draft.clone(),
            mode: self.draft_mode,
            controlled: self.draft_controlled,
        };
        apply_profile_edit(&self.file, &edit).map(|next| Some((edit, next)))
    }

    /// Save pending edits, then continue with `then` (told whether it saved).
    pub(super) fn save_then(
        &mut self,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, bool, &mut Context<Self>) + 'static,
    ) {
        match self.saved_draft() {
            Err(error) => self.say(
                format!(
                    "{} {error}",
                    language::text(cx, "profiles.error.not_saved_prefix")
                ),
                Tone::Bad,
            ),
            Ok(None) => then(self, false, cx),
            Ok(Some((edit, next))) => self.write_store(edit, next, cx, move |this, cx| {
                this.stored = this.draft.clone();
                this.stored_mode = this.draft_mode;
                this.stored_controlled = this.draft_controlled;
                then(this, true, cx);
            }),
        }
        cx.notify();
    }

    pub(super) fn save(&mut self, cx: &mut Context<Self>) {
        if self.change_count() == 0 {
            self.say(
                language::text(cx, "profiles.say.nothing_to_save"),
                Tone::Info,
            );
            cx.notify();
            return;
        }
        self.save_then(cx, |this, saved, cx| {
            let name = this.selected.clone().unwrap_or_default();
            this.say(
                if saved {
                    format!(
                        "{}{name}{}",
                        language::text(cx, "profiles.say.saved_prefix"),
                        language::text(cx, "profiles.say.named_suffix")
                    )
                } else {
                    language::text(cx, "profiles.say.nothing_to_save")
                },
                Tone::Good,
            );
        });
    }

    pub(super) fn use_in_session(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        if self.session_applies(cx) {
            self.save_then(cx, move |this, saved, cx| {
                if saved {
                    this.say(
                        format!(
                            "{}{name}{}",
                            language::text(cx, "profiles.say.saved_prefix"),
                            language::text(cx, "profiles.say.named_suffix")
                        ),
                        Tone::Good,
                    );
                }
                this.shell_apply(ProfileApply::new(name, ProfileApplyMode::Session), cx);
            });
            return;
        }
        // Another machine's session only ever gets a model from its own
        // store: never one read from this computer's files. Say why not.
        if let Some(machine) = self.machine.clone()
            && !self.is_rpc()
        {
            let why = self.remote_reason(&machine, cx);
            self.say(why, Tone::Bad);
            cx.notify();
            return;
        }
        self.save_then(cx, move |this, saved, cx| {
            let orchestrator = this.draft.orchestrator();
            let model = orchestrator
                .and_then(|e| e.model.as_deref())
                .and_then(parse_model_ref);
            let thinking = model
                .as_ref()
                .and_then(|_| orchestrator.and_then(|e| e.thinking.clone()));
            let prefix = if saved {
                format!(
                    "{}{name}{} ",
                    language::text(cx, "profiles.say.saved_prefix"),
                    language::text(cx, "profiles.say.named_suffix")
                )
            } else {
                String::new()
            };
            let live = match &model {
                Some((provider, id)) => format!(
                    "{} {provider}/{id}.",
                    language::text(cx, "profiles.say.switching_prefix")
                ),
                None => language::text(cx, "profiles.say.orchestrator_untouched"),
            };
            let text = format!(
                "{prefix}{}{name}{}{live}",
                language::text(cx, "profiles.say.using_prefix"),
                language::text(cx, "profiles.say.using_suffix")
            );
            match model
                .as_ref()
                .and_then(|model| this.cannot_switch(model, cx))
            {
                Some(why) => this.warn_sign_in(format!("{text} {why}")),
                None => this.say(text, Tone::Good),
            }
            cx.emit(ProfilesEvent::UseInSession {
                profile: name,
                model,
                thinking,
            });
        });
    }

    pub(super) fn request_make_default(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        if self.shell_applies(cx) {
            self.save_then(cx, move |this, saved, cx| {
                if saved {
                    this.say(
                        format!(
                            "{}{name}{}",
                            language::text(cx, "profiles.say.saved_prefix"),
                            language::text(cx, "profiles.say.named_suffix")
                        ),
                        Tone::Good,
                    );
                }
                this.shell_apply(ProfileApply::new(name, ProfileApplyMode::Default), cx);
            });
            return;
        }
        // Make default without `apply_profile` writes the files and Pi's
        // settings from here: never another machine's.
        if let Some(machine) = &self.machine {
            let text =
                language::text(cx, "profiles.error.remote_no_apply").replace("{machine}", machine);
            self.say(text, Tone::Bad);
            cx.notify();
            return;
        }
        self.save_then(cx, move |this, saved, cx| {
            let Some(env) = this.env.clone() else { return };
            let file = this.file.clone();
            let config = file.get(&name).cloned().unwrap_or_default();
            if saved {
                this.say(
                    format!(
                        "{}{name}{}",
                        language::text(cx, "profiles.say.saved_prefix"),
                        language::text(cx, "profiles.say.named_suffix")
                    ),
                    Tone::Good,
                );
            }
            this.run_io(
                cx,
                move || plan_make_default(&env, &file, &name, &config),
                |this, plan, _| this.confirm = Some(Confirm::MakeDefault(plan)),
            );
        });
    }

    pub(super) fn make_default(&mut self, plan: DefaultPlan, cx: &mut Context<Self>) {
        let Some(env) = self.env.clone() else { return };
        // Make default writes profiles.json itself, so on the RPC path it
        // must not race the Shell's writer in either direction: it starts
        // only from the freshest store (no write open, no read owed), and
        // holds every store write until it finishes.
        let file = match &mut self.backend {
            Backend::Rpc(remote) => match files_job_start(remote) {
                Ok(file) => file,
                Err(error) => {
                    self.say(error, Tone::Info);
                    cx.notify();
                    return;
                }
            },
            _ => self.file.clone(),
        };
        self.run_io(
            cx,
            move || {
                let outcome = make_default(&env, &file, &plan);
                (
                    outcome,
                    read_pin_status(&env.cwd),
                    read_orchestrator_settings(&env.settings_path()),
                )
            },
            |this, (outcome, pin, pi_default), cx| {
                if let Backend::Rpc(remote) = &mut this.backend {
                    remote.release();
                    // Make default wrote profiles.json and the pin directly:
                    // re-read them through the Shell so the next RPC write is
                    // guarded by the revisions it left, never by older ones.
                    this.reread(
                        &[
                            ConfigStore::Profiles,
                            ConfigStore::Pins,
                            ConfigStore::Models,
                            ConfigStore::Subagents,
                            ConfigStore::ManagedAssets,
                        ],
                        cx,
                    );
                } else {
                    this.pin = pin;
                }
                this.pi_default = pi_default;
                match outcome {
                    Ok(MakeDefaultOutcome::Applied(outcome)) => {
                        this.adopt_disk_file(outcome.file);
                        this.say(outcome.message, Tone::Good);
                        cx.emit(ProfilesEvent::Changed);
                        if let Some(entry) = outcome.orchestrator
                            && let Some(model) = entry.model.as_deref().and_then(parse_model_ref)
                        {
                            cx.emit(ProfilesEvent::SwitchOrchestrator {
                                model,
                                thinking: entry.thinking,
                            });
                        }
                    }
                    Ok(MakeDefaultOutcome::Reconfirm { file, plan, notice }) => {
                        this.adopt_disk_file(file);
                        this.say(notice, Tone::Info);
                        this.confirm = Some(Confirm::MakeDefault(plan));
                    }
                    Ok(MakeDefaultOutcome::Missing { file, message }) => {
                        this.adopt_disk_file(file);
                        this.say(message, Tone::Bad);
                        cx.emit(ProfilesEvent::Changed);
                    }
                    Err(error) => {
                        this.say(error, Tone::Bad);
                        cx.emit(ProfilesEvent::Changed);
                    }
                }
            },
        );
    }

    /// Ask Gentle Shell to apply a saved profile (`apply_profile`). Every
    /// store write waits until it answers.
    pub(super) fn shell_apply(&mut self, request: ProfileApply, cx: &mut Context<Self>) {
        let name = request.profile.clone();
        let sent = match (&self.backend, self.session.clone()) {
            (Backend::Rpc(_), _) | (_, None) => {
                self.with_remote(cx, |remote, port| remote.apply(port, request).map(drop))
            }
            (_, Some(session)) => {
                let asked = request.clone();
                let ticket =
                    session.update(cx, |session, cx| session.config_apply_profile(asked, cx));
                Some(ticket.map(|ticket| self.asked = Some((ticket, request))))
            }
        };
        match sent {
            Some(Ok(_)) => self.say(
                format!(
                    "{}{name}{}",
                    language::text(cx, "profiles.say.applying_prefix"),
                    language::text(cx, "profiles.say.applying_suffix")
                ),
                Tone::Info,
            ),
            Some(Err(failure)) => self.say(
                format!(
                    "\"{name}\"{}{}",
                    language::text(cx, "profiles.say.not_applied_mid"),
                    failure.message()
                ),
                Tone::Bad,
            ),
            None => {}
        }
        self.sync_busy();
        cx.notify();
    }

    /// Gentle Shell answered an apply: ask the human with its exact dialog,
    /// or show its notes. Nothing is ever confirmed here.
    pub(super) fn apply_answered(
        &mut self,
        request: ProfileApply,
        result: ApplyProfileResult,
        cx: &mut Context<Self>,
    ) {
        let name = request.profile.clone();
        let mode = request.mode;
        match ApplyAnswer::new(&request, result) {
            ApplyAnswer::Confirm {
                title,
                message,
                retry,
            } => {
                self.status = None;
                self.confirm = Some(super::Confirm::ApplyProfile {
                    title,
                    message,
                    retry,
                });
            }
            ApplyAnswer::Done { applied, notes } => {
                let text = notes_text(&notes);
                if applied {
                    match self.stays_without_sign_in(&name, &notes, mode, cx) {
                        Some((warning, provider)) => {
                            let rest = notes_besides(&notes, &provider);
                            self.warn_sign_in(if rest.is_empty() {
                                warning
                            } else {
                                format!("{warning} {rest}")
                            });
                        }
                        None => {
                            let text = if text.is_empty() {
                                format!(
                                    "{}{name}{}",
                                    language::text(cx, "profiles.say.applied_prefix"),
                                    language::text(cx, "profiles.say.named_suffix")
                                )
                            } else {
                                text
                            };
                            self.say(text, Tone::Good);
                        }
                    }
                    cx.emit(ProfilesEvent::Changed);
                    if mode == ProfileApplyMode::Default {
                        self.refresh_after_shell_apply(cx);
                    }
                } else {
                    let text = if text.is_empty() {
                        format!(
                            "{}{name}{}",
                            language::text(cx, "profiles.say.shell_did_not_apply_prefix"),
                            language::text(cx, "profiles.say.named_suffix")
                        )
                    } else {
                        text
                    };
                    let failed = notes
                        .iter()
                        .any(|note| note.level != ProfileNoteLevel::Info);
                    self.say(text, if failed { Tone::Bad } else { Tone::Info });
                    // A rollback may have restored part of what was written.
                    if mode == ProfileApplyMode::Default {
                        self.refresh_after_shell_apply(cx);
                    }
                }
            }
        }
        cx.notify();
    }

    /// `profile` applied (`mode`), but the tab's session stays off its
    /// orchestrator for want of a sign-in on its machine (see
    /// [`missing_sign_in`]): the warning saying so, and that provider.
    fn stays_without_sign_in(
        &self,
        profile: &str,
        notes: &[ProfileNote],
        mode: ProfileApplyMode,
        cx: &App,
    ) -> Option<(String, String)> {
        let (provider, id) = self
            .file
            .get(profile)
            .and_then(Routing::orchestrator)
            .and_then(|entry| entry.model.as_deref())
            .and_then(parse_model_ref)?;
        let session = self.session.as_ref()?.read(cx);
        let (on, on_id, current) = session.current_model()?;
        let choices = session.model_choices();
        let providers: Vec<&str> = choices.iter().map(|m| m.provider.as_str()).collect();
        let missing = missing_sign_in(
            (&provider, &id),
            Some((&on, &on_id)),
            &providers,
            notes,
            mode,
        )?;
        let key = match mode {
            ProfileApplyMode::Session => "profiles.say.no_sign_in",
            ProfileApplyMode::Default => "profiles.say.no_sign_in_default",
        };
        let text = language::text(cx, key)
            .replace("{profile}", profile)
            .replace("{current}", &current)
            .replace("{machine}", &self.machine_label(cx))
            .replace("{provider}", &missing);
        Some((text, missing))
    }

    /// Before the screen's own `set_model` switch to `model` (provider,
    /// id): why it can't, when that provider offers none of the session's
    /// models (once reported).
    fn cannot_switch(&self, (provider, id): &(String, String), cx: &App) -> Option<String> {
        let session = self.session.as_ref()?.read(cx);
        let choices = session.model_choices();
        let providers: Vec<&str> = choices.iter().map(|m| m.provider.as_str()).collect();
        let missing = missing_sign_in(
            (provider, id),
            None,
            &providers,
            &[],
            ProfileApplyMode::Session,
        )?;
        Some(
            language::text(cx, "profiles.say.cannot_switch")
                .replace("{model}", &format!("{provider}/{id}"))
                .replace("{machine}", &self.machine_label(cx))
                .replace("{provider}", &missing),
        )
    }

    /// The tab's machine by name, or this computer.
    pub(super) fn machine_label(&self, cx: &App) -> String {
        match &self.machine {
            Some(machine) => machine.clone(),
            None => language::text(cx, "profiles.say.this_computer"),
        }
    }

    /// Show `text` as a warning that offers Sign in.
    fn warn_sign_in(&mut self, text: String) {
        self.say(text, Tone::Warn);
        self.sign_in = true;
    }

    /// Sign in, from the status line: the tab's machine's Sign in screen
    /// (this computer's for a local tab).
    pub(crate) fn press_sign_in(&mut self, cx: &mut Context<Self>) {
        cx.emit(ProfilesEvent::SignIn);
    }

    /// Gentle Shell's Make default wrote the stores and Pi's settings: read
    /// them again, so the screen and the next write follow what it left.
    fn refresh_after_shell_apply(&mut self, cx: &mut Context<Self>) {
        self.reread(&APPLIED_STORES, cx);
        self.read_agents(false, cx);
    }

    pub(super) fn toggle_repo_pin(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        if self.is_rpc() {
            self.save_then(cx, move |this, _, cx| {
                let (write, pinned) = match local_pin_write(this.pin.as_ref(), &name) {
                    Ok(write) => write,
                    Err(error) => return this.say(error, Tone::Bad),
                };
                let message = if pinned {
                    language::text(cx, "profiles.pin.removed_clone_rpc")
                } else {
                    format!(
                        "{}{name}{}",
                        language::text(cx, "profiles.pin.pinned_rpc_prefix"),
                        language::text(cx, "profiles.pin.pinned_rpc_mid")
                    )
                };
                this.rpc_write(write, cx, move |this, _, _| this.say(message, Tone::Good));
            });
            return;
        }
        let Some(env) = self.env.clone() else {
            return;
        };
        self.save_then(cx, move |this, _, cx| {
            let shown = name.clone();
            this.run_io(
                cx,
                move || {
                    let Some(status) = read_pin_status(&env.cwd) else {
                        return (Err(None), None);
                    };
                    let pinned = status.local == PinRead::Valid(name.clone());
                    let result = if pinned {
                        clear_pin(&status.local_path)
                            .map_err(|e| Some(e.to_string()))
                            .map(|()| (true, status.local_path.clone()))
                    } else {
                        write_pin(&status.local_path, &name)
                            .map_err(Some)
                            .map(|()| (false, status.local_path.clone()))
                    };
                    (result, read_pin_status(&env.cwd))
                },
                move |this, (result, pin), cx| match result {
                    Ok((pinned, path)) => {
                        this.pin = pin;
                        let message = if pinned {
                            format!(
                                "{}{}{}",
                                language::text(cx, "profiles.pin.removed_local_prefix"),
                                path.display(),
                                language::text(cx, "profiles.pin.removed_local_suffix")
                            )
                        } else {
                            format!(
                                "{}{}{} {}{}",
                                language::text(cx, "profiles.pin.pinned_rpc_prefix"),
                                shown,
                                language::text(cx, "profiles.pin.pinned_local_mid"),
                                path.display(),
                                language::text(cx, "profiles.pin.pinned_local_suffix")
                            )
                        };
                        this.say(message, Tone::Good);
                        cx.emit(ProfilesEvent::Changed);
                    }
                    Err(None) => {
                        this.say(language::text(cx, "profiles.pin.not_a_worktree"), Tone::Bad)
                    }
                    Err(Some(error)) => this.say(error, Tone::Bad),
                },
            );
        });
    }

    pub(super) fn publish(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        if self.is_rpc() {
            self.save_then(cx, move |this, _, cx| {
                let (write, declared) = match repo_pin_write(this.pin.as_ref(), &name) {
                    Ok(write) => write,
                    Err(error) => return this.say(error, Tone::Bad),
                };
                this.rpc_write(write, cx, move |this, result, cx| {
                    let message = if !result.changed {
                        format!(
                            "{}{DECLARATION}{}",
                            language::text(cx, "profiles.publish.already_prefix"),
                            language::text(cx, "profiles.publish.already_suffix")
                        )
                    } else if declared {
                        format!(
                            "{}{DECLARATION}{}",
                            language::text(cx, "profiles.publish.removed_prefix"),
                            language::text(cx, "profiles.publish.removed_suffix")
                        )
                    } else {
                        format!(
                            "{}{name}{}{DECLARATION}{}",
                            language::text(cx, "profiles.publish.declared_prefix"),
                            language::text(cx, "profiles.publish.declared_mid"),
                            language::text(cx, "profiles.publish.declared_suffix")
                        )
                    };
                    this.say(message, Tone::Good);
                });
            });
            return;
        }
        self.save_then(cx, move |this, _, cx| {
            this.say(
                format!(
                    "{} {name}{}",
                    language::text(cx, "profiles.publish.sent_prefix"),
                    language::text(cx, "profiles.publish.sent_suffix")
                ),
                Tone::Info,
            );
            cx.emit(ProfilesEvent::RunCommand(format!(
                "{} {name}",
                language::text(cx, "profiles.publish.command_prefix")
            )));
        });
    }

    pub(super) fn clear_session(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.session.clone()
            && self.is_rpc()
            && session.read(cx).binding_clear_supported()
        {
            match session.update(cx, |session, cx| session.clear_profile_binding(cx)) {
                Ok(ticket) => {
                    self.clearing = Some(ticket);
                    self.say(language::text(cx, "profiles.session.clearing"), Tone::Info);
                }
                Err(failure) => self.say(failure.message(), Tone::Bad),
            }
            cx.notify();
            return;
        }
        if let Some(session) = self.session.clone() {
            session.update(cx, |session, cx| session.set_session_profile(None, cx));
        }
        self.say(
            language::text(cx, "profiles.session.clear_sent"),
            Tone::Info,
        );
        cx.emit(ProfilesEvent::RunCommand("/gentle:profiles clear".into()));
        cx.notify();
    }

    /// Gentle Shell answered `clear_profile_binding`. The session's binding
    /// itself follows from the tab ([`SessionView::session_profile`]).
    ///
    /// [`SessionView::session_profile`]: crate::features::session::SessionView::session_profile
    pub(super) fn binding_cleared(&mut self, outcome: ConfigOutcome, cx: &App) {
        let (message, tone) = match outcome {
            ConfigOutcome::Cleared(result) => match result.status {
                ClearBindingStatus::Cleared => (
                    match result.binding.profile {
                        Some(profile) => format!(
                            "{}{profile}{}",
                            language::text(cx, "profiles.session.cleared_prefix"),
                            language::text(cx, "profiles.say.named_suffix")
                        ),
                        None => language::text(cx, "profiles.session.cleared_none"),
                    },
                    Tone::Good,
                ),
                ClearBindingStatus::Unchanged => (
                    language::text(cx, "profiles.session.nothing_to_clear"),
                    Tone::Info,
                ),
                ClearBindingStatus::NotCleared => (
                    language::text(cx, "profiles.session.not_cleared"),
                    Tone::Bad,
                ),
            },
            ConfigOutcome::Failed(failure) => (
                format!(
                    "{} {}",
                    language::text(cx, "profiles.session.clear_failed_prefix"),
                    failure.message()
                ),
                Tone::Bad,
            ),
            _ => (
                language::text(cx, "profiles.session.clear_mismatch"),
                Tone::Bad,
            ),
        };
        self.say(message, tone);
    }

    /// Leaving the shown profile with unsaved edits asks first.
    pub(super) fn leave(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        if self.change_count() > 0 {
            self.confirm = Some(Confirm::Unsaved(leave));
        } else {
            self.proceed(leave, window, cx);
        }
        cx.notify();
    }

    pub(super) fn proceed(&mut self, leave: Leave, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm = None;
        match leave {
            Leave::Switch(name) => {
                self.library.editing = true;
                self.select(Some(name), false);
                // The last message was about the profile before.
                self.status = None;
                self.sign_in = false;
            }
            Leave::Close => cx.emit(ProfilesEvent::Close),
            Leave::New => self.open_name(NameMode::New, window, cx),
            Leave::Duplicate => self.open_name(NameMode::Duplicate, window, cx),
        }
        cx.notify();
    }

    pub(super) fn open_name(
        &mut self,
        mode: NameMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.name_mode = Some(mode);
        self.name_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn submit_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mode) = self.name_mode else { return };
        let answer = self.name_input.read(cx).value().trim().to_string();
        let current = self.selected.clone().unwrap_or_default();
        let result: Result<(ProfileEdit, ProfilesFile, String), String> = match mode {
            NameMode::New if answer.is_empty() => {
                Err(language::text(cx, "profiles.name.no_name_new"))
            }
            NameMode::New => {
                let edit = ProfileEdit::Create {
                    name: answer.clone(),
                    config: Routing::default(),
                };
                apply_profile_edit(&self.file, &edit).map(|f| (edit, f, answer.clone()))
            }
            NameMode::Duplicate => {
                let to = if answer.is_empty() {
                    format!("{current}-copy")
                } else {
                    answer.clone()
                };
                let edit = ProfileEdit::Duplicate {
                    from: current.clone(),
                    to: to.clone(),
                };
                apply_profile_edit(&self.file, &edit).map(|f| (edit, f, to))
            }
            NameMode::Rename if answer.is_empty() => Err(format!(
                "{}{current}{}",
                language::text(cx, "profiles.name.no_name_rename_prefix"),
                language::text(cx, "profiles.name.no_name_rename_suffix")
            )),
            NameMode::Rename => {
                let edit = ProfileEdit::Rename {
                    from: current.clone(),
                    to: answer.clone(),
                };
                apply_profile_edit(&self.file, &edit).map(|f| (edit, f, answer.clone()))
            }
        };
        self.name_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        match result {
            Err(error) => self.say(error, Tone::Bad),
            Ok((edit, next, name)) => {
                self.name_mode = None;
                let from = current.clone();
                self.write_store(edit, next, cx, move |this, cx| match mode {
                    NameMode::Rename => {
                        let keep = this.change_count() > 0;
                        this.select(Some(name.clone()), keep);
                        this.reveal_selected();
                        this.say(
                            format!(
                                "{}{from}{}{name}{}",
                                language::text(cx, "profiles.name.renamed_prefix"),
                                language::text(cx, "profiles.name.renamed_mid"),
                                language::text(cx, "profiles.say.named_suffix")
                            ),
                            Tone::Good,
                        );
                        if this.is_rpc() {
                            this.follow_rename_rpc(&from, &name, cx);
                        } else if let Some(env) = this.env.clone() {
                            let (old, new) = (from.clone(), name.clone());
                            this.run_io(
                                cx,
                                move || {
                                    follow_fallbacks(&env.config_home, &old, Some(&new));
                                    let follow = follow_renamed_pin(&env.cwd, &old, &new);
                                    (follow, read_pin_status(&env.cwd))
                                },
                                move |this, ((followed, declared), pin), cx| {
                                    this.pin = pin;
                                    let mut message = format!(
                                        "{}{from}{}{name}{}",
                                        language::text(cx, "profiles.name.renamed_prefix"),
                                        language::text(cx, "profiles.name.renamed_mid"),
                                        language::text(cx, "profiles.say.named_suffix")
                                    );
                                    for path in followed {
                                        message.push_str(&format!(
                                            "{}{}.",
                                            language::text(cx, "profiles.name.clone_pin_updated"),
                                            path.display()
                                        ));
                                    }
                                    for _ in declared {
                                        message.push_str(&format!(
                                            "{}{DECLARATION}{}{from}{}",
                                            language::text(
                                                cx,
                                                "profiles.name.declaration_still_names_prefix"
                                            ),
                                            language::text(
                                                cx,
                                                "profiles.name.declaration_still_names_mid"
                                            ),
                                            language::text(
                                                cx,
                                                "profiles.name.declaration_still_names_suffix"
                                            )
                                        ));
                                    }
                                    this.say(message, Tone::Good);
                                },
                            );
                        }
                    }
                    NameMode::New | NameMode::Duplicate => {
                        this.library.editing = true;
                        this.select(Some(name.clone()), false);
                        this.reveal_selected();
                        let message = if mode == NameMode::New {
                            format!(
                                "{}{name}{}",
                                language::text(cx, "profiles.name.renamed_prefix"),
                                language::text(cx, "profiles.name.created_mid")
                            )
                        } else {
                            format!(
                                "{}{name}{}{from}{}",
                                language::text(cx, "profiles.name.renamed_prefix"),
                                language::text(cx, "profiles.name.duplicated_mid"),
                                language::text(cx, "profiles.say.named_suffix")
                            )
                        };
                        this.say(message, Tone::Good);
                    }
                });
            }
        }
        cx.notify();
    }

    pub(super) fn request_delete(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        if self.file.active.as_deref() == Some(name.as_str()) {
            self.say(
                format!(
                    "{} {name}{}",
                    language::text(cx, "profiles.delete.active_prefix"),
                    language::text(cx, "profiles.delete.active_suffix")
                ),
                Tone::Bad,
            );
        } else if let Some(status) = &self.pin
            && let layers = [
                (
                    "profiles.delete.layer_local_prefix",
                    &status.local,
                    &status.local_path,
                ),
                (
                    "profiles.delete.layer_repo_prefix",
                    &status.repo,
                    &status.repo_path,
                ),
            ]
            .into_iter()
            .filter(|(_, read, _)| **read == PinRead::Valid(name.clone()))
            .map(|(key, _, path)| format!("{}{}", language::text(cx, key), path.display()))
            .collect::<Vec<_>>()
            && !layers.is_empty()
        {
            self.say(
                format!(
                    "{}{name}{}{}{}",
                    language::text(cx, "profiles.delete.pinned_prefix"),
                    language::text(cx, "profiles.delete.pinned_mid"),
                    layers.join(&language::text(cx, "profiles.delete.layers_join")),
                    language::text(cx, "profiles.delete.pinned_suffix")
                ),
                Tone::Bad,
            );
        } else {
            self.confirm = Some(Confirm::Delete(name));
        }
        cx.notify();
    }

    pub(super) fn delete(&mut self, name: String, cx: &mut Context<Self>) {
        self.confirm = None;
        let edit = ProfileEdit::Delete { name: name.clone() };
        match apply_profile_edit(&self.file, &edit) {
            Err(error) => self.say(
                format!(
                    "{} {error}",
                    language::text(cx, "profiles.delete.not_deleted_prefix")
                ),
                Tone::Bad,
            ),
            Ok(next) => self.write_store(edit, next, cx, move |this, cx| {
                let first = this.file.names().next().map(str::to_string);
                this.select(first, false);
                this.say(
                    format!(
                        "{}{name}{}",
                        language::text(cx, "profiles.delete.deleted_prefix"),
                        language::text(cx, "profiles.say.named_suffix")
                    ),
                    Tone::Good,
                );
                if this.is_rpc() {
                    this.follow_fallbacks_rpc(&name, None, cx);
                } else if let Some(env) = this.env.clone() {
                    this.run_io(
                        cx,
                        move || follow_fallbacks(&env.config_home, &name, None),
                        |_, _, _| {},
                    );
                }
            }),
        }
        cx.notify();
    }

    /// Save pending edits, then write the selected profile as an export
    /// (Gentle Shell's `profiles.export.json` format) where the user picks.
    pub(super) fn export_profile(&mut self, cx: &mut Context<Self>) {
        self.save_then(cx, |this, _, cx| this.export_saved(cx));
    }

    fn export_saved(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else {
            return;
        };
        let Some(folder) = self.export_location() else {
            return;
        };
        let Some(config) = self.file.get(&name) else {
            return;
        };
        let text = match serialize_profile_export(&name, config) {
            Ok(text) => text,
            Err(error) => {
                self.say(
                    format!(
                        "{} {error}",
                        language::text(cx, "profiles.export.not_exported_prefix")
                    ),
                    Tone::Bad,
                );
                cx.notify();
                return;
            }
        };
        // Gentle Shell's own export path by default, so `/gentle:profiles
        // import` in a terminal finds it.
        let picked = cx.prompt_for_new_path(&folder, Some(PROFILE_EXPORT_FILE));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.run_io(
                    cx,
                    move || {
                        write_atomic(&path, &text)
                            .map(|()| path)
                            .map_err(|e| e.to_string())
                    },
                    move |this, result, cx| match result {
                        Ok(path) => this.say(
                            format!(
                                "{}{name}{}{}.",
                                language::text(cx, "profiles.export.exported_prefix"),
                                language::text(cx, "profiles.export.exported_mid"),
                                path.display()
                            ),
                            Tone::Good,
                        ),
                        Err(error) => this.say(
                            format!(
                                "{} {error}",
                                language::text(cx, "profiles.export.not_exported_prefix")
                            ),
                            Tone::Bad,
                        ),
                    },
                );
            });
        })
        .detach();
    }

    /// Where Export opens: see [`export_folder`].
    pub(super) fn export_location(&self) -> Option<PathBuf> {
        export_folder(
            self.env.as_ref().map(|env| env.config_home.as_path()),
            self.machine.is_some(),
            dirs::home_dir(),
        )
    }

    /// Save pending edits, then read a profile export the user picks and
    /// add it (or, after asking, replace the profile of the same name).
    pub(super) fn import_profile(&mut self, cx: &mut Context<Self>) {
        self.save_then(cx, |_, _, cx| {
            let picked = cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(language::text(cx, "profiles.import.prompt").into()),
            });
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(paths))) = picked.await else {
                    return;
                };
                let Some(path) = paths.into_iter().next() else {
                    return;
                };
                let _ = this.update(cx, |this, cx| {
                    this.run_io(
                        cx,
                        move || {
                            let text = std::fs::read_to_string(&path);
                            (path, text.map_err(|e| e.to_string()))
                        },
                        |this, (path, text), cx| match text.map(|t| parse_profile_export(&t)) {
                            Err(error) => this.say(
                                format!(
                                    "{} {}: {error}",
                                    language::text(cx, "profiles.import.could_not_read_prefix"),
                                    path.display()
                                ),
                                Tone::Bad,
                            ),
                            Ok(None) => this.say(
                                format!(
                                    "{} {}",
                                    path.display(),
                                    language::text(cx, "profiles.import.not_an_export_suffix")
                                ),
                                Tone::Bad,
                            ),
                            Ok(Some(export)) if this.file.has(&export.name) => {
                                this.confirm = Some(Confirm::ReplaceImport(export));
                            }
                            Ok(Some(export)) => this.add_import(export, cx),
                        },
                    );
                });
            })
            .detach();
        });
    }

    /// Write an imported profile into the store and show it.
    pub(super) fn add_import(&mut self, export: ProfileExport, cx: &mut Context<Self>) {
        self.confirm = None;
        let ProfileExport {
            name,
            config,
            dropped,
        } = export;
        let routes = config.iter().count();
        let edit = ProfileEdit::Import {
            name: name.clone(),
            config,
        };
        match apply_profile_edit(&self.file, &edit) {
            Err(error) => self.say(
                format!(
                    "{} {error}",
                    language::text(cx, "profiles.import.not_imported_prefix")
                ),
                Tone::Bad,
            ),
            Ok(next) => self.write_store(edit, next, cx, move |this, cx| {
                this.library.editing = true;
                this.select(Some(name.clone()), false);
                this.reveal_selected();
                let mut message = format!(
                    "{}{name}{}{routes} {}).",
                    language::text(cx, "profiles.import.imported_prefix"),
                    language::text(cx, "profiles.import.imported_mid"),
                    if routes == 1 {
                        language::text(cx, "profiles.say.route")
                    } else {
                        language::text(cx, "profiles.say.routes")
                    }
                );
                if !dropped.is_empty() {
                    message.push_str(&format!(
                        "{}{}.",
                        language::text(cx, "profiles.import.dropped_prefix"),
                        dropped.join(", ")
                    ));
                }
                this.say(message, Tone::Good);
            }),
        }
        cx.notify();
    }

    /// A rename over RPC: the fallbacks and the clone pin follow it; the
    /// committed declaration is only reported, like the direct-file path.
    fn follow_rename_rpc(&mut self, from: &str, to: &str, cx: &mut Context<Self>) {
        self.follow_fallbacks_rpc(from, Some(to), cx);
        let mut message = format!(
            "{}{from}{}{to}{}",
            language::text(cx, "profiles.name.renamed_prefix"),
            language::text(cx, "profiles.name.renamed_mid"),
            language::text(cx, "profiles.say.named_suffix")
        );
        if self.pin.as_ref().map(|pin| &pin.repo) == Some(&PinRead::Valid(from.to_string())) {
            message.push_str(&format!(
                "{}{DECLARATION}{}{from}{}",
                language::text(cx, "profiles.name.declaration_still_names_prefix"),
                language::text(cx, "profiles.name.declaration_still_names_mid"),
                language::text(cx, "profiles.name.declaration_still_names_suffix")
            ));
        }
        self.say(message.clone(), Tone::Good);
        if let Some(write) = renamed_pin_write(self.pin.as_ref(), from, to) {
            let note = language::text(cx, "profiles.name.clone_pin_followed");
            self.rpc_write(write, cx, move |this, _, _| {
                this.say(format!("{message}{note}"), Tone::Good);
            });
        }
    }

    /// `profile_fallbacks` follows a rename or delete over RPC, from the
    /// store as last read; a missing or invalid store is left alone.
    fn follow_fallbacks_rpc(&mut self, from: &str, to: Option<&str>, cx: &mut Context<Self>) {
        let write = self
            .remote()
            .and_then(|remote| remote.state(ConfigStore::ProfileFallbacks))
            .and_then(|state| fallbacks_write(state, from, to));
        match write {
            None => {}
            Some(Err(error)) => self.say(
                format!(
                    "{} {error}",
                    language::text(cx, "profiles.import.fallbacks_failed_prefix")
                ),
                Tone::Bad,
            ),
            Some(Ok(write)) => {
                self.rpc_write(write, cx, |_, _, _| {});
            }
        }
    }

    /// `proceed` for paths that run after async I/O and have no window.
    pub(super) fn proceed_without_window(&mut self, leave: Leave, cx: &mut Context<Self>) {
        match leave {
            Leave::Switch(name) => {
                self.library.editing = true;
                self.select(Some(name.clone()), false);
                self.say(
                    format!(
                        "{}{name}{}",
                        language::text(cx, "profiles.say.saved_showing_prefix"),
                        language::text(cx, "profiles.say.named_suffix")
                    ),
                    Tone::Info,
                );
            }
            Leave::Close => cx.emit(ProfilesEvent::Close),
            Leave::New => self.name_mode = Some(NameMode::New),
            Leave::Duplicate => self.name_mode = Some(NameMode::Duplicate),
        }
        cx.notify();
    }
}
