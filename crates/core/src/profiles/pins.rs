//! Repository pins (gentle-pi `lib/agent-profile-pin.ts`): the pin file
//! format, which layer wins and what the screen must say about the rest.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::pretty;
use super::store::{Drops, ProfilesFile, is_valid_profile_name};

const PIN_KIND: &str = "gentle-pi.agent_model_profile_pin";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PinRead {
    Missing,
    Invalid,
    Valid(String),
}

#[derive(Clone, Debug)]
pub struct PinStatus {
    pub local_path: PathBuf,
    pub repo_path: PathBuf,
    pub local: PinRead,
    pub repo: PinRead,
}

#[derive(Clone, Debug, Default)]
pub struct PinEval {
    /// (layer, profile, path)
    pub winner: Option<(&'static str, String, PathBuf)>,
    pub invalid: Vec<(&'static str, PathBuf)>,
    pub stale: Vec<(&'static str, String, PathBuf)>,
}

pub fn parse_pin(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("kind").and_then(Value::as_str) != Some(PIN_KIND)
        || value.get("version").and_then(Value::as_f64) != Some(1.0)
    {
        return None;
    }
    let profile = value.get("profile")?.as_str()?;
    is_valid_profile_name(profile).then(|| profile.to_string())
}

pub fn serialize_pin(profile: &str) -> String {
    pretty(&json!({ "kind": PIN_KIND, "version": 1, "profile": profile }))
}

/// `evaluateProfilePin`: local, then repo; the first legal name the store
/// defines wins; everything else is reported.
pub fn evaluate_pin(status: Option<&PinStatus>, file: &ProfilesFile) -> PinEval {
    let mut eval = PinEval::default();
    let Some(status) = status else { return eval };
    for (layer, path, read) in [
        ("local", &status.local_path, &status.local),
        ("repo", &status.repo_path, &status.repo),
    ] {
        match read {
            PinRead::Missing => {}
            PinRead::Invalid => eval.invalid.push((layer, path.clone())),
            PinRead::Valid(profile) => {
                if !file.has(profile) {
                    eval.stale.push((layer, profile.clone(), path.clone()));
                } else if eval.winner.is_none() {
                    eval.winner = Some((layer, profile.clone(), path.clone()));
                }
            }
        }
    }
    eval
}

/// The profile of a session that chose none itself, and the layer that says so
/// (`local`, `repo` or `global`): the pins, then the store's active one
/// (`resolveInheritedProfile`). Where Gentle Shell goes on to the next layer
/// when a file is damaged, this is an error that says which.
pub fn inherited_profile(
    pin: Option<&PinStatus>,
    file: &ProfilesFile,
    drops: &Drops,
) -> Result<Option<(&'static str, String)>, String> {
    let eval = evaluate_pin(pin, file);
    let winner = eval.winner.map(|(layer, profile, _)| (layer, profile));
    let decided = |layer: &str| winner.as_ref().is_some_and(|(won, _)| *won == layer);
    // Below the clone's pin nothing else is looked at.
    if let Some((_, path)) = eval.invalid.first().filter(|_| !decided("local")) {
        return Err(format!(
            "{} can't be read: it is damaged, or of a newer version",
            path.display()
        ));
    }
    let dropped = |name: &String| drops.profiles.contains(name);
    let mut stale = eval.stale.iter().filter(|_| !decided("local"));
    if let Some((_, name, path)) = stale.find(|(_, name, _)| dropped(name)) {
        return Err(format!(
            "{} names {name:?}, which can't be read",
            path.display()
        ));
    }
    if winner.is_some() {
        return Ok(winner);
    }
    if let Some(name) = &drops.active {
        return Err(format!("the active one is {name:?}, which isn't there"));
    }
    Ok(file.active.clone().map(|name| ("global", name)))
}

/// What the screen must not hide about the repository pins
/// (`routingScreenNotices`, `profilePinScopeNote`).
pub fn pin_notes(pin: Option<&PinStatus>, file: &ProfilesFile) -> Vec<String> {
    let eval = evaluate_pin(pin, file);
    let mut notes = Vec::new();
    for (layer, path) in &eval.invalid {
        notes.push(format!(
            "The {layer} pin file {} is not a valid pin and is ignored. Fix or remove it.",
            path.display()
        ));
    }
    for (layer, profile, path) in &eval.stale {
        notes.push(format!(
            "The {layer} pin names \"{profile}\", which no profile defines, so it is ignored ({}).",
            path.display()
        ));
    }
    if let Some((layer, profile, path)) = &eval.winner {
        notes.push(format!(
            "This repository pins \"{profile}\" ({layer} pin at {}), so its subagent launches resolve that profile instead of the global routing.",
            path.display()
        ));
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::parse_profiles;

    #[test]
    fn a_session_without_its_own_profile_takes_the_closest() {
        let store = |active: &str| {
            let text = json!({"kind": "gentle-pi.agent_model_profiles", "version": 1,
                "active": active, "profiles": {"mine": {}, "team": {}, "global": {}}});
            parse_profiles(&text.to_string()).unwrap()
        };
        let named = |name: &str| PinRead::Valid(name.into());
        let is = |local: PinRead, repo: PinRead, active: &str| {
            let (file, drops) = store(active);
            let (local_path, repo_path) = ("clone.json".into(), "repo.json".into());
            let status = PinStatus {
                local_path,
                repo_path,
                local,
                repo,
            };
            let found = inherited_profile(Some(&status), &file, &drops);
            found.map(|found| found.map(|(layer, name)| format!("{layer} {name}")))
        };
        let ok = |found: &str| Ok(Some(found.to_string()));
        use PinRead::{Invalid, Missing};
        assert_eq!(is(named("mine"), named("team"), "global"), ok("local mine"));
        assert_eq!(is(named("mine"), Invalid, "gone"), ok("local mine"));
        assert_eq!(is(Missing, named("team"), "gone"), ok("repo team"));
        assert_eq!(is(named("gone"), named("team"), "global"), ok("repo team"));
        assert_eq!(is(Missing, named("gone"), "global"), ok("global global"));
        let error = is(Invalid, named("team"), "global").unwrap_err();
        assert!(error.starts_with("clone.json can't be read"), "{error}");
        let error = is(named("gone"), Invalid, "global").unwrap_err();
        assert!(error.starts_with("repo.json can't be read"), "{error}");
        let error = is(Missing, Missing, "gone").unwrap_err();
        assert!(error.contains("\"gone\""), "{error}");
        // One that is there and can't be read isn't one that is missing.
        let (file, mut drops) = store("global");
        drops.profiles.push("broken".into());
        let mut status = PinStatus {
            local_path: "clone.json".into(),
            repo_path: "repo.json".into(),
            local: named("broken"),
            repo: named("team"),
        };
        let error = inherited_profile(Some(&status), &file, &drops).unwrap_err();
        assert!(error.contains("clone.json") && error.contains("\"broken\""));
        (status.local, status.repo) = (named("mine"), named("broken"));
        assert!(inherited_profile(Some(&status), &file, &drops).is_ok());
        let empty = inherited_profile(None, &ProfilesFile::default(), &Drops::default());
        assert_eq!(empty, Ok(None));
    }
}
