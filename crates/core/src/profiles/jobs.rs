//! A profile edited by job: which agents do each job, the one value a job
//! (or every agent) shows, and setting a model, an effort or Fast on all of
//! them at once. The orchestrator is one of the agents here; a route it
//! leaves untouched has no effort of its own, since it follows the model.

use super::{ORCHESTRATOR, RouteEntry, Routing, THINKING_LEVELS, clamp_level, is_of_run_agent};

/// What a person picks models for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Orchestrator,
    Explore,
    Build,
    Verify,
    Review,
    Judges,
    /// Every other agent known here (a user's or a project's own).
    Other,
}

/// The value several routes show together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shared {
    /// They all have it (`None`: they all inherit).
    Same(Option<String>),
    Mixed,
}

/// What a job's row shows: the route most of its agents have, and how many
/// have another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobRoute {
    pub entry: RouteEntry,
    pub differ: usize,
}

/// The levels a model supports, `None` when it takes every level (or isn't
/// known).
pub type Levels<'a> = &'a dyn Fn(Option<&str>) -> Option<Vec<&'static str>>;

impl Job {
    pub const ALL: [Job; 7] = [
        Job::Orchestrator,
        Job::Explore,
        Job::Build,
        Job::Verify,
        Job::Review,
        Job::Judges,
        Job::Other,
    ];

    /// The agents Gentle Shell ships for each job, in the order they show.
    const AGENTS: [(Job, &'static [&'static str]); 6] = [
        (Job::Orchestrator, &[ORCHESTRATOR]),
        (Job::Explore, &["gentle-ai-explore"]),
        (Job::Build, &["gentle-ai-worker", "jd-fix-agent"]),
        (Job::Verify, &["gentle-ai-verify"]),
        (
            Job::Review,
            &[
                "review-risk",
                "review-reliability",
                "review-resilience",
                "review-readability",
                "review-refuter",
                "review-validator",
            ],
        ),
        (Job::Judges, &["jd-judge-a", "jd-judge-b"]),
    ];
}

/// Each job with the agents of `names` (the ones known here) that do it: the
/// orchestrator always, a job none of them does left out, and the agents in
/// no job last, as [`Job::Other`].
pub fn agent_jobs(names: &[String]) -> Vec<(Job, Vec<String>)> {
    let mut jobs: Vec<(Job, Vec<String>)> = Job::AGENTS
        .iter()
        .map(|(job, agents)| {
            let known = agents
                .iter()
                .filter(|agent| **agent == ORCHESTRATOR || names.iter().any(|name| name == *agent))
                .map(|agent| agent.to_string());
            (*job, known.collect())
        })
        .collect();
    let other = names
        .iter()
        .filter(|name| {
            !Job::AGENTS
                .iter()
                .any(|(_, agents)| agents.contains(&name.as_str()))
        })
        .cloned();
    jobs.push((Job::Other, other.collect()));
    jobs.retain(|(_, agents)| !agents.is_empty());
    jobs
}

fn entry(draft: &Routing, key: &str) -> RouteEntry {
    draft.get(key).cloned().unwrap_or_default()
}

/// Whether `key` can have an effort of its own: the orchestrator only with a
/// model of its own.
pub fn takes_effort(draft: &Routing, key: &str) -> bool {
    key != ORCHESTRATOR || entry(draft, key).model.is_some()
}

fn shared(values: impl IntoIterator<Item = Option<String>>) -> Shared {
    let mut values = values.into_iter();
    let first = values.next().flatten();
    if values.all(|value| value == first) {
        Shared::Same(first)
    } else {
        Shared::Mixed
    }
}

pub fn shared_model(draft: &Routing, keys: &[String]) -> Shared {
    shared(keys.iter().map(|key| entry(draft, key).model))
}

pub fn shared_thinking(draft: &Routing, keys: &[String]) -> Shared {
    shared(
        keys.iter()
            .filter(|key| takes_effort(draft, key))
            .map(|key| entry(draft, key).thinking),
    )
}

