//! Reading the checks: readiness, the install plan, row tone and the
//! install log's tail. No GPUI here.

use std::collections::VecDeque;

use pi_rpc::remote::relay::Agent;

use crate::features::setup::{Check, CheckId, Fix, Need, Status};

/// Install output kept per run (the failure view shows the tail).
const LOG_KEEP: usize = 200;

pub(super) fn is_ok(check: &Check) -> bool {
    matches!(check.status, Status::Ok(_))
}

/// A Required check that holds up Continue. Signing in to a provider is
/// required to chat but can wait: Providers and the chat's own "Sign in"
/// take care of it later.
pub(super) fn blocks(check: &Check) -> bool {
    check.need == Need::Required && check.fix != Fix::SignIn
}

/// Every Required check that holds up Continue passes.
pub(super) fn required_ok(checks: &[Check]) -> bool {
    checks.iter().filter(|c| blocks(c)).all(is_ok)
}

/// Every check passes, the recommended ones included.
pub(super) fn all_set(checks: &[Check]) -> bool {
    checks.iter().all(is_ok)
}

/// gentle-shell can start: the launcher and what it runs on are in place
/// (setup and sign-in can still be pending; the launcher handles those).
pub(super) fn usable(checks: &[Check]) -> bool {
    checks
        .iter()
        .filter(|c| matches!(c.id, CheckId::Node | CheckId::Go | CheckId::GentleShell))
        .all(is_ok)
}

/// What "Install everything" runs, in screen order: every Required or
/// Recommended check an unattended install fixes that isn't done.
pub(super) fn install_plan(checks: &[Check]) -> VecDeque<CheckId> {
    checks
        .iter()
        .filter(|c| c.fix == Fix::Auto && !is_ok(c))
        .map(|c| c.id)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    Good,
    Warn,
    Bad,
}

/// Green when done; red for a missing requirement or a failure; amber for
/// anything outdated or missing that can wait.
pub(super) fn tone(check: &Check) -> Tone {
    match &check.status {
        Status::Ok(_) => Tone::Good,
        Status::Failed(_) => Tone::Bad,
        Status::Missing(_) if blocks(check) => Tone::Bad,
        Status::Missing(_) | Status::Outdated(_) => Tone::Warn,
    }
}

pub(super) fn status_text(status: &Status) -> &str {
    match status {
        Status::Ok(s) | Status::Missing(s) | Status::Outdated(s) | Status::Failed(s) => s,
    }
}

/// Append install output, one entry per non-empty line, keeping the tail.
pub(super) fn push_lines(log: &mut Vec<String>, chunk: &str) {
    log.extend(
        chunk
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .map(str::to_string),
    );
    if log.len() > LOG_KEEP {
        log.drain(..log.len() - LOG_KEEP);
    }
}

