//! `review/run` and `review/models` of `agent-rpc gentle-shell`: the reviews
//! of a Gentle Shell session that Claude does.

use serde_json::{Value, json};

use crate::children::{LONG, after, args, role, session};
use crate::claude::message;
use crate::engine::{ask, engine, reply};
use crate::stand_in::*;

/// What a review is asked with; the stand-in only reads JSON.
const PROMPT: &str = "{\"review\": \"this\"}";

fn review(pi: &mut Translator, id: &str, more: Value) {
    let mut params = json!({"model": "claude-big-9", "system": "Only answer.",
        "prompt": PROMPT, "_meta": {"progressToken": id}});
    for (key, value) in more.as_object().unwrap() {
        params[key] = value.clone();
    }
    ask(pi, id, "review/run", params);
}

/// Claude's last word.
fn ends(result: Value) -> Value {
    let mut record = json!({"type": "result", "subtype": "success", "is_error": false});
    for (key, value) in result.as_object().unwrap() {
        record[key] = value.clone();
    }
    json!({"say": record})
}

/// Nothing of the reviews stays on the disk.
fn nothing_is_left(folder: &Folder) {
    let reviews = folder.dir.join("reviews");
    assert!(soon(|| {
        std::fs::read_dir(&reviews).is_ok_and(|mut left| left.next().is_none())
    }));
    assert!(!folder.dir.join("sessions").exists());
    assert_eq!(std::fs::read_dir(&folder.work).unwrap().count(), 0);
}

#[test]
fn claude_reviews_locked_down_and_says_what_it_does_meanwhile() {
    let claude = Folder::of("claude");
    let thinks = json!({"type": "thinking", "thinking": "Hm"});
    let mut steps = message("m", &[thinks, text("Good")]);
    steps.push(ends(json!({"result": "Good", "total_cost_usd": 0.5,
        "usage": {"input_tokens": 10, "output_tokens": 5,
            "cache_read_input_tokens": 70, "cache_creation_input_tokens": 15}})));
    claude.script(0, &steps);
    let folder = session("claude", &[&claude]);
    let mut pi = engine(&folder, LONG);
    review(&mut pi, "r", json!({"effort": "minimal"}));
    let said = reply(&mut pi, "r");
    let usage = json!({"input": 10, "output": 5, "cacheRead": 70, "cacheWrite": 15});
    assert_eq!(
        said["result"],
        json!({"text": "Good", "usage": usage, "cost": 0.5})
    );
    let told = pi.seen.iter().map(|line| &line["params"]);
    let told = told.filter(|told| told["progressToken"] == "r");
    let told: Vec<_> = told.map(|told| (&told["kind"], &told["message"])).collect();
    let [thinking, text] = [json!("thinking"), json!("text")];
    let [hm, go, od] = [json!("Hm"), json!("Go"), json!("od")];
    assert_eq!(told, [(&thinking, &hm), (&text, &go), (&text, &od)]);

    let got = args(&claude, 1);
    for (option, value) in [
        ("--output-format", "stream-json"),
        ("--tools", ""),
        ("--permission-mode", "dontAsk"),
        ("--setting-sources", ""),
        ("--system-prompt", "Only answer."),
        ("--model", "claude-big-9"),
        ("--effort", "low"),
    ] {
        assert_eq!(after(&got, option), Some(value), "{option}");
    }
    for option in ["-p", "--no-session-persistence", "--strict-mcp-config"] {
        assert!(got.iter().any(|arg| arg == option), "{option}");
    }
    for option in [
        "--mcp-config",
        "--settings",
        "--plugin-dir",
        "--add-dir",
        "--session-id",
        "--allow-dangerously-skip-permissions",
    ] {
        assert!(!got.iter().any(|arg| arg == option), "{option}");
    }
    let env = claude.read("env");
    let var = |name: &str| {
        let mut lines = env.lines();
        lines.find_map(|line| line.strip_prefix(name)?.strip_prefix('='))
    };
    assert_eq!(var("CLAUDE_CODE_ENTRYPOINT"), Some("gentle-shell"));
    assert_eq!(var("CLAUDE_AGENT_SDK_VERSION"), None);
    assert_eq!(var("CLAUDE_CODE_DISABLE_AUTO_MEMORY"), Some("1"));
    // A change that names a file with `@` does not get it read.
    assert_eq!(var("CLAUDE_CODE_DISABLE_ATTACHMENTS"), Some("1"));
    assert_eq!(claude.received(), [json!({"review": "this"})]);
    nothing_is_left(&folder);

    // It has none as low as `off`: the nearest.
    review(&mut pi, "o", json!({"effort": "off"}));
    assert_eq!(reply(&mut pi, "o")["result"]["text"], "Good");
    assert_eq!(after(&args(&claude, 2), "--effort"), Some("low"));
}

