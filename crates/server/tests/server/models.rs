//! Every session offers the models of Gentle Shell, Claude and Antigravity,
//! whichever runs it.

use super::engines::{ENGINE, set_model};
use super::*;

/// The program that runs the others, which answers `--models` with the file
/// `models-NAME`, once there is no `slow`, and fails without it. One that is
/// why not waits for `slow-refusal` too, with what it was when it was asked.
const TRANSLATOR: &str = r#"#!/bin/sh
top=$GENTLE_SHELL_SERVER_DIR/..
case " $* " in
  *" --models "*)
    printf '%s\n' "$*" >> "$top/asked"
    while [ -f "$top/slow" ]; do sleep 0.05; done
    [ -f "$top/models-$2" ] || exit
    said=$(cat "$top/models-$2")
    case $said in
      *'"error"'*) while [ -f "$top/slow-refusal" ]; do sleep 0.05; done ;;
    esac
    printf '%s\n' "$said"
    exit ;;
  *" --login "* | *" --install "*)
    exec "$GS_SERVER" "$@" ;;
esac
exec "$top/gentle-shell" "$@"
"#;

/// A `claude` whose sign-in takes `good`, and has models from then on.
const SIGNS_IN: &str = r#"#!/bin/sh
top=${0%/*}/..
[ "$*" = 'auth login' ] || { echo 1.0; exit; }
printf 'visit: https://claude.ai/oauth?x=1\nPaste code here > '
read -r code
[ "$code" = nobody ] && exit 0
[ "$code" = good ] || { echo "No such code: $code" >&2; exit 1; }
cp "$top/signed-in" "$top/models-claude"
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
        // Its home isn't the one of who runs the tests, with their programs.
        let home = scratch.0.join("home");
        std::fs::create_dir_all(&home).unwrap();
        command
            .envs([("PATH", "/usr/bin:/bin"), ("GS_SERVER", SERVER)])
            .envs([("SHELL", &shell), ("HOME", &home)]);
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
    fn refuse(scratch: &Scratch, program: &str, why: &Value) {
        let file = scratch.0.join(format!("models-{program}"));
        std::fs::write(file, why.to_string()).unwrap();
    }

    /// The machine's sign-in screen, open as `s`: Claude in its first list.
    fn sign_in(&self) -> Value {
        self.client.send(&relay::login_open("s")).unwrap();
        assert_eq!(login_reply(&self.client, "s"), relay::login_opened("s"));
        assert_eq!(helper_wrote(&self.client, "s"), json!({"type": "ready"}));
        // There is no Gentle Shell to sign in with here.
        assert_eq!(helper_wrote(&self.client, "s")["type"], "notice");
        self.input(&pi_rpc::LoginRequest::List);
        self.row("claude-code", |row| row["checking"] == false)
    }

    fn input(&self, request: &pi_rpc::LoginRequest) {
        self.client.send(&relay::login_input("s", request)).unwrap();
    }

    /// The row of `provider` in the first list where it `is` so.
    fn row(&self, provider: &str, is: impl Fn(&Value) -> bool) -> Value {
        loop {
            let list = helper_wrote(&self.client, "s");
            assert_eq!(list["type"], "providers", "{list}");
            let rows = list["providers"].as_array().unwrap();
            let row = rows.iter().find(|row| row["id"] == provider);
            if let Some(row) = row.filter(|row| is(row)) {
                return row.clone();
            }
        }
    }

    /// The provider and id of each model that `session` offers now.
    fn of(&self, session: &str) -> Vec<String> {
        self.with_missing(session).0
    }

    /// The same, and what it says of the providers whose models it lacks.
    fn with_missing(&self, session: &str) -> (Vec<String>, Value) {
        let data = self.answer(session);
        let models = data["models"].as_array().unwrap();
        let named = models.iter().map(|model| {
            assert!(model["name"].is_string(), "{model}");
            let text = |key: &str| model[key].as_str().unwrap();
            format!("{}/{}", text("provider"), text("id"))
        });
        (named.collect(), data["unavailable"].clone())
    }

    /// The whole answer to `session`, which wants the list.
    fn answer(&self, session: &str) -> Value {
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
        answer["record"]["data"].clone()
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

/// S13: a list without the models of who is still asked says so, and the
/// clients hear when it is no longer so, though nothing else changed.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_list_says_that_more_are_on_their_way_until_they_come_or_fail() {
    let gemini = model("antigravity", "gemini");
    let offers = Offers::new("mod-loading", &[("claude", None), ("agy", Some(gemini))]);
    let slow = offers.scratch.0.join("slow");
    std::fs::write(&slow, "").unwrap();
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    for _ in 0..2 {
        assert_eq!(offers.answer(&session)["loading"], true);
    }
    std::fs::remove_file(&slow).unwrap();
    Offers::changed(&offers.client, &session);
    // One came and the other failed.
    let known = offers.answer(&session);
    assert_eq!(known.get("loading"), None, "{known}");
    assert_eq!(known["models"].as_array().unwrap().len(), 2);
    assert_eq!(known["unavailable"][0]["provider"], "claude-code");

    // Asked again, as another version, it fails as before.
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&slow, "").unwrap();
    Offers::version(&offers.scratch, "claude", "2.0");
    offers.of(&session);
    while offers.asked().len() < 3 {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(offers.answer(&session)["loading"], true);
    std::fs::remove_file(&slow).unwrap();
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.answer(&session), known);
}

/// With no other agent there is nothing to wait for, once that is known.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_machine_with_no_other_agent_stops_saying_that_more_are_coming() {
    let offers = Offers::new("mod-alone", &[]);
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    assert_eq!(offers.answer(&session)["loading"], true);
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.answer(&session).get("loading"), None);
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
    let login = "Antigravity isn't signed in. Sign in, then send your message again.";
    let refused = json!({"error": login, "signIn": true, "command": command});
    Offers::refuse(&offers.scratch, "agy", &refused);
    let old = json!({"error": "Claude ended: too old a system"});
    Offers::refuse(&offers.scratch, "claude", &old);
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    // Nobody knows yet: nothing is said.
    let own = vec!["openai/own".to_string()];
    let nothing = (own.clone(), Value::Null);
    assert_eq!(offers.with_missing(&session), nothing);
    Offers::changed(&offers.client, &session);
    let claude = json!({"provider": "claude-code", "why": "Claude ended: too old a system"});
    let agy = json!({"provider": "antigravity", "why": login, "signIn": true,
        "command": command});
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

/// S21: somebody signs in to Claude on the server's machine from the app: its
/// models come by themselves to who has a list, and the code is nowhere.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn signing_in_from_the_app_brings_the_models() {
    let offers = Offers::new("mod-sign-in", &[("claude", None)]);
    let refused = json!({"error": "Claude isn't signed in.", "signIn": true, "command": "c"});
    Offers::refuse(&offers.scratch, "claude", &refused);
    let claude = offers.scratch.0.join("agents-bin/claude");
    std::fs::write(claude, SIGNS_IN).unwrap();
    let signed_in = json!({"models": model("claude-code", "opus")}).to_string();
    std::fs::write(offers.scratch.0.join("signed-in"), signed_in).unwrap();
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    offers.of(&session);
    Offers::changed(&offers.client, &session);

    let row = offers.sign_in();
    let states = (&row["configured"], &row["install"]);
    assert_eq!(states, (&json!(false), &json!(false)));
    let login = pi_rpc::LoginRequest::Login {
        provider: "claude-code".into(),
        oauth: true,
    };
    // Ending well isn't being signed in.
    let nobody = "Claude's sign-in ended, but nobody is signed in yet. Try again.";
    for (code, ended, why) in [
        (
            "s3cretc0de",
            "error",
            "Claude couldn't sign in with that code",
        ),
        ("nobody", "error", nobody),
        ("good", "done", ""),
    ] {
        offers.input(&login);
        let page = helper_wrote(&offers.client, "s");
        let url = "https://claude.ai/oauth?x=1";
        assert_eq!(page["event"]["url"], url, "{page}");
        let id = helper_wrote(&offers.client, "s")["id"].as_u64().unwrap();
        offers.input(&pi_rpc::LoginRequest::Answer {
            id,
            value: code.into(),
        });
        let end = helper_wrote(&offers.client, "s");
        assert_eq!(end["type"], ended, "{end}");
        assert_eq!(end["message"].as_str().unwrap_or_default(), why);
    }
    // Nobody asked again.
    Offers::changed(&offers.client, &session);
    let all = ["openai/own", "claude-code/opus"].map(String::from);
    assert_eq!(offers.with_missing(&session), (all.to_vec(), Value::Null));
    offers.input(&pi_rpc::LoginRequest::List);
    offers.row("claude-code", |row| row["configured"] == true);
    let log = state_dir(&offers.scratch).join("server.log");
    let log = std::fs::read_to_string(log).unwrap();
    assert!(!log.contains("s3cretc0de") && !log.contains("claude.ai"));
}

/// The app of the same computer signs in by itself, beside its server: the
/// next list anybody asks for has the models, however soon.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_sign_in_beside_the_server_is_noticed_by_the_next_list() {
    let offers = Offers::new("mod-beside", &[("agy", None)]);
    let refused = json!({"error": "Antigravity isn't signed in.", "signIn": true});
    Offers::refuse(&offers.scratch, "agy", &refused);
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    offers.of(&session);
    Offers::changed(&offers.client, &session);
    std::thread::sleep(Duration::from_millis(500));
    Offers::offer(&offers.scratch, "agy", &model("antigravity", "gemini"));
    let harness = state_dir(&offers.scratch).join("harness");
    std::fs::create_dir_all(&harness).unwrap();
    std::fs::write(harness.join("login-agy"), "").unwrap();
    offers.of(&session);
    Offers::changed(&offers.client, &session);
    assert_eq!(offers.of(&session), ["openai/own", "antigravity/gemini"]);
    assert_eq!(offers.asked().len(), 2);
}

/// S21: what isn't there comes with its maker's own command, and is found with
/// no restart, though no shell has its folder on the PATH.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn what_is_missing_is_installed_and_found() {
    use std::os::unix::fs::PermissionsExt as _;
    let offers = Offers::new("mod-install", &[]);
    let bin = offers.scratch.0.join("agents-bin");
    let curl = r#"#!/bin/sh
[ "$2" = https://claude.ai/install.sh ] || exit 6
cat "${0%/*}/installer"
"#;
    std::fs::write(bin.join("curl"), curl).unwrap();
    std::fs::set_permissions(bin.join("curl"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let installer = r#"mkdir -p ~/.local/bin && cd ~/.local/bin || exit 1
printf '#!/bin/sh\necho 1.0\n' > claude && chmod +x claude && echo Done
"#;
    std::fs::write(bin.join("installer"), installer).unwrap();
    let row = offers.sign_in();
    let states = (&row["install"], &row["oauth"]);
    assert_eq!(states, (&json!(true), &Value::Null));
    for (provider, ended) in [("antigravity", "error"), ("claude-code", "done")] {
        offers.input(&pi_rpc::LoginRequest::Install {
            provider: provider.into(),
        });
        let end = loop {
            let said = helper_wrote(&offers.client, "s");
            if said["type"] != "event" && said["type"] != "providers" {
                break said;
            }
        };
        assert_eq!(end["type"], ended, "{end}");
    }
    offers.input(&pi_rpc::LoginRequest::List);
    offers.row("claude-code", |row| row["install"] == false);
    let ask = json!({"type": "agents", "id": "a"});
    offers.client.send(&ask).unwrap();
    let there = next(&offers.client, "agents")["agents"].clone();
    assert_eq!(there, json!(["claude"]));
}

/// One that ends while the models are being asked for, with what was so before
/// it, isn't lost: they are asked again.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_sign_in_that_ends_while_the_models_are_asked_for_counts() {
    let offers = Offers::new("mod-meanwhile", &[("claude", None)]);
    let refused = json!({"error": "Claude isn't signed in.", "signIn": true});
    Offers::refuse(&offers.scratch, "claude", &refused);
    let claude = offers.scratch.0.join("agents-bin/claude");
    std::fs::write(claude, SIGNS_IN).unwrap();
    let signed_in = json!({"models": model("claude-code", "opus")}).to_string();
    std::fs::write(offers.scratch.0.join("signed-in"), signed_in).unwrap();
    offers.sign_in();
    let slow = offers.scratch.0.join("slow-refusal");
    std::fs::write(&slow, "").unwrap();
    let before = offers.asked().len();
    let (session, _) = open_attached(&offers.scratch, &offers.client);
    offers.of(&session);
    while offers.asked().len() == before {
        std::thread::sleep(Duration::from_millis(20));
    }
    offers.input(&pi_rpc::LoginRequest::Login {
        provider: "claude-code".into(),
        oauth: true,
    });
    helper_wrote(&offers.client, "s");
    let id = helper_wrote(&offers.client, "s")["id"].as_u64().unwrap();
    offers.input(&pi_rpc::LoginRequest::Answer {
        id,
        value: "good".into(),
    });
    assert_eq!(helper_wrote(&offers.client, "s")["type"], "done");
    std::fs::remove_file(&slow).unwrap();
    Offers::changed(&offers.client, &session);
    let all = ["openai/own", "claude-code/opus"].map(String::from);
    assert_eq!(offers.with_missing(&session), (all.to_vec(), Value::Null));
}

/// What can't be done says why, in the words of who knows.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_refused_sign_in_says_the_real_reason() {
    let offers = Offers::new("mod-refused", &[("claude", None)]);
    std::fs::write(offers.scratch.0.join("agents-bin/claude"), SIGNS_IN).unwrap();
    offers.sign_in();
    let provider = "claude-code".to_string();
    let login = pi_rpc::LoginRequest::Login {
        provider: provider.clone(),
        oauth: true,
    };
    offers.input(&login);
    helper_wrote(&offers.client, "s");
    helper_wrote(&offers.client, "s");
    for (request, why) in [
        (login, "Finish or cancel the sign-in that is open first."),
        (
            pi_rpc::LoginRequest::Logout { provider },
            "Sign out of it in its own program.",
        ),
    ] {
        offers.input(&request);
        let refused = login_reply(&offers.client, "s");
        assert_eq!(refused["type"], "error", "{refused}");
        assert_eq!(refused["message"], why);
    }
}
