//! Every session offers the models of Gentle Shell, Claude and Antigravity,
//! whichever runs it.

use super::engines::{ENGINE, set_model};
use super::*;

/// The program that runs the others, which answers `--models` with the file
/// `models-NAME`, once there is no `slow`, and fails without it.
const TRANSLATOR: &str = r#"#!/bin/sh
top=$GENTLE_SHELL_SERVER_DIR/..
case " $* " in
  *" --models "*)
    printf '%s\n' "$*" >> "$top/asked"
    while [ -f "$top/slow" ]; do sleep 0.05; done
    cat "$top/models-$2"
    exit ;;
esac
exec "$top/gentle-shell" "$@"
"#;

struct Offers {
    scratch: Scratch,
    client: Connection,
    project: PathBuf,
}

impl Offers {
    /// A machine that has `programs`, each with what it says it offers.
    fn new(name: &str, programs: &[(&str, Option<Value>)]) -> Self {
        let scratch = Scratch::new(name);
        std::fs::write(scratch.0.join("gentle-shell"), ENGINE).unwrap();
        std::fs::write(scratch.0.join("translator"), TRANSLATOR).unwrap();
        let names: Vec<_> = programs.iter().map(|(name, _)| *name).collect();
        let (_, shell) = agent_programs(&scratch, &names);
        for (name, models) in programs {
            Self::version(&scratch, name, "1.0");
            if let Some(models) = models {
                Self::offer(&scratch, name, models);
            }
        }
        let mut command = scratch.command("stdio");
        // As the system starts it: only the login shell knows their folder.
        command.env("PATH", "/usr/bin:/bin").env("SHELL", &shell);
        let (client, _) = Scratch::greet(command);
        let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
        Self {
            scratch,
            client,
            project,
        }
    }

    /// `program` needs another of its folder to say it, as npm's need `node`.
    fn version(scratch: &Scratch, program: &str, version: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = scratch.0.join("agents-bin");
        let says = format!("{program}-version");
        std::fs::write(bin.join(program), format!("#!/bin/sh\nexec {says}\n")).unwrap();
        let says = bin.join(says);
        std::fs::write(&says, format!("#!/bin/sh\necho {version}\n")).unwrap();
        std::fs::set_permissions(says, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn offer(scratch: &Scratch, program: &str, models: &Value) {
        let file = scratch.0.join(format!("models-{program}"));
        std::fs::write(file, json!({"models": models}).to_string()).unwrap();
    }

    /// What `program` says instead: why it can't.
    fn refuse(scratch: &Scratch, program: &str, why: &str) {
        let file = scratch.0.join(format!("models-{program}"));
        std::fs::write(file, json!({"error": why}).to_string()).unwrap();
    }

    /// The provider and id of each model that `session` offers now.
    fn of(&self, session: &str) -> Vec<String> {
        self.with_missing(session).0
    }

    /// The same, and what it says of the providers whose models it lacks.
    fn with_missing(&self, session: &str) -> (Vec<String>, Value) {
        let ask = json!({"type": "get_available_models"});
        self.client
            .send(&relay::request(session, "models", ask))
            .unwrap();
        let answer = loop {
            let answer = next(&self.client, "response");
            if answer["id"] == "models" {
                break answer;
            }
        };
        assert_eq!(answer["record"]["success"], true, "{answer}");
        let models = answer["record"]["data"]["models"].as_array().unwrap();
        let named = models.iter().map(|model| {
            assert!(model["name"].is_string(), "{model}");
            let text = |key: &str| model[key].as_str().unwrap();
            format!("{}/{}", text("provider"), text("id"))
        });
        let missing = answer["record"]["data"]["unavailable"].clone();
        (named.collect(), missing)
    }

    /// Waits until `client` hears that the models of `session` changed.
    fn changed(client: &Connection, session: &str) {
        loop {
            let event = next(client, "event");
            if event["record"] == json!({"type": "available_models_changed"}) {
                assert_eq!(event["session"], session);
                return;
            }
        }
    }

    /// What each program was asked with.
    fn asked(&self) -> Vec<String> {
        let asked = std::fs::read_to_string(self.scratch.0.join("asked"));
        asked.unwrap_or_default().lines().map(Into::into).collect()
    }

    /// How a program is asked.
    fn question(&self, program: &str) -> String {
        format!(
            "agent-rpc {program} --models --harness {} --program {}",
            state_dir(&self.scratch).join("harness").display(),
            self.scratch.0.join("agents-bin").join(program).display()
        )
    }
}

fn model(provider: &str, id: &str) -> Value {
    json!([{"id": id, "provider": provider, "name": format!("The {id}")}])
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn every_session_offers_the_models_of_all() {
    let offers = Offers::new(
        "mod-all",
        &[
            ("claude", Some(model("claude-code", "opus[1m]"))),
            ("agy", Some(model("antigravity", "gemini big"))),
        ],
    );
    let slow = offers.scratch.0.join("slow");
    std::fs::write(&slow, "").unwrap();
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    let other = offers.scratch.client();
    attach_for_sweep(&other, &session);
    // Never waited for: a list without them, and word when they are there.
    assert_eq!(offers.of(&session), ["openai/own"]);
    assert_eq!(offers.of(&session), ["openai/own"]);
    std::fs::remove_file(&slow).unwrap();
    Offers::changed(&offers.client, &session);
    Offers::changed(&other, &session);
    let all = [
        "openai/own",
        "claude-code/opus[1m]",
        "antigravity/gemini big",
    ];
    assert_eq!(offers.of(&session), all);
    // On Claude, its own list is what it says itself.
    let choice = relay::request(&session, "m", set_model("claude-code/opus[1m]"));
    offers.client.send(&choice).unwrap();
    while next(&offers.client, "response")["id"] != "m" {}
    let started = agents_started(&offers.scratch);
    assert!(started.last().unwrap().ends_with(" --model opus[1m]"));
    let on_claude = ["openai/own", "claude-code/own", "antigravity/gemini big"];
    assert_eq!(offers.of(&session), on_claude);
    // Each was asked once.
    let asked = [offers.question("claude"), offers.question("agy")];
    assert_eq!(offers.asked(), asked);
    assert_eq!(agents_started(&offers.scratch), started);
}

/// A plugin of Gentle Shell can have a provider named as ours, whose models we
/// would give to the user's own Antigravity, which doesn't know them.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_plugins_provider_named_as_ours_is_not_offered() {
    let offers = Offers::new(
        "mod-plugin",
        &[("agy", Some(model("antigravity", "gemini")))],
    );
    let theirs = r#",{"id":"gemini-acp","provider":"antigravity","name":"Theirs"}"#;
    std::fs::write(offers.project.join("more-models"), theirs).unwrap();
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    assert_eq!(offers.of(&session), ["openai/own"]);
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.of(&session), ["openai/own", "antigravity/gemini"]);
}

/// With no Gentle Shell session to hear them from, one is asked and ended.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_claude_session_offers_gentle_shells_too() {
    let offers = Offers::new("mod-shell", &[]);
    let session = open_agent(&offers.client, &offers.project, "claude");
    attach_for_sweep(&offers.client, &session);
    assert_eq!(offers.of(&session), ["claude-code/own"]);
    Offers::changed(&offers.client, &session);
    for _ in 0..2 {
        assert_eq!(offers.of(&session), ["openai/own", "claude-code/own"]);
    }
    let started = agents_started(&offers.scratch);
    let claude = translator_args(&offers.scratch, "claude", "");
    assert_eq!(started, [&*claude, "--mode rpc --no-session"]);
    assert_eq!(running_agents(&offers.scratch), 1, "it was only asked");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_cannot_say_adds_nothing_until_it_is_another_version() {
    let offers = Offers::new("mod-fail", &[("claude", None)]);
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    for _ in 0..3 {
        assert_eq!(offers.of(&session), ["openai/own"]);
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(offers.asked().len(), 1, "it is not asked again and again");
    Offers::offer(&offers.scratch, "claude", &model("claude-code", "opus"));
    Offers::version(&offers.scratch, "claude", "2.0");
    offers.of(&session);
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.of(&session), ["openai/own", "claude-code/opus"]);
    // It was removed, once nobody looks at it.
    std::thread::sleep(Duration::from_millis(500));
    std::fs::remove_file(offers.scratch.0.join("agents-bin/claude")).unwrap();
    offers.of(&session);
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.of(&session), ["openai/own"]);
    assert_eq!(offers.asked().len(), 2);
}