/// Never an empty result, nor one with half an answer.
#[test]
fn a_review_that_fails_says_why() {
    let limit = "You've hit your limit";
    let failed = |error: &str, text: &str| {
        let said = json!({"type": "assistant", "error": error, "is_api_error_message": true,
            "message": {"content": [{"type": "text", "text": text}]}});
        let end = json!({"is_error": true, "result": text});
        vec![json!({"say": said}), ends(end), json!({"exit": 1})]
    };
    let mut cut = message("m", &[text("Half")]);
    cut.push(json!({"exit": 3, "stderr": "too old a system"}));
    let cases = [
        (
            failed("authentication_failed", "Not logged in · Please run /login"),
            "Claude isn't signed in. The user has to sign in to it in the app.",
            json!("authentication_failed"),
        ),
        (failed("rate_limit", limit), limit, json!("rate_limit")),
        (cut, "Claude ended: too old a system", Value::Null),
        (
            vec![json!({"exit": 0})],
            "Claude ended: no reason given",
            Value::Null,
        ),
    ];
    let claude = Folder::of("claude");
    let folder = session("claude", &[&claude]);
    let mut pi = engine(&folder, LONG);
    for (at, (steps, why, reason)) in cases.iter().enumerate() {
        claude.script(at + 1, steps);
        let id = format!("r{at}");
        review(&mut pi, &id, json!({}));
        let said = reply(&mut pi, &id);
        assert!(said["result"].is_null(), "{said}");
        assert_eq!(said["error"]["message"], *why);
        assert_eq!(said["error"]["data"], *reason);
    }
    nothing_is_left(&folder);
}

#[test]
fn a_review_without_a_claude_says_so() {
    let mut folder = session("claude", &[]);
    // Nowhere: neither on the PATH nor where it is usually installed.
    folder.home = Some(folder.dir.clone());
    // Windows' registry has the user's PATH too, read with the `reg.exe` of
    // this folder: there is none here, so nothing is read.
    folder.vars = vec![
        ("PATH", folder.work.clone().into()),
        ("SystemRoot", folder.work.clone().into()),
    ];
    let mut pi = engine(&folder, LONG);
    review(&mut pi, "r", json!({}));
    let said = reply(&mut pi, "r");
    let why = said["error"]["message"].as_str().unwrap();
    let missing = "claude was not found on your PATH: install Claude Code first";
    assert_eq!(why, missing);
}

/// Each with what it started, which would hold the engine if it stayed.
#[test]
fn a_review_nobody_waits_for_ends_and_so_do_all_with_the_session() {
    let claude = Folder::of("claude");
    claude.script(0, &[json!("leave a helper"), json!({"file": "never"})]);
    let folder = session("claude", &[&claude]);
    let mut pi = engine(&folder, LONG);
    review(&mut pi, "a", json!({}));
    assert!(soon(|| claude.starts() == 1));
    review(&mut pi, "b", json!({}));
    assert!(soon(|| claude.starts() == 2), "they go at the same time");
    pi.send(
        json!({"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": "a"}}),
    );
    assert!(claude.agent_ends(1));
    let running = std::fs::File::open(claude.dir.join("running-2")).unwrap();
    assert!(running.try_lock().is_err(), "only that one");
    // The rest goes on as ever.
    ask(&mut pi, "l", "tools/list", json!({}));
    assert!(reply(&mut pi, "l")["result"]["tools"].is_array());
    assert!(pi.seen.iter().all(|line| line["id"] != "a"));
    assert_eq!(pi.finish().0, Some(0));
    assert!(claude.agent_ends(2));
    nothing_is_left(&folder);
}

/// What claude left in a group of its own keeps its output open: that holds
/// neither the answer nor the end.
#[cfg(unix)]
#[test]
fn a_helper_out_of_its_group_holds_nothing() {
    let claude = Folder::of("claude");
    let good = [
        json!("leave a helper apart"),
        ends(json!({"result": "Good"})),
    ];
    claude.script(1, &good);
    claude.script(
        2,
        &[good[0].clone(), json!({"exit": 1, "stderr": "Broken"})],
    );
    claude.script(3, &[good[0].clone(), json!({"file": "never"})]);
    let folder = session("claude", &[&claude]);
    let mut pi = engine(&folder, LONG);
    review(&mut pi, "good", json!({}));
    assert_eq!(reply(&mut pi, "good")["result"]["text"], "Good");
    review(&mut pi, "bad", json!({}));
    let bad = reply(&mut pi, "bad");
    assert!(bad["error"]["message"].is_string(), "{bad}");
    review(&mut pi, "stopped", json!({}));
    assert!(soon(|| claude.starts() == 3));
    assert_eq!(pi.finish().0, Some(0));
}

/// Wherever Gentle Shell can take the model of a review from.
#[test]
fn it_tells_the_models_of_others_that_the_users_routing_names() {
    let folder = session("claude", &[]);
    role(&folder, "defined", "model: claude-code/defined");
    let config = folder.dir.join("gentle-ai");
    std::fs::create_dir_all(&config).unwrap();
    let write = |name: &str, text: &str| std::fs::write(config.join(name), text).unwrap();
    write(
        "profiles.json",
        r#"{"kind": "gentle-pi.agent_model_profiles", "version": 1, "active": "other",
            "profiles": {"other": {"review-risk": {"model": "claude-code/filed"}}}}"#,
    );
    write(
        "models.json",
        r#"{"review-risk": "antigravity/routed", "a": "openai/gpt"}"#,
    );
    write(
        "profile-fallbacks.json",
        r#"{"profiles": {"other": {"review-risk": [{"model": "claude-code/next"}]}}}"#,
    );
    let mut pi = engine(&folder, LONG);
    let mut models = |id: &str| {
        let profile = json!({"name": "claude-code", "agents": {"review-risk": "claude-code/told"}});
        ask(&mut pi, id, "review/models", json!({"profile": profile}));
        reply(&mut pi, id)["result"]["models"].take()
    };
    let named = [
        "antigravity/routed",
        "claude-code/defined",
        "claude-code/filed",
        "claude-code/next",
        "claude-code/told",
    ];
    assert_eq!(models("a"), json!(named));
    // One that can't be read says nothing.
    write("models.json", "{");
    assert_eq!(models("b"), json!(named[1..]));
}