/// Two routes that run alike: same model, same effort, both Fast or neither
/// (no tier is the standard one).
fn alike(a: &RouteEntry, b: &RouteEntry) -> bool {
    let fast = |entry: &RouteEntry| entry.tier.as_deref() == Some("fast");
    a.model == b.model && a.thinking == b.thinking && fast(a) == fast(b)
}

/// What the row of a job done by `keys` shows. On a tie, the route of the
/// agent listed first.
pub fn job_route(draft: &Routing, keys: &[String]) -> JobRoute {
    let routes: Vec<RouteEntry> = keys.iter().map(|key| entry(draft, key)).collect();
    let mut shown = JobRoute::default();
    let mut most = 0;
    for route in &routes {
        let same = routes.iter().filter(|other| alike(route, other)).count();
        if same > most {
            most = same;
            shown = JobRoute {
                entry: route.clone(),
                differ: routes.len() - same,
            };
        }
    }
    shown
}

fn put(draft: &mut Routing, key: &str, entry: RouteEntry) {
    // A route with neither model nor effort is an explicit inherit, with no
    // tier left over.
    let entry = if entry.is_clear() {
        RouteEntry::default()
    } else {
        entry
    };
    draft.set(key, entry);
}

/// Set `model` (`None`: inherit) on every one of `keys`. Each keeps its
/// effort, or the nearest one the model supports; a route that changes model
/// loses its tier. The orchestrator with no model is left untouched: it has
/// no route.
pub fn set_model(draft: &mut Routing, keys: &[String], model: Option<&str>, levels: Levels) {
    let supported = levels(model);
    for key in keys {
        if key == ORCHESTRATOR && model.is_none() {
            draft.remove(key);
            continue;
        }
        let mut entry = entry(draft, key);
        if entry.model.as_deref() != model {
            entry.tier = None;
            if let (Some(level), Some(supported)) = (&entry.thinking, &supported) {
                entry.thinking = Some(clamp_level(level, supported));
            }
        }
        entry.model = model.map(str::to_string);
        put(draft, key, entry);
    }
}

/// Set the effort `level` (`None`: inherit) on every one of `keys`, each
/// keeping its model and taking the nearest level that model supports.
pub fn set_thinking(draft: &mut Routing, keys: &[String], level: Option<&str>, levels: Levels) {
    for key in keys {
        if !takes_effort(draft, key) {
            continue;
        }
        let mut entry = entry(draft, key);
        entry.thinking = level.map(|level| match levels(entry.model.as_deref()) {
            Some(supported) => clamp_level(level, &supported),
            None => level.to_string(),
        });
        put(draft, key, entry);
    }
}

/// The efforts to choose from for `keys`: the ones that all their models take.
/// A model with no efforts (it only takes `off`) limits nothing while another
/// has some. One of [`super::RUN_AGENT_PROVIDERS`] that isn't known has only
/// the effort chosen for it, or the one `stored` has with that model.
pub fn offered_levels(
    draft: &Routing,
    stored: &Routing,
    keys: &[String],
    levels: Levels,
) -> Vec<&'static str> {
    let has_none = |levels: &Option<Vec<&str>>| levels.as_deref() == Some(&["off"]);
    let mut taken: Vec<_> = keys
        .iter()
        .filter(|key| takes_effort(draft, key))
        .map(|key| (key, levels(entry(draft, key).model.as_deref())))
        .collect();
    if !taken.iter().all(|(_, levels)| has_none(levels)) {
        taken.retain(|(_, levels)| !has_none(levels));
    }
    let takes = |key: &str, level: &str| {
        let now = entry(draft, key);
        if !now.model.as_deref().is_some_and(is_of_run_agent) {
            return true;
        }
        let saved = entry(stored, key);
        now.thinking.as_deref() == Some(level)
            || saved.model == now.model && saved.thinking.as_deref() == Some(level)
    };
    THINKING_LEVELS
        .into_iter()
        .filter(|level| {
            !taken.is_empty()
                && taken.iter().all(|(key, levels)| match levels {
                    Some(levels) => levels.contains(level),
                    None => takes(key, level),
                })
        })
        .collect()
}