/// What "Copy log" puts on the clipboard: the kept output, one line each,
/// then the failure that ended it.
pub(super) fn log_text(log: &[String], failure: &str) -> String {
    let mut text =
        String::with_capacity(log.iter().map(|line| line.len() + 1).sum::<usize>() + failure.len());
    for line in log {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(failure);
    text
}

/// The provider check as Gentle Shell's own model registry answers it
/// (`get_auth_status` of the active agent tab), over what the files and
/// environment suggested: signed in when it has credentials for any
/// provider; otherwise missing, keeping the look's own fix when it already
/// said so and offering the Providers screen when it guessed otherwise. The
/// registry knows nothing of the subscriptions: they stay as they were, each
/// with the `name` of its id.
pub(super) fn with_registry(
    checks: &mut [Check],
    answer: &Result<String, String>,
    name: &dyn Fn(&str) -> String,
) {
    for check in checks.iter_mut().filter(|c| c.id == CheckId::Provider) {
        let names: Vec<_> = check.subscriptions.iter().map(|id| name(id)).collect();
        match answer {
            Ok(found) => {
                let mut all = vec![found.clone()];
                all.extend(names);
                check.status = Status::Ok(all.join(", "));
                check.fix = Fix::None;
            }
            Err(missing) => {
                if !names.is_empty() {
                    check.status = Status::Ok(names.join(", "));
                    check.fix = Fix::None;
                    continue;
                }
                if is_ok(check) {
                    check.fix = Fix::SignIn;
                }
                let missing = check.unchecked.as_ref().unwrap_or(missing);
                check.status = Status::Missing(missing.clone());
            }
        }
    }
}

/// The provider check with what is known of Antigravity's sign-in on this
/// computer, `name` giving the name of its id and `none` being what is said
/// when nobody is signed in to anything. Before [`with_registry`], which keeps
/// it.
pub(super) fn with_antigravity(
    checks: &mut [Check],
    signed_in: bool,
    name: &dyn Fn(&str) -> String,
    none: &str,
) {
    let id = Agent::Antigravity.provider();
    for check in checks.iter_mut().filter(|c| c.id == CheckId::Provider) {
        let unchecked = check.unchecked.take();
        if signed_in {
            if check.subscriptions.iter().any(|known| known == id) {
                continue;
            }
            check.subscriptions.push(id.into());
            check.status = Status::Ok(match &check.status {
                Status::Ok(found) => format!("{found}, {}", name(id)),
                _ => name(id),
            });
            check.fix = Fix::None;
        } else if unchecked.is_some() && !is_ok(check) {
            check.status = Status::Missing(none.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::{
        Agent, Check, CheckId, Fix, LOG_KEEP, Need, Status, Tone, all_set, install_plan,
        push_lines, required_ok, tone, usable, with_antigravity, with_registry,
    };

    /// The registry's answer replaces the files' guess for the provider
    /// check only.
    #[test]
    fn the_registry_decides_the_provider_check() {
        let look = || {
            vec![
                ok(CheckId::Node, Need::Required),
                check(
                    CheckId::Provider,
                    Need::Required,
                    Status::Missing("No provider signed in".into()),
                    Fix::Terminal("gentle-shell".into()),
                ),
            ]
        };
        let mut signed_in = look();
        with_registry(&mut signed_in, &Ok("Signed in: anthropic".into()), &name);
        assert_eq!(
            signed_in[1].status,
            Status::Ok("Signed in: anthropic".into())
        );
        assert_eq!(signed_in[1].fix, Fix::None);
        assert_eq!(signed_in[0].status, Status::Ok("1".into()));

        let mut none = look();
        with_registry(&mut none, &Err("No provider signed in".into()), &name);
        assert_eq!(
            none[1].fix,
            Fix::Terminal("gentle-shell".into()),
            "its own fix"
        );
        let mut stale = vec![ok(CheckId::Provider, Need::Required)];
        with_registry(&mut stale, &Err("No provider signed in".into()), &name);
        assert_eq!(
            (&stale[0].status, &stale[0].fix),
            (
                &Status::Missing("No provider signed in".into()),
                &Fix::SignIn
            )
        );
    }

    #[test]
    fn first_run_registry_cannot_rule_out_a_separate_subscription() {
        let mut provider = ok(CheckId::Provider, Need::Recommended);
        provider.subscriptions = vec![Agent::Claude.provider().into()];
        let checks = std::slice::from_mut(&mut provider);
        with_registry(checks, &Ok("Signed in: groq".into()), &name);
        assert_eq!(
            checks[0].status,
            Status::Ok("Signed in: groq, Anthropic · subscription".into())
        );
        with_registry(checks, &Err("No provider signed in".into()), &name);
        assert_eq!(
            checks[0].status,
            Status::Ok("Anthropic · subscription".into())
        );
        assert_eq!(checks[0].fix, Fix::None);
        assert!(required_ok(checks));
    }

    const NONE: &str = "No provider signed in";
    const CLAUDE: &str = "Anthropic · subscription";
    const GEMINI: &str = "Gemini · subscription";
    const UNCHECKED: &str = "installed, not checked";

    fn name(id: &str) -> String {
        let claude = id == Agent::Claude.provider();
        if claude { CLAUDE } else { GEMINI }.into()
    }

    /// The provider check of a computer with Antigravity's program, and with
    /// Claude signed in or not.
    fn with_agy(claude: bool) -> Vec<Check> {
        let (status, fix) = match claude {
            true => (Status::Ok(CLAUDE.into()), Fix::None),
            false => (Status::Missing(UNCHECKED.into()), Fix::SignIn),
        };
        let mut provider = check(CheckId::Provider, Need::Required, status, fix);
        provider.subscriptions = claude
            .then(|| Agent::Claude.provider().into())
            .into_iter()
            .collect();
        provider.unchecked = Some(UNCHECKED.into());
        vec![provider]
    }

    /// S1: Antigravity signed in passes the check, alone or beside Claude, and
    /// what the registry answers undoes neither.
    #[test]
    fn antigravity_signed_in_is_a_provider() {
        let both = format!("{CLAUDE}, {GEMINI}");
        for (claude, says) in [(false, GEMINI), (true, &*both)] {
            let mut checks = with_agy(claude);
            // As often as the tab says it.
            for _ in 0..2 {
                with_antigravity(&mut checks, true, &name, NONE);
                assert_eq!(checks[0].status, Status::Ok(says.into()));
                assert_eq!(checks[0].fix, Fix::None);
            }
            with_registry(&mut checks, &Err(NONE.into()), &name);
            assert_eq!(checks[0].status, Status::Ok(says.into()));
            assert_eq!(checks[0].fix, Fix::None);
            with_registry(&mut checks, &Ok("Signed in: groq".into()), &name);
            let all = format!("Signed in: groq, {says}");
            assert_eq!(checks[0].status, Status::Ok(all));
        }
    }

    /// S1: what the files found signed in is still named beside it.
    #[test]
    fn antigravity_joins_what_the_files_found() {
        let mut checks = with_agy(false);
        checks[0].status = Status::Ok("Signed in: groq".into());
        checks[0].fix = Fix::None;
        for _ in 0..2 {
            with_antigravity(&mut checks, true, &name, NONE);
            let all = format!("Signed in: groq, {GEMINI}");
            assert_eq!(checks[0].status, Status::Ok(all));
        }
    }

    /// S1: until its sign-in is known, nobody says that there is none.
    #[test]
    fn the_registry_does_not_answer_for_antigravity() {
        let mut checks = with_agy(false);
        with_registry(&mut checks, &Err(NONE.into()), &name);
        assert_eq!(checks[0].status, Status::Missing(UNCHECKED.into()));
        assert_eq!(checks[0].fix, Fix::SignIn);
        with_antigravity(&mut checks, false, &name, NONE);
        assert_eq!(checks[0].status, Status::Missing(NONE.into()));
        assert_eq!(checks[0].fix, Fix::SignIn);
        with_registry(&mut checks, &Err(NONE.into()), &name);
        assert_eq!(checks[0].status, Status::Missing(NONE.into()));
        // Signed out of it, another sign-in stays.
        let mut checks = with_agy(true);
        with_antigravity(&mut checks, false, &name, NONE);
        assert_eq!(checks[0].status, Status::Ok(CLAUDE.into()));
    }

    fn check(id: CheckId, need: Need, status: Status, fix: Fix) -> Check {
        Check {
            id,
            title: "t",
            summary: "s",
            need,
            status,
            fix,
            subscriptions: Vec::new(),
            unchecked: None,
        }
    }

    fn ok(id: CheckId, need: Need) -> Check {
        check(id, need, Status::Ok("1".into()), Fix::None)
    }

    #[test]
    fn plan_runs_needed_unattended_fixes_in_order() {
        let checks = vec![
            ok(CheckId::Node, Need::Required),
            check(
                CheckId::GentleShell,
                Need::Required,
                Status::Missing("not found".into()),
                Fix::Auto,
            ),
            check(
                CheckId::Setup,
                Need::Required,
                Status::Failed("exit 1".into()),
                Fix::Auto,
            ),
            check(
                CheckId::Provider,
                Need::Required,
                Status::Missing("none".into()),
                Fix::SignIn,
            ),
            check(
                CheckId::Git,
                Need::Recommended,
                Status::Missing("none".into()),
                Fix::Terminal("sudo apt install git".into()),
            ),
            check(
                CheckId::Engram,
                Need::Recommended,
                Status::Missing("none".into()),
                Fix::Auto,
            ),
        ];
        assert_eq!(
            install_plan(&checks),
            VecDeque::from([CheckId::GentleShell, CheckId::Setup, CheckId::Engram])
        );
    }

    #[test]
    fn readiness_ignores_extras() {
        let mut checks = vec![
            ok(CheckId::Node, Need::Required),
            ok(CheckId::GentleShell, Need::Required),
        ];
        assert!(required_ok(&checks));
        assert!(all_set(&checks));
        assert!(usable(&checks));
        checks.push(check(
            CheckId::Git,
            Need::Recommended,
            Status::Outdated("2.0".into()),
            Fix::None,
        ));
        assert!(required_ok(&checks));
        assert!(!all_set(&checks));
        checks.push(check(
            CheckId::Provider,
            Need::Required,
            Status::Missing("none".into()),
            Fix::SignIn,
        ));
        // Signing in can wait: Continue doesn't, and gentle-shell can start.
        assert!(required_ok(&checks));
        assert!(usable(&checks));
        // Engram installs with everything else, but a missing one doesn't
        // hold up Continue.
        let mut no_engram = checks.clone();
        no_engram.push(check(
            CheckId::Engram,
            Need::Recommended,
            Status::Missing("none".into()),
            Fix::Auto,
        ));
        assert!(required_ok(&no_engram));
        checks.push(check(
            CheckId::GentleShell,
            Need::Required,
            Status::Missing("none".into()),
            Fix::Auto,
        ));
        assert!(!required_ok(&checks));
    }

    #[test]
    fn tones_follow_need_and_status() {
        let missing = |need| check(CheckId::Git, need, Status::Missing("x".into()), Fix::None);
        assert_eq!(tone(&missing(Need::Required)), Tone::Bad);
        // Signing in is required to chat but can wait.
        assert_eq!(
            tone(&check(
                CheckId::Provider,
                Need::Required,
                Status::Missing("x".into()),
                Fix::SignIn
            )),
            Tone::Warn
        );
        assert_eq!(tone(&missing(Need::Recommended)), Tone::Warn);
        assert_eq!(
            tone(&check(
                CheckId::Node,
                Need::Required,
                Status::Outdated("v20".into()),
                Fix::Auto
            )),
            Tone::Warn
        );
        assert_eq!(
            tone(&check(
                CheckId::Engram,
                Need::Recommended,
                Status::Failed("x".into()),
                Fix::Auto
            )),
            Tone::Bad
        );
        assert_eq!(tone(&ok(CheckId::Node, Need::Required)), Tone::Good);
    }

    #[test]
    fn log_keeps_non_empty_lines_and_the_tail() {
        let mut log = Vec::new();
        push_lines(&mut log, "a\n\n  \nb  \r\nc");
        assert_eq!(log, ["a", "b", "c"]);
        for i in 0..LOG_KEEP {
            push_lines(&mut log, &i.to_string());
        }
        assert_eq!(log.len(), LOG_KEEP);
        assert_eq!(log.last().map(String::as_str), Some("199"));
    }
}
