//! Agent-model profiles: the pure half of the native `/gentle:profiles`
//! screen. Profiles are named routing snapshots in `profiles.json`; this
//! module normalizes, edits and serializes them, reads agent frontmatter and
//! repository pins, and words what the screen notes. Reading and writing the
//! files, discovering agents and applying a profile stay in the app.
//! Semantics follow gentle-pi `lib/agent-profiles.ts`,
//! `lib/model-routing-authority.ts` and `lib/agent-profile-pin.ts`.

use serde_json::{Map, Value};

mod accounts;
mod agents;
mod jobs;
mod library;
mod pins;
mod routing;
mod store;

pub use accounts::{
    AccountsProblem, CLAUDE_ACCOUNTS_FILE, ClaudeAccounts, DEFAULT_ACCOUNT, parse_claude_accounts,
};
pub use agents::{
    AgentEntry, AgentSource, CORE_AGENTS, assignment_names, assignment_names_of,
    entry_from_model_profile, model_profile_for, order_agent_names, parse_agent_name,
    read_frontmatter_routing, reported_assignment_names, unmatched_notes,
    update_frontmatter_routing, with_omitted_cleared,
};
pub use jobs::{
    Job, JobRoute, Shared, agent_jobs, changed_jobs, fast_state, job_route, offered_levels,
    set_fast, set_model, set_thinking, shared_model, shared_thinking, takes_effort,
};
pub use library::{
    GroupRow, LIBRARY_TWO_PANES, LibraryRow, ProfileGroup, group_profiles, in_use,
    library_list_width, library_rows, maker_name, makers, switch_rows,
};
pub use pins::{
    PinEval, PinRead, PinStatus, evaluate_pin, inherited_profile, parse_pin, pin_notes,
    serialize_pin,
};
pub use routing::{
    ModelChoice, ORCHESTRATOR, RUN_AGENT_PROVIDERS, RouteEntry, Routing, THINKING_LEVELS,
    clamp_level, format_model_price, format_selection, group_by_provider, is_of_run_agent,
    is_review_role, is_thinking_level, normalize_entry, normalize_model_id, normalize_routing,
    normalized_json, parse_model_ref, sort_like_shell, thinking_levels,
};
pub use store::{
    Drops, OrchestratorMode, PROFILE_EXPORT_FILE, ProfileExport, ProfilesFile, bootstrap_profiles,
    create_profile, delete_profile, duplicate_profile, is_valid_profile_name, parse_profile_export,
    parse_profiles, rename_profile, serialize_profile_export, serialize_profiles, set_active,
    set_controlled_engineering, set_orchestrator_mode, update_profile,
};

pub fn pretty(value: &Value) -> String {
    let mut text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

/// Rebuild an object without `key`, keeping the order of the rest.
pub fn without_key(map: Map<String, Value>, key: &str) -> Map<String, Value> {
    map.into_iter().filter(|(k, _)| k != key).collect()
}

/// The indexes of the profiles where every word of `query` appears, ignoring
/// case, in the name or in one of the profile's models or efforts, in their
/// current order. An empty or blank query keeps every profile.
pub fn matching_profiles(profiles: &[(String, Routing)], query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    profiles
        .iter()
        .enumerate()
        .filter(|(_, (name, config))| {
            let mut fields = vec![name.to_lowercase()];
            for (_, entry) in config.iter() {
                fields.extend(entry.model.as_deref().map(str::to_lowercase));
                fields.extend(entry.thinking.clone());
            }
            words
                .iter()
                .all(|word| fields.iter().any(|field| field.contains(word)))
        })
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_names(names: &[&str]) -> Vec<(String, Routing)> {
        names
            .iter()
            .map(|name| ((*name).to_string(), Routing::default()))
            .collect()
    }

    #[test]
    fn matching_profiles_needs_every_word_in_the_name_a_model_or_an_effort() {
        let route = |model: &str, thinking: &str| RouteEntry {
            model: Some(model.into()),
            thinking: Some(thinking.into()),
            tier: Some("fast".into()),
        };
        let mut profiles = profile_names(&["claude-work", "astra", "empty"]);
        profiles[0].1 = Routing(vec![
            (ORCHESTRATOR.into(), route("bridge/claude-opus-5-6", "high")),
            ("explore".into(), route("zai/glm-5.3", "low")),
        ]);
        profiles[1].1 = Routing(vec![(
            ORCHESTRATOR.into(),
            route("openai/gpt-6.3-astra", "xhigh"),
        )]);
        assert_eq!(matching_profiles(&profiles, "glm"), vec![0]);
        assert_eq!(matching_profiles(&profiles, "GPT-6.3"), vec![1]);
        assert_eq!(matching_profiles(&profiles, "high"), vec![0, 1]);
        // Words match across fields and in any order; every one must.
        assert_eq!(matching_profiles(&profiles, "low  work OPUS"), vec![0]);
        assert!(matching_profiles(&profiles, "opus astra").is_empty());
        // Neither the tier nor an agent's name is searched.
        assert!(matching_profiles(&profiles, "fast").is_empty());
        assert!(matching_profiles(&profiles, "explore").is_empty());
    }

    #[test]
    fn matching_profiles_filters_by_name_case_insensitively() {
        let profiles = profile_names(&["Work", "openai", "Review", "DEEP-work"]);
        // An empty query keeps all, in the current order.
        assert_eq!(matching_profiles(&profiles, ""), vec![0, 1, 2, 3]);
        assert_eq!(matching_profiles(&profiles, "  "), vec![0, 1, 2, 3]);
        // Case-insensitive substring match, original order kept.
        assert_eq!(matching_profiles(&profiles, "WORK"), vec![0, 3]);
        assert_eq!(matching_profiles(&profiles, "e"), vec![1, 2, 3]);
        // No match is empty; clearing restores every profile.
        assert!(matching_profiles(&profiles, "missing").is_empty());
        assert_eq!(matching_profiles(&profiles, ""), vec![0, 1, 2, 3]);
    }
}