/// Turn Fast on or off on every one of `keys` whose model `offers` it, and
/// touch no other. Off is the tier `stored` has, unless that is Fast too.
pub fn set_fast(
    draft: &mut Routing,
    stored: &Routing,
    keys: &[String],
    on: bool,
    offers: &dyn Fn(&str) -> bool,
) {
    for key in keys {
        let mut entry = entry(draft, key);
        if !entry.model.as_deref().is_some_and(offers) {
            continue;
        }
        entry.tier = match stored.get(key).and_then(|entry| entry.tier.clone()) {
            _ if on => Some("fast".into()),
            Some(tier) if tier == "fast" => Some("standard".into()),
            tier => tier,
        };
        draft.set(key, entry);
    }
}

/// Whether every one of `keys` whose model `offers` Fast has it on; `None`
/// when none offers it.
pub fn fast_state(draft: &Routing, keys: &[String], offers: &dyn Fn(&str) -> bool) -> Option<bool> {
    let offering: Vec<RouteEntry> = keys
        .iter()
        .map(|key| entry(draft, key))
        .filter(|entry| entry.model.as_deref().is_some_and(offers))
        .collect();
    (!offering.is_empty()).then(|| {
        offering
            .iter()
            .all(|entry| entry.tier.as_deref() == Some("fast"))
    })
}

