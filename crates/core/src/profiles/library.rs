//! The profiles library's list: which profiles come first because they are
//! in use, the groups their names make, the makers they can be filtered by,
//! and the rows that leaves for a search. A group comes from the names alone
//! (a first word two or more share); no name is special.

use std::collections::HashMap;

use super::{Routing, matching_profiles};
use crate::provider_brand::{self, Brand};

/// A list this long gets groups; a shorter one stays plain.
const GROUPED_FROM: usize = 10;
/// A group with more profiles than this starts folded.
const OPEN_UP_TO: usize = 8;

/// Profiles whose names share their first word, or the ones left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileGroup {
    /// The shared word, lowercase; `None` for the profiles that share none
    /// (or for the whole of a plain list).
    pub word: Option<String>,
    /// Indexes into the list, in its order.
    pub profiles: Vec<usize>,
    /// Whether it can fold: a plain list can't.
    pub folds: bool,
}

/// One line of the library's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryRow {
    /// The heading of the profiles in use.
    InUse,
    Group(GroupRow),
    /// `profiles[i]`.
    Profile(usize),
}

/// A group's heading: how many of its profiles follow, and whether they show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupRow {
    pub word: Option<String>,
    pub count: usize,
    pub open: bool,
    pub folds: bool,
}

/// The width (px at 100 %) from which the list and the editor fit side by
/// side: the list's narrowest, 240, and the editor's, 560.
pub const LIBRARY_TWO_PANES: f32 = 800.;

impl ProfileGroup {
    /// Whether it shows folded until the person opens it.
    pub fn starts_folded(&self) -> bool {
        self.folds && self.profiles.len() > OPEN_UP_TO
    }
}

/// A name's first word, up to `-`, `_`, `.`, `/` or a space, lowercase.
fn first_word(name: &str) -> String {
    name.split(['-', '_', '.', '/', ' '])
        .next()
        .unwrap_or(name)
        .to_lowercase()
}

/// The groups `names` make, each where its word first appears, and the
/// names that share none last. A list of fewer than ten, or one where no
/// two names share a word, is a single plain group.
pub fn group_profiles<'a>(names: impl IntoIterator<Item = &'a str>) -> Vec<ProfileGroup> {
    let words: Vec<String> = names.into_iter().map(first_word).collect();
    let grouped = words.len() >= GROUPED_FROM;
    let mut groups: Vec<ProfileGroup> = Vec::new();
    let mut rest = Vec::new();
    for (ix, word) in words.iter().enumerate() {
        if !grouped || words.iter().filter(|other| *other == word).count() < 2 {
            rest.push(ix);
        } else if let Some(group) = groups
            .iter_mut()
            .find(|group| group.word.as_ref() == Some(word))
        {
            group.profiles.push(ix);
        } else {
            groups.push(ProfileGroup {
                word: Some(word.clone()),
                profiles: vec![ix],
                folds: true,
            });
        }
    }
    if !rest.is_empty() {
        groups.push(ProfileGroup {
            word: None,
            profiles: rest,
            folds: !groups.is_empty(),
        });
    }
    groups
}

/// The profiles in use, each once: this session's, the default, this
/// repository's. A name `profiles` doesn't have is left out.
pub fn in_use<'a>(
    profiles: &[(String, Routing)],
    session: Option<&'a str>,
    default: Option<&'a str>,
    repo: Option<&'a str>,
) -> Vec<&'a str> {
    let mut used = Vec::new();
    for name in [session, default, repo].into_iter().flatten() {
        if !used.contains(&name) && profiles.iter().any(|(profile, _)| profile == name) {
            used.push(name);
        }
    }
    used
}

/// Who makes the model a profile's orchestrator runs on, when it sets one
/// and its maker is known.
fn maker(config: &Routing) -> Option<Brand> {
    config
        .orchestrator()
        .and_then(|entry| entry.model.as_deref())
        .and_then(provider_brand::of)
}