/// S20: whose models are missing though its program is there, why and what to
/// run; and they come once the user signed in, with no restart.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_whose_models_are_missing_says_why_until_they_come() {
    let offers = Offers::new("mod-why", &[("claude", None), ("agy", None)]);
    let command = r#"agy acp --login --gemini-dir "/my state/gemini" --app-data-dir "../a""#;
    let login =
        format!("Antigravity isn't signed in. Run this in a terminal and try again: {command}");
    Offers::refuse(&offers.scratch, "agy", &login);
    Offers::refuse(&offers.scratch, "claude", "Claude ended: too old a system");
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    // Nobody knows yet: nothing is said.
    let own = vec!["openai/own".to_string()];
    let nothing = (own.clone(), Value::Null);
    assert_eq!(offers.with_missing(&session), nothing);
    Offers::changed(&offers.client, &session);
    let claude = json!({"provider": "claude-code", "why": "Claude ended: too old a system"});
    let agy = json!({"provider": "antigravity", "why": login, "command": command});
    let both = (own.clone(), json!([claude, agy]));
    assert_eq!(offers.with_missing(&session), both);

    // The one that isn't there any more has nothing to say.
    std::thread::sleep(Duration::from_millis(500));
    std::fs::remove_file(offers.scratch.0.join("agents-bin/claude")).unwrap();
    offers.of(&session);
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.with_missing(&session), (own, json!([agy])));

    Offers::offer(&offers.scratch, "agy", &model("antigravity", "gemini"));
    let all = ["openai/own", "antigravity/gemini"].map(String::from);
    let started = std::time::Instant::now();
    // As someone who opens the list now and then.
    while offers.with_missing(&session) != (all.to_vec(), Value::Null) {
        assert!(
            started.elapsed() < Duration::from_secs(40),
            "they don't come"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
}