/// The jobs that would run differently with `next` in place of `now`.
pub fn changed_jobs(now: &Routing, next: &Routing, jobs: &[(Job, Vec<String>)]) -> Vec<Job> {
    jobs.iter()
        .filter(|(_, agents)| {
            agents
                .iter()
                .any(|agent| !alike(&entry(now, agent), &entry(next, agent)))
        })
        .map(|(job, _)| *job)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPUS: &str = "bridge/claude-opus-5-6";
    const ASTRA: &str = "openai/gpt-6.3-astra";
    const LOCAL: &str = "local/plain";

    fn route(model: &str, thinking: &str, tier: &str) -> RouteEntry {
        let field = |text: &str| (!text.is_empty()).then(|| text.to_string());
        RouteEntry {
            model: field(model),
            thinking: field(thinking),
            tier: field(tier),
        }
    }

    fn routing(entries: &[(&str, RouteEntry)]) -> Routing {
        Routing(
            entries
                .iter()
                .map(|(key, entry)| (key.to_string(), entry.clone()))
                .collect(),
        )
    }

    fn keys(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    /// `LOCAL` doesn't reason: it only takes `off`.
    fn levels(model: Option<&str>) -> Option<Vec<&'static str>> {
        (model == Some(LOCAL)).then(|| vec!["off"])
    }

    fn offers(model: &str) -> bool {
        model.starts_with("openai/")
    }

    #[test]
    fn agents_fall_into_their_jobs_and_the_rest_into_other() {
        let names = keys(&[
            "review-refuter",
            "review-validator",
            "jd-judge-a",
            "jd-judge-b",
            "jd-fix-agent",
            "gentle-ai-explore",
            "gentle-ai-verify",
            "gentle-ai-worker",
            "my-agent",
            "review-readability",
            "review-reliability",
            "review-resilience",
            "review-risk",
            "review-spelling",
        ]);
        assert_eq!(
            agent_jobs(&names),
            [
                (Job::Orchestrator, keys(&[ORCHESTRATOR])),
                (Job::Explore, keys(&["gentle-ai-explore"])),
                (Job::Build, keys(&["gentle-ai-worker", "jd-fix-agent"])),
                (Job::Verify, keys(&["gentle-ai-verify"])),
                (
                    Job::Review,
                    keys(&[
                        "review-risk",
                        "review-reliability",
                        "review-resilience",
                        "review-readability",
                        "review-refuter",
                        "review-validator",
                    ])
                ),
                (Job::Judges, keys(&["jd-judge-a", "jd-judge-b"])),
                (Job::Other, keys(&["my-agent", "review-spelling"])),
            ]
        );
    }

    #[test]
    fn a_job_with_no_agent_known_here_is_left_out() {
        let jobs: Vec<Job> = agent_jobs(&keys(&["gentle-ai-worker"]))
            .into_iter()
            .map(|(job, _)| job)
            .collect();
        assert_eq!(jobs, [Job::Orchestrator, Job::Build]);
    }

    #[test]
    fn all_agents_share_a_value_or_read_mixed() {
        let all = keys(&[ORCHESTRATOR, "a", "b"]);
        let mut draft = routing(&[
            (ORCHESTRATOR, route(OPUS, "high", "")),
            ("a", route(OPUS, "high", "")),
            ("b", route(OPUS, "low", "")),
        ]);
        assert_eq!(
            shared_model(&draft, &all),
            Shared::Same(Some(OPUS.to_string()))
        );
        assert_eq!(shared_thinking(&draft, &all), Shared::Mixed);
        // The orchestrator counts, and so does an agent with no route.
        draft.set(ORCHESTRATOR, route(ASTRA, "high", ""));
        assert_eq!(shared_model(&draft, &all), Shared::Mixed);
        assert_eq!(shared_model(&draft, &keys(&["a", "gone"])), Shared::Mixed);
        assert_eq!(shared_model(&Routing::default(), &all), Shared::Same(None));
        // An orchestrator left untouched follows its model's effort.
        let untouched = routing(&[("a", route("", "high", "")), ("b", route("", "high", ""))]);
        assert_eq!(
            shared_thinking(&untouched, &all),
            Shared::Same(Some("high".into()))
        );
    }

    #[test]
    fn a_job_shows_what_most_agents_have_and_how_many_differ() {
        let agents = keys(&["a", "b", "c"]);
        let same = routing(&[
            ("a", route(OPUS, "high", "")),
            ("b", route(OPUS, "high", "standard")),
            ("c", route(OPUS, "high", "")),
        ]);
        // No tier and the standard one are the same speed.
        assert_eq!(
            job_route(&same, &agents),
            JobRoute {
                entry: route(OPUS, "high", ""),
                differ: 0
            }
        );
        let one_off = routing(&[
            ("a", route(ASTRA, "high", "")),
            ("b", route(OPUS, "high", "")),
            ("c", route(OPUS, "high", "")),
        ]);
        assert_eq!(
            job_route(&one_off, &agents),
            JobRoute {
                entry: route(OPUS, "high", ""),
                differ: 1
            }
        );
        // On a tie the first agent's shows; effort and Fast count too.
        let tie = routing(&[
            ("a", route(ASTRA, "high", "fast")),
            ("b", route(ASTRA, "high", "")),
            ("c", route(ASTRA, "low", "fast")),
        ]);
        assert_eq!(
            job_route(&tie, &agents),
            JobRoute {
                entry: route(ASTRA, "high", "fast"),
                differ: 2
            }
        );
    }

    #[test]
    fn a_model_for_all_keeps_the_efforts_it_supports_and_clears_fast() {
        let all = keys(&[ORCHESTRATOR, "a", "b", "new"]);
        let mut draft = routing(&[
            (ORCHESTRATOR, route(ASTRA, "high", "fast")),
            ("a", route(OPUS, "low", "")),
            ("b", route("", "", "")),
            ("not-here", route(ASTRA, "low", "fast")),
        ]);
        set_model(&mut draft, &all, Some(OPUS), &levels);
        assert_eq!(
            draft,
            routing(&[
                (ORCHESTRATOR, route(OPUS, "high", "")),
                ("a", route(OPUS, "low", "")),
                ("b", route(OPUS, "", "")),
                ("not-here", route(ASTRA, "low", "fast")),
                ("new", route(OPUS, "", "")),
            ])
        );
        // An effort it doesn't support becomes the nearest it does.
        set_model(&mut draft, &all, Some(LOCAL), &levels);
        assert_eq!(draft.get(ORCHESTRATOR), Some(&route(LOCAL, "off", "")));
        assert_eq!(draft.get("b"), Some(&route(LOCAL, "", "")));
        // Picking the model a route already has keeps its Fast.
        let mut fast = routing(&[("a", route(ASTRA, "high", "fast"))]);
        set_model(&mut fast, &keys(&["a"]), Some(ASTRA), &levels);
        assert_eq!(fast.get("a"), Some(&route(ASTRA, "high", "fast")));
    }

    #[test]
    fn inheriting_for_all_leaves_the_orchestrator_untouched() {
        let mut draft = routing(&[
            (ORCHESTRATOR, route(OPUS, "high", "")),
            ("a", route(ASTRA, "high", "fast")),
            ("b", route(ASTRA, "", "fast")),
        ]);
        set_model(&mut draft, &keys(&[ORCHESTRATOR, "a", "b"]), None, &levels);
        assert_eq!(
            draft,
            routing(&[("a", route("", "high", "")), ("b", route("", "", ""))])
        );
    }

    #[test]
    fn an_effort_for_all_keeps_each_model() {
        let all = keys(&[ORCHESTRATOR, "a", "b"]);
        let mut draft = routing(&[
            (ORCHESTRATOR, route(ASTRA, "low", "fast")),
            ("a", route(LOCAL, "", "")),
        ]);
        set_thinking(&mut draft, &all, Some("max"), &levels);
        assert_eq!(
            draft,
            routing(&[
                (ORCHESTRATOR, route(ASTRA, "max", "fast")),
                ("a", route(LOCAL, "off", "")),
                ("b", route("", "max", "")),
            ])
        );
        // An orchestrator with no model of its own has no effort to set.
        let mut untouched = Routing::default();
        set_thinking(&mut untouched, &keys(&[ORCHESTRATOR]), Some("low"), &levels);
        assert_eq!(untouched, Routing::default());
        // Inheriting it again.
        set_thinking(&mut draft, &all, None, &levels);
        assert_eq!(draft.get("a"), Some(&route(LOCAL, "", "")));
        assert_eq!(draft.get("b"), Some(&RouteEntry::default()));
    }

    #[test]
    fn fast_for_all_sets_only_the_routes_that_offer_it() {
        let all = keys(&[ORCHESTRATOR, "a", "b"]);
        let stored = routing(&[
            (ORCHESTRATOR, route(ASTRA, "high", "")),
            ("a", route(OPUS, "high", "")),
            ("b", route(ASTRA, "low", "fast")),
        ]);
        let mut draft = stored.clone();
        assert_eq!(fast_state(&draft, &all, &offers), Some(false));
        set_fast(&mut draft, &stored, &all, true, &offers);
        assert_eq!(fast_state(&draft, &all, &offers), Some(true));
        assert_eq!(draft.get("a"), stored.get("a"));
        assert_eq!(draft.get(ORCHESTRATOR), Some(&route(ASTRA, "high", "fast")));
        // Off again: back to how it was saved, else the standard tier.
        set_fast(&mut draft, &stored, &all, false, &offers);
        assert_eq!(draft.get(ORCHESTRATOR), stored.get(ORCHESTRATOR));
        assert_eq!(draft.get("b"), Some(&route(ASTRA, "low", "standard")));
        // No route offers it: there is no switch.
        assert_eq!(fast_state(&draft, &keys(&["a", "gone"]), &offers), None);
    }

    #[test]
    fn a_profile_says_which_jobs_it_would_change() {
        let jobs = agent_jobs(&keys(&["gentle-ai-worker", "jd-fix-agent", "mine"]));
        let now = routing(&[
            (ORCHESTRATOR, route(OPUS, "high", "")),
            ("gentle-ai-worker", route(OPUS, "high", "")),
        ]);
        let next = routing(&[
            (ORCHESTRATOR, route(OPUS, "high", "standard")),
            ("gentle-ai-worker", route(OPUS, "high", "")),
            ("jd-fix-agent", route(OPUS, "", "")),
            ("mine", route("", "", "")),
        ]);
        assert_eq!(changed_jobs(&now, &next, &jobs), [Job::Build]);
        assert!(changed_jobs(&now, &now, &jobs).is_empty());
    }

    const SONNET: &str = "claude-code/claude-sonnet-5-5";
    const GEMINI: &str = "antigravity/gemini-4-carbon";
    /// Models of theirs that no list here has.
    const NEW_CLAUDE: &str = "claude-code/claude-next";
    const NEW_GEMINI: &str = "antigravity/gemini-next";

    /// The efforts offered for `routes`, saved so, whose agents are `a`, `b`…
    fn offered(routes: &[RouteEntry]) -> Vec<&'static str> {
        let names = ["a", "b", "c"].into_iter().zip(routes.iter().cloned());
        let saved = routing(&names.collect::<Vec<_>>());
        let agents = keys(&["a", "b", "c"][..routes.len()]);
        offered_levels(&saved, &saved, &agents, &|model| match model? {
            SONNET => Some(vec!["low", "medium", "high", "max"]),
            GEMINI => Some(vec!["low", "medium", "high"]),
            ASTRA => Some(vec!["xhigh"]),
            LOCAL => Some(vec!["off"]),
            _ => None,
        })
    }

    #[test]
    fn several_agents_are_offered_only_the_efforts_all_their_models_take() {
        let on = |model| route(model, "", "");
        assert_eq!(offered(&[on(SONNET)]), ["low", "medium", "high", "max"]);
        assert_eq!(
            offered(&[on(SONNET), on(GEMINI)]),
            ["low", "medium", "high"]
        );
        assert!(offered(&[on(SONNET), on(ASTRA)]).is_empty());
        // One that takes any, or that inherits its model, limits nothing.
        assert_eq!(
            offered(&[on(GEMINI), on(OPUS), on("")]),
            ["low", "medium", "high"]
        );
        // Nor does one that has no efforts, unless none has.
        assert_eq!(offered(&[on(GEMINI), on(LOCAL)]), ["low", "medium", "high"]);
        assert_eq!(offered(&[on(LOCAL), on(LOCAL)]), ["off"]);
    }

    #[test]
    fn a_model_of_claude_or_antigravity_not_known_here_has_only_the_effort_saved() {
        for model in [NEW_CLAUDE, NEW_GEMINI] {
            assert!(offered(&[route(model, "", "")]).is_empty(), "{model}");
            assert_eq!(offered(&[route(model, "high", "")]), ["high"]);
            // Off is an effort here: whether it has others isn't known.
            let with_known = [route(model, "off", ""), route(SONNET, "", "")];
            assert!(offered(&with_known).is_empty(), "{model}");
        }
        // Any other keeps them all.
        assert_eq!(offered(&[route(OPUS, "high", "")]), THINKING_LEVELS);
        // Set to inherit and not saved yet, the one it had is there to go back
        // to; with another model it isn't its own.
        let agents = keys(&["a"]);
        let saved = routing(&[("a", route(NEW_CLAUDE, "high", ""))]);
        for (model, left) in [(NEW_CLAUDE, vec!["high"]), (NEW_GEMINI, vec![])] {
            let draft = routing(&[("a", route(model, "", ""))]);
            assert_eq!(offered_levels(&draft, &saved, &agents, &levels), left);
        }
    }
}