/// A maker by the name its models go by.
pub fn maker_name(brand: Brand) -> &'static str {
    match brand {
        Brand::Anthropic => "Claude",
        Brand::OpenAi => "OpenAI",
        Brand::Gemini => "Gemini",
        Brand::Vertex => "Vertex AI",
        Brand::Bedrock => "Bedrock",
        Brand::Azure => "Azure",
        Brand::Nvidia => "NVIDIA",
        Brand::DeepSeek => "DeepSeek",
        Brand::Copilot => "Copilot",
        Brand::Xai => "Grok",
        Brand::Groq => "Groq",
        Brand::Cerebras => "Cerebras",
        Brand::OpenRouter => "OpenRouter",
        Brand::Vercel => "Vercel",
        Brand::Zai => "GLM",
        Brand::Mistral => "Mistral",
        Brand::MiniMax => "MiniMax",
        Brand::Kimi => "Kimi",
        Brand::HuggingFace => "Hugging Face",
        Brand::Fireworks => "Fireworks",
        Brand::Together => "Together",
        Brand::Baseten => "Baseten",
        Brand::OpenCode => "OpenCode",
        Brand::Meta => "Llama",
        Brand::Cloudflare => "Cloudflare",
        Brand::Qwen => "Qwen",
        Brand::Xiaomi => "MiMo",
        Brand::Ling => "Ling",
    }
}

/// The makers behind the profiles' orchestrators with how many profiles
/// each has, the most used first.
pub fn makers(profiles: &[(String, Routing)]) -> Vec<(Brand, usize)> {
    let mut counts: Vec<(Brand, usize)> = Vec::new();
    for brand in profiles.iter().filter_map(|(_, config)| maker(config)) {
        match counts.iter_mut().find(|(known, _)| *known == brand) {
            Some((_, count)) => *count += 1,
            None => counts.push((brand, 1)),
        }
    }
    // Stable: equal counts keep the list's order.
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    counts
}

/// The list as drawn. With no search and no maker chosen, the profiles
/// `in_use` first and the rest in their groups, folded as `folds` says (by
/// word; a group it doesn't name shows as it starts). While searching, every
/// match in its group, whatever is folded.
pub fn library_rows(
    profiles: &[(String, Routing)],
    query: &str,
    by: Option<Brand>,
    in_use: &[&str],
    folds: &HashMap<Option<String>, bool>,
) -> Vec<LibraryRow> {
    let searching = !query.trim().is_empty() || by.is_some();
    let mut rows = Vec::new();
    let mut shown = matching_profiles(profiles, query);
    if let Some(by) = by {
        shown.retain(|ix| maker(&profiles[*ix].1) == Some(by));
    }
    if !searching && !in_use.is_empty() {
        rows.push(LibraryRow::InUse);
        rows.extend(
            in_use
                .iter()
                .filter_map(|name| profiles.iter().position(|(profile, _)| profile == name))
                .map(LibraryRow::Profile),
        );
        shown.retain(|ix| !in_use.contains(&profiles[*ix].0.as_str()));
    }
    for group in group_profiles(profiles.iter().map(|(name, _)| name.as_str())) {
        let members: Vec<usize> = group
            .profiles
            .iter()
            .copied()
            .filter(|ix| shown.contains(ix))
            .collect();
        if members.is_empty() {
            continue;
        }
        let folded = folds
            .get(&group.word)
            .copied()
            .unwrap_or_else(|| group.starts_folded());
        let open = searching || !group.folds || !folded;
        rows.push(LibraryRow::Group(GroupRow {
            word: group.word,
            count: members.len(),
            open,
            folds: group.folds,
        }));
        if open {
            rows.extend(members.into_iter().map(LibraryRow::Profile));
        }
    }
    rows
}

/// The rows of the composer's quick switch: the list of [`library_rows`]
/// with every group open, as it has nothing to open one with.
pub fn switch_rows(
    profiles: &[(String, Routing)],
    query: &str,
    in_use: &[&str],
) -> Vec<LibraryRow> {
    let open = group_profiles(profiles.iter().map(|(name, _)| name.as_str()))
        .into_iter()
        .map(|group| (group.word, false))
        .collect();
    library_rows(profiles, query, None, in_use, &open)
}

/// The list's width beside the editor in a screen `width` wide (both px at
/// 100 %); `None` when they don't fit together and each takes the screen in
/// turn.
pub fn library_list_width(width: f32) -> Option<f32> {
    (width >= LIBRARY_TWO_PANES).then(|| (width * 0.27).clamp(240., 320.))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::{ORCHESTRATOR, RouteEntry};

    fn profile(name: &str, orchestrator: &str) -> (String, Routing) {
        let entry = RouteEntry {
            model: (!orchestrator.is_empty()).then(|| orchestrator.to_string()),
            ..RouteEntry::default()
        };
        (
            name.to_string(),
            Routing(vec![(ORCHESTRATOR.to_string(), entry)]),
        )
    }

    fn profiles(names: &[&str]) -> Vec<(String, Routing)> {
        names.iter().map(|name| profile(name, "")).collect()
    }

    /// The groups as (word, names).
    fn grouped(names: &[&str]) -> Vec<(Option<String>, Vec<String>)> {
        group_profiles(names.iter().copied())
            .into_iter()
            .map(|group| {
                let members = group.profiles.iter().map(|ix| names[*ix].to_string());
                (group.word.clone(), members.collect())
            })
            .collect()
    }

    /// The rows as text: `# word count` (`+` open, `-` folded, `=` can't
    /// fold) and profile names.
    fn rows(
        profiles: &[(String, Routing)],
        query: &str,
        maker: Option<Brand>,
        in_use: &[&str],
        folds: &HashMap<Option<String>, bool>,
    ) -> Vec<String> {
        library_rows(profiles, query, maker, in_use, folds)
            .into_iter()
            .map(|row| match row {
                LibraryRow::InUse => "# in use".to_string(),
                LibraryRow::Group(group) => format!(
                    "# {} {} {}",
                    group.word.as_deref().unwrap_or("others"),
                    group.count,
                    match group.open {
                        _ if !group.folds => "=",
                        true => "+",
                        false => "-",
                    }
                ),
                LibraryRow::Profile(ix) => profiles[ix].0.clone(),
            })
            .collect()
    }

    #[test]
    fn groups_share_a_first_word_ignoring_case_and_the_rest_go_last() {
        let names = [
            "solo",
            "Claude",
            "claude-opus",
            "open_ai",
            "team.a",
            "TEAM/b",
            "open source",
            "claude2",
            "x",
            "claude.fable",
        ];
        assert_eq!(
            grouped(&names),
            [
                (
                    Some("claude".into()),
                    vec!["Claude".into(), "claude-opus".into(), "claude.fable".into()]
                ),
                (
                    Some("open".into()),
                    vec!["open_ai".into(), "open source".into()]
                ),
                (Some("team".into()), vec!["team.a".into(), "TEAM/b".into()]),
                (None, vec!["solo".into(), "claude2".into(), "x".into()]),
            ]
        );
    }

    #[test]
    fn fewer_than_ten_profiles_are_one_plain_list_that_never_folds() {
        let nine: Vec<String> = (0..9).map(|i| format!("team-{i}")).collect();
        let names: Vec<&str> = nine.iter().map(String::as_str).collect();
        let groups = group_profiles(names.iter().copied());
        assert_eq!(groups.len(), 1);
        assert_eq!((groups[0].word.as_deref(), groups[0].folds), (None, false));
        assert!(!groups[0].starts_folded());

        // Ten that share no word are a plain list too.
        let ten: Vec<String> = (0..10).map(|i| format!("p{i}")).collect();
        let groups = group_profiles(ten.iter().map(String::as_str));
        assert_eq!((groups.len(), groups[0].folds), (1, false));
        assert!(!groups[0].starts_folded());
    }

    #[test]
    fn groups_of_more_than_eight_start_folded() {
        let names: Vec<String> = (0..8)
            .map(|i| format!("small-{i}"))
            .chain((0..9).map(|i| format!("big-{i}")))
            .chain((0..9).map(|i| format!("p{i}")))
            .collect();
        let groups = group_profiles(names.iter().map(String::as_str));
        let folded: Vec<_> = groups
            .iter()
            .map(|g| (g.word.as_deref(), g.starts_folded()))
            .collect();
        assert_eq!(
            folded,
            [(Some("small"), false), (Some("big"), true), (None, true)]
        );
    }

    #[test]
    fn in_use_is_session_default_repo_each_once() {
        let all = profiles(&["a", "b", "c"]);
        assert_eq!(
            in_use(&all, Some("c"), Some("a"), Some("b")),
            ["c", "a", "b"]
        );
        assert_eq!(in_use(&all, Some("a"), Some("a"), Some("a")), ["a"]);
        // A name that no longer exists isn't listed.
        assert_eq!(in_use(&all, Some("gone"), None, Some("b")), ["b"]);
        assert!(in_use(&all, None, None, None).is_empty());
    }

    #[test]
    fn the_library_lists_in_use_first_and_not_again_in_the_groups() {
        let names = [
            "claude", "claude-a", "claude-b", "bench-1", "bench-2", "bench-3", "bench-4",
            "bench-5", "bench-6", "bench-7", "bench-8", "bench-9", "solo",
        ];
        let all = profiles(&names);
        let used = ["claude-a", "bench-1"];
        let mut folds = HashMap::new();
        assert_eq!(
            rows(&all, "", None, &used, &folds),
            [
                "# in use",
                "claude-a",
                "bench-1",
                "# claude 2 +",
                "claude",
                "claude-b",
                "# bench 8 -",
                "# others 1 +",
                "solo",
            ]
        );
        // What the person folds or opens wins over how a group starts.
        folds.insert(Some("claude".to_string()), true);
        folds.insert(None, true);
        assert_eq!(
            rows(&all, "", None, &used, &folds),
            [
                "# in use",
                "claude-a",
                "bench-1",
                "# claude 2 -",
                "# bench 8 -",
                "# others 1 -",
            ]
        );
        // Searching shows every match, in use or folded, and keeps the folds.
        assert_eq!(
            rows(&all, "1", None, &used, &folds),
            ["# bench 1 +", "bench-1"]
        );
        assert_eq!(
            rows(&all, "claude", None, &used, &folds),
            ["# claude 3 +", "claude", "claude-a", "claude-b"]
        );
        assert!(rows(&all, "missing", None, &used, &folds).is_empty());
        assert_eq!(folds.len(), 2);
    }

    #[test]
    fn the_quick_switch_lists_in_use_first_and_every_group_open() {
        let names: Vec<String> = (1..=9)
            .map(|n| format!("bench-{n}"))
            .chain(["claude".to_string(), "claude-a".to_string()])
            .collect();
        let all: Vec<_> = names.iter().map(|name| profile(name, "")).collect();
        let shown = |query: &str| -> Vec<String> {
            switch_rows(&all, query, &["claude-a", "bench-2"])
                .into_iter()
                .filter_map(|row| match row {
                    LibraryRow::Profile(ix) => Some(all[ix].0.clone()),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            shown(""),
            [
                "claude-a", "bench-2", "bench-1", "bench-3", "bench-4", "bench-5", "bench-6",
                "bench-7", "bench-8", "bench-9", "claude",
            ]
        );
        assert_eq!(shown("claude"), ["claude", "claude-a"]);
        assert!(shown("missing").is_empty());
    }

    #[test]
    fn a_short_list_whose_profiles_are_all_in_use_has_no_empty_group() {
        let all = profiles(&["a", "b"]);
        let folds = HashMap::new();
        assert_eq!(
            rows(&all, "", None, &["a", "b"], &folds),
            ["# in use", "a", "b"]
        );
        assert_eq!(
            rows(&all, "", None, &["a"], &folds),
            ["# in use", "a", "# others 1 =", "b"]
        );
        assert_eq!(
            rows(&all, "", None, &[], &folds),
            ["# others 2 =", "a", "b"]
        );
    }

    #[test]
    fn makers_count_the_orchestrators_and_filter_the_list() {
        let all = vec![
            profile("one", "claude-bridge/claude-opus-5-6"),
            profile("two", "openai/gpt-6.3-astra"),
            profile("three", "openrouter/anthropic/claude-fable-5-2"),
            profile("four", "zai/glm-5.3"),
            profile("none", ""),
            profile("custom", "local/my-model"),
            profile("five", "openai-codex/gpt-6.2-astra"),
            profile("six", "openai/gpt-6.2-sol"),
        ];
        assert_eq!(
            makers(&all),
            [(Brand::OpenAi, 3), (Brand::Anthropic, 2), (Brand::Zai, 1)]
        );
        let folds = HashMap::new();
        assert_eq!(
            rows(&all, "", Some(Brand::Anthropic), &["one"], &folds),
            ["# others 2 =", "one", "three"]
        );
        // With a search too, both have to match.
        assert_eq!(
            rows(&all, "fable", Some(Brand::Anthropic), &[], &folds),
            ["# others 1 =", "three"]
        );
        assert!(rows(&all, "fable", Some(Brand::OpenAi), &[], &folds).is_empty());
    }

    #[test]
    fn the_list_yields_to_the_editor_then_becomes_its_own_page() {
        assert_eq!(library_list_width(1240.), Some(320.));
        assert_eq!(library_list_width(1000.), Some(270.));
        assert_eq!(library_list_width(LIBRARY_TWO_PANES), Some(240.));
        assert_eq!(library_list_width(LIBRARY_TWO_PANES - 1.), None);
    }
}
