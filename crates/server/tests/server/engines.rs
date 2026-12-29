//! What runs a session follows its model: Claude's and Antigravity's run in
//! their own programs, any other in Gentle Shell, on one conversation and
//! under one id.

use super::*;

/// Gentle Shell and the translator, by how it is started. In its folder it
/// writes the lines it reads to `lines`, each after its name, and to
/// `overlaps` its name when it starts while another runs. Files there say
/// what it does: `fails-NAME`, die at once with this on stderr;
/// `refuses-MODEL`; `asks-NAME`, ask for trust before it takes a model;
/// `unsaid`, nothing was said yet, so there is no conversation file;
/// `mode-NAME`, its permission mode; `emit`, what the `emit` command prints.
pub(super) const ENGINE: &str = r#"#!/bin/sh
who=$2
[ "$1" = --mode ] && who=gentle-shell
file= model= prev=
for arg; do
  case $prev in --session) file=$arg ;; --model) model=$arg ;; esac
  prev=$arg
done
printf '%s\n' "$$" >> "$GENTLE_SHELL_SERVER_DIR/agents.pids"
printf '%s\n' "$*" >> "$GENTLE_SHELL_SERVER_DIR/agents.args"
if [ -f "fails-$who" ]; then cat "fails-$who" >&2; exit 1; fi
if [ -f alive ]; then printf '%s\n' "$who" >> overlaps; fi
: > alive
trap 'rm -f alive; exit 0' TERM
if [ -z "$file" ]; then
  file=$PWD/conversation.jsonl
  [ -f unsaid ] || : > "$file"
fi
case $who in claude) provider=claude-code ;; agy) provider=antigravity ;; *) provider=openai ;; esac
case $model in */*) provider=${model%%/*}; model=${model#*/} ;; esac
[ -n "$model" ] || model=first
held=
answer() {
  printf '{"type":"response","id":"%s","command":"%s","success":true,"data":%s}\n' "$1" "$2" "$3"
}
desktop() {
  request=$(printf '%s' "$line" | sed -n 's/.*\\"requestId\\":\\"\([^\\]*\)\\".*/\1/p')
  answer "$id" prompt '{"disposition":"handled"}'
  printf '{"type":"extension_ui_request","id":"d","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"requestId\\":\\"%s\\",\\"ok\\":true,\\"data\\":{\\"mode\\":\\"%s\\"}}"]}\n' "$request" "$1"
}
while IFS= read -r line; do
  printf '%s %s\n' "$who" "$line" >> lines
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *extension_ui_response*)
      case "$line" in
        *'"value":"Open"'*) answer "$held" set_model "{\"id\":\"$model\",\"provider\":\"$provider\"}" ;;
        *) printf 'agent-rpc: it was not opened\n' >&2; rm -f alive; exit 1 ;;
      esac ;;
    *'"type":"get_messages"'*) answer "$id" get_messages '{"messages":[{"role":"user","content":"hello"}]}' ;;
    *'"type":"get_state"'*)
      answer "$id" get_state "{\"isStreaming\":false,\"sessionFile\":\"$file\",\"model\":{\"id\":\"$model\",\"provider\":\"$provider\"}}" ;;
    *'"type":"set_model"'*)
      model=$(printf '%s' "$line" | sed -n 's/.*"modelId":"\([^"]*\)".*/\1/p')
      provider=$(printf '%s' "$line" | sed -n 's/.*"provider":"\([^"]*\)".*/\1/p')
      if [ -f "refuses-$model" ]; then
        printf '{"type":"response","id":"%s","command":"set_model","success":false,"error":"Model not found: %s"}\n' "$id" "$model"
      elif [ -f "asks-$who" ]; then
        held=$id
        printf '{"type":"extension_ui_request","id":"trust","method":"select","title":"Trust?","options":["Open","No"]}\n'
      else
        answer "$id" set_model "{\"id\":\"$model\",\"provider\":\"$provider\"}"
      fi ;;
    *gentle:desktop*get_permission_mode*)
      mode=normal
      [ -f "mode-$who" ] && mode=$(cat "mode-$who")
      desktop "$mode" ;;
    *gentle:desktop*) desktop normal ;;
    *'"type":"get_available_models"'*)
      answer "$id" get_available_models "{\"models\":[{\"id\":\"own\",\"provider\":\"$provider\",\"name\":\"Own\"}]}" ;;
    *'"type":"emit"'*) cat emit; answer "$id" emit '{}' ;;
    *) answer "$id" x '{"disposition":"handled"}' ;;
  esac
done
"#;

struct Engines {
    scratch: Scratch,
    client: Connection,
    session: String,
    project: PathBuf,
}

impl Engines {
    /// A session of Gentle Shell with a client on it, in a folder where the
    /// files of `with` were written first.
    fn new(name: &str, with: &[(&str, &str)]) -> Self {
        let scratch = Scratch::new(name);
        for program in ["gentle-shell", "translator"] {
            std::fs::write(scratch.0.join(program), ENGINE).unwrap();
        }
        let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
        for (file, text) in with {
            std::fs::write(project.join(file), text).unwrap();
        }
        let client = scratch.client();
        let (session, project) = open_attached(&scratch, &client);
        Self {
            scratch,
            client,
            session,
            project,
        }
    }

    fn file(&self, name: &str, text: &str) {
        std::fs::write(self.project.join(name), text).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.project.join(name)).unwrap_or_default()
    }

    fn send(&self, id: &str, command: Value) {
        self.client
            .send(&relay::request(&self.session, id, command))
            .unwrap();
    }

    fn choose(&self, id: &str, model: &str) {
        self.send(id, set_model(model));
    }

    /// All that comes to `client` until the answer to `id`, the last. Never
    /// that the session was let go, nor an error.
    fn until(client: &Connection, id: &str) -> Vec<Value> {
        let mut came = Vec::new();
        loop {
            let message = plain::first_message(client, Duration::from_secs(20))
                .unwrap_or_else(|| panic!("no answer to {id}: {came:?}"));
            assert!(
                message["type"] != "detached" && message["type"] != "error",
                "{message}"
            );
            let last = message["type"] == "response" && message["id"] == id;
            came.push(message);
            if last {
                return came;
            }
        }
    }

    /// The answer to `id`.
    fn answer(&self, id: &str) -> Value {
        let mut came = Self::until(&self.client, id);
        came.pop().unwrap()["record"].take()
    }

    fn started(&self) -> Vec<String> {
        agents_started(&self.scratch)
    }

    /// How it starts on `model`, a session with a conversation or a `new` one.
    fn start_of(&self, model: &str, new: bool) -> String {
        let (provider, id) = model.split_once('/').unwrap();
        let file = format!(
            " --session {}",
            self.project.join("conversation.jsonl").display()
        );
        let file = if new { "" } else { &file };
        match provider {
            "claude-code" => {
                translator_args(&self.scratch, "claude", &format!("{file} --model {id}"))
            }
            "antigravity" => translator_args(&self.scratch, "agy", &format!("{file} --model {id}")),
            _ => format!("--mode rpc{file} --model {model}"),
        }
    }

    fn entry(&self, holds: impl Fn(&Value) -> bool) -> Value {
        self.client.send(&json!({"type": "list"})).unwrap();
        entry_where(&self.client, &self.session, holds)
    }

    /// The lines that name `what`, each after who read it.
    fn heard(&self, what: &str) -> Vec<String> {
        let lines = self.read("lines");
        let lines = lines.lines().filter(|line| line.contains(what));
        lines.map(String::from).collect()
    }
}

pub(super) fn set_model(model: &str) -> Value {
    let (provider, id) = model.split_once('/').unwrap();
    json!({"type": "set_model", "provider": provider, "modelId": id})
}

/// Whether `came` has a snapshot of an agent on `model`.
fn shows(came: &[Value], model: &str) -> bool {
    came.iter()
        .any(|message| message["type"] == "snapshot" && message["state"]["model"]["id"] == model)
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_model_of_another_provider_changes_what_runs_the_session() {
    let engines = Engines::new("eng", &[]);
    let other = engines.scratch.client();
    attach_for_sweep(&other, &engines.session);
    let mut starts = vec!["--mode rpc".to_string()];
    let changes = [
        ("claude-code/opus", json!("claude")),
        ("antigravity/gemini", json!("antigravity")),
        ("openai/gpt-9", Value::Null),
    ];
    for (id, (model, agent)) in changes.into_iter().enumerate() {
        let id = format!("m{id}");
        engines.choose(&id, model);
        let came = Engines::until(&engines.client, &id);
        let (provider, name) = model.split_once('/').unwrap();
        // As Pi answers it, once the new one took the model.
        let record = &came.last().unwrap()["record"];
        assert_eq!(record["success"], true, "{record}");
        assert_eq!(record["command"], "set_model");
        assert_eq!(record["data"], json!({"id": name, "provider": provider}));
        assert!(shows(&came, name), "{came:?}");
        // Whoever else is on it stays on it, and sees the new one.
        other
            .send(&relay::request(&engines.session, &id, json!({"type": "x"})))
            .unwrap();
        let came = Engines::until(&other, &id);
        assert!(shows(&came, name), "{came:?}");
        starts.push(engines.start_of(model, false));
        assert_eq!(engines.started(), starts);
        let entry = engines.entry(|entry| entry["agent"] == agent);
        assert_eq!(entry.get("nextModel"), None, "{entry}");
    }
    assert_eq!(engines.read("overlaps"), "", "one at a time");
    assert_eq!(running_agents(&engines.scratch), 1);

    // One of the same provider goes to the agent there is.
    engines.choose("same", "openai/gpt-8");
    assert_eq!(engines.answer("same")["data"]["id"], "gpt-8");
    assert_eq!(engines.started(), starts);
}

/// What the user sends right after choosing is for the new model.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn what_is_sent_after_the_choice_goes_to_the_new_one() {
    let engines = Engines::new("eng-next", &[]);
    engines.send("p0", json!({"type": "prompt", "message": "before"}));
    engines.choose("m", "claude-code/opus");
    engines.send("p1", json!({"type": "prompt", "message": "after"}));
    let came = Engines::until(&engines.client, "p1");
    assert!(came.iter().any(|message| message["id"] == "m"), "{came:?}");
    let [before, after] = [engines.heard("before"), engines.heard("after")];
    assert!(before[0].starts_with("gentle-shell "), "{before:?}");
    assert!(after[0].starts_with("claude "), "{after:?}");
    assert_eq!(engines.answer_order(), ["set_permission_mode", "set_model"]);
}

impl Engines {
    /// What claude was told before the user's own.
    fn answer_order(&self) -> Vec<&'static str> {
        let lines = self.heard("claude ");
        let told = lines.iter().take_while(|line| !line.contains("after"));
        told.filter_map(|line| {
            ["set_permission_mode", "set_model"]
                .into_iter()
                .find(|what| line.contains(what))
        })
        .collect()
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_change_waits_for_the_work_and_is_listed_meanwhile() {
    let engines = Engines::new("eng-wait", &[]);
    let job = |status: &str| {
        json!({"type": "tool_execution_end",
            "result": {"details": {"gentleJobs": {"jobId": "j", "status": status}}}})
    };
    let agent = |status: &str| {
        json!({"type": "message_end", "message": {"role": "custom",
            "details": {"gentleAgents": {"taskId": "a", "status": status}}}})
    };
    let works = [
        (
            json!({"type": "agent_start"}),
            json!({"type": "agent_settled", "aborted": false}),
            "claude-code/opus",
        ),
        (job("running"), job("completed"), "antigravity/gemini"),
        (agent("running"), agent("completed"), "openai/gpt-9"),
        (
            run_agents_say(&[("t", "worker", "running")]),
            run_agents_say(&[("t", "worker", "completed")]),
            "claude-code/opus",
        ),
    ];
    for (at, (starts, ends, model)) in works.into_iter().enumerate() {
        engines.file("emit", &format!("{starts}\n"));
        let id = |what: &str| format!("{what}{at}");
        engines.send(&id("s"), json!({"type": "emit"}));
        engines.answer(&id("s"));
        engines.choose(&id("m"), model);
        let entry = engines.entry(|entry| !entry["nextModel"].is_null());
        assert_eq!(entry["nextModel"], model);
        std::thread::sleep(Duration::from_millis(3_500));
        assert_eq!(engines.started().len(), at + 1, "{model} did not wait");
        engines.file("emit", &format!("{ends}\n"));
        engines.send(&id("e"), json!({"type": "emit"}));
        let came = Engines::until(&engines.client, &id("m"));
        assert_eq!(came.last().unwrap()["record"]["success"], true);
        assert_eq!(
            engines.started().last(),
            Some(&engines.start_of(model, false))
        );
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_second_choice_takes_the_place_of_the_one_that_waits() {
    let engines = Engines::new("eng-two", &[]);
    let run = |event: &str, id: &str| {
        engines.file("emit", &format!("{{\"type\":\"{event}\"}}\n"));
        engines.send(id, json!({"type": "emit"}));
        engines.answer(id);
    };
    let replaced = |id: &str| {
        let record = engines.answer(id);
        assert_eq!(record["success"], false, "{record}");
        assert_eq!(record["error"], "Another model was chosen instead");
    };
    run("agent_start", "s");
    engines.choose("m1", "claude-code/opus");
    engines.choose("m2", "antigravity/gemini");
    replaced("m1");
    let entry = engines.entry(|entry| !entry["nextModel"].is_null());
    assert_eq!(entry["nextModel"], "antigravity/gemini");
    // One of the agent it has: it is there at once, and nothing waits.
    engines.choose("m3", "openai/gpt-8");
    replaced("m2");
    assert_eq!(engines.answer("m3")["data"]["id"], "gpt-8");
    let entry = engines.entry(|_| true);
    assert_eq!(entry.get("nextModel"), None, "{entry}");
    run("agent_settled", "e");
    quiet();
    assert_eq!(engines.started(), ["--mode rpc"]);
}

/// It goes back to what it had, and the choice fails with why.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_cannot_start_leaves_the_session_as_it_was() {
    let engines = Engines::new(
        "eng-fail",
        &[
            (
                "fails-claude",
                "warning\nagent-rpc: claude was not found on your PATH\n",
            ),
            ("refuses-gemini", ""),
        ],
    );
    let mut starts = vec!["--mode rpc".to_string()];
    for (id, model, why) in [
        (
            "m1",
            "claude-code/opus",
            "claude was not found on your PATH",
        ),
        ("m2", "antigravity/gemini", "Model not found: gemini"),
    ] {
        engines.choose(id, model);
        // Written for the new one: it fails with it, never half done.
        let prompt = format!("for {id}");
        engines.send("p", json!({"type": "prompt", "message": prompt}));
        let came = Engines::until(&engines.client, id);
        let refused = came.iter().find(|message| message["id"] == "p").unwrap();
        assert_eq!(refused["record"]["success"], false, "{refused}");
        assert_eq!(refused["record"]["error"], why);
        assert_eq!(engines.heard(&prompt), Vec::<String>::new());
        let record = &came.last().unwrap()["record"];
        assert_eq!(record["success"], false, "{record}");
        assert_eq!(record["error"], why);
        // The one from before answers already, on its model.
        let last = came.iter().rev().find(|m| m["type"] == "snapshot").unwrap();
        assert_eq!(last["state"]["model"]["id"], "first");
        starts.push(engines.start_of(model, false));
        starts.push(engines.start_of("openai/first", false));
        assert_eq!(engines.started(), starts);
        let entry = engines.entry(|entry| entry.get("nextModel").is_none());
        assert_eq!(entry.get("agent"), None, "{entry}");
        assert_eq!(entry["state"], "idle");
    }
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    assert_eq!(engines.answer("p")["success"], true);
    assert!(engines.heard("go on")[0].starts_with("gentle-shell "));
    assert_eq!(engines.read("overlaps"), "");
}

/// The question whether to trust the folder reaches whoever is there.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_question_of_the_new_one_is_answered_before_it_starts() {
    let engines = Engines::new("eng-trust", &[("asks-agy", "")]);
    for (id, answer) in [("m1", "No"), ("m2", "Open")] {
        engines.choose(id, "antigravity/gemini");
        let asked = |message: &Value| message["record"]["id"] == "trust";
        while !asked(&next(&engines.client, "event")) {}
        // What is written meanwhile gets its answer, whatever happens.
        engines.send("r", json!({"type": "get_available_models"}));
        engines
            .client
            .send(
                &json!({"type": "answer", "session": engines.session, "id": "trust",
                    "value": answer}),
            )
            .unwrap();
        let record = engines.answer(id);
        assert_eq!(record["success"], answer == "Open", "{record}");
        if answer == "No" {
            assert_eq!(record["error"], "it was not opened");
        }
    }
    engines.entry(|entry| entry["agent"] == "antigravity");
}

/// A choice made while the new one asks something: it isn't waited for.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_choice_made_while_the_new_one_starts_leaves_it() {
    let engines = Engines::new("eng-leave", &[("asks-agy", "")]);
    engines.choose("m1", "antigravity/gemini");
    let asked = |message: &Value| message["record"]["id"] == "trust";
    while !asked(&next(&engines.client, "event")) {}
    engines.choose("m2", "openai/gpt-9");
    let came = Engines::until(&engines.client, "m2");
    let first = came.iter().find(|message| message["id"] == "m1").unwrap();
    assert_eq!(first["record"]["success"], false, "{first}");
    assert_eq!(came.last().unwrap()["record"]["data"]["id"], "gpt-9");
    let entry = engines.entry(|entry| entry.get("agent").is_none());
    assert_eq!(entry.get("question"), None, "{entry}");
    assert_eq!(engines.read("overlaps"), "");
}

/// Started again in the middle, it is what it was before the choice.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_restart_in_the_middle_brings_back_the_one_from_before() {
    let engines = Engines::new("eng-again", &[("asks-agy", "")]);
    engines.choose("m", "antigravity/gemini");
    let asked = |message: &Value| message["record"]["id"] == "trust";
    while !asked(&next(&engines.client, "event")) {}
    let folder = engines.project.to_str().unwrap();
    engines
        .client
        .send(&relay::restart(&engines.session, folder, None, None))
        .unwrap();
    let entry = engines.entry(|entry| entry.get("nextModel").is_none());
    assert_eq!(entry.get("agent"), None, "{entry}");
    assert!(engines.started().last().unwrap().starts_with("--mode rpc"));
    assert_eq!(engines.read("overlaps"), "");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_session_that_cannot_go_back_says_so_and_starts_again() {
    let engines = Engines::new("eng-lost", &[("fails-claude", "agent-rpc: no claude\n")]);
    engines.file("fails-gentle-shell", "no node\n");
    engines.choose("m", "claude-code/opus");
    let gone = next(&engines.client, "detached");
    assert_eq!(gone["exitCode"], 1, "{gone}");
    let entry = engines.entry(|entry| entry["state"] == "error");
    assert_eq!(entry.get("agent"), None, "{entry}");
    assert_eq!(entry.get("nextModel"), None, "{entry}");
    std::fs::remove_file(engines.project.join("fails-gentle-shell")).unwrap();
    engines
        .client
        .send(&relay::restart(
            &engines.session,
            engines.project.to_str().unwrap(),
            None,
            Some(engines.project.join("conversation.jsonl").to_str().unwrap()),
        ))
        .unwrap();
    engines.entry(|entry| entry["state"] == "idle");
    attach_for_sweep(&engines.client, &engines.session);
    assert!(engines.started().last().unwrap().starts_with("--mode rpc"));
}

/// Nothing was said, so there is no file to go on with: what was chosen in it
/// is told to the new one.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_session_without_messages_changes_and_keeps_its_name_and_mode() {
    let engines = Engines::new("eng-new", &[("unsaid", ""), ("mode-gentle-shell", "auto")]);
    engines.file(
        "emit",
        "{\"type\":\"session_info_changed\",\"name\":\"Auth fixes\"}\n",
    );
    engines.send("n", json!({"type": "emit"}));
    engines.answer("n");
    engines.choose("m", "claude-code/opus");
    assert_eq!(engines.answer("m")["success"], true);
    let start = engines.start_of("claude-code/opus", true);
    assert_eq!(engines.started().last(), Some(&start));
    let named = engines.heard("set_session_name");
    assert!(named[0].starts_with("claude ") && named[0].contains("Auth fixes"));
    let mode = engines.heard("set_permission_mode");
    assert!(mode[0].starts_with("claude ") && mode[0].contains("auto"));
    assert_eq!(engines.entry(|_| true)["title"], "Auth fixes");
    // Never saved as the user's default.
    assert!(!mode[0].contains("persist"), "{mode:?}");
}

/// Sleep, a wake and a new server go by the agent it has now.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_changed_session_stays_changed_asleep_and_in_a_new_server() {
    let engines = Engines::new("eng-keep", &[("mode-claude", "yolo")]);
    waiting_for_its_file(&engines.scratch);
    quiet();
    hibernated(&engines.client, &engines.session);
    // Asleep: it wakes as the one chosen.
    engines.choose("m1", "claude-code/opus");
    assert_eq!(engines.answer("m1")["success"], true);
    let mut starts = vec![
        "--mode rpc".to_string(),
        engines.start_of("claude-code/opus", false),
    ];
    assert_eq!(engines.started(), starts);
    quiet();
    assert_eq!(
        hibernated(&engines.client, &engines.session)["agent"],
        "claude"
    );
    engines.send("w", json!({"type": "get_state"}));
    engines.answer("w");
    let file = engines.project.join("conversation.jsonl");
    let claude = translator_args(
        &engines.scratch,
        "claude",
        &format!(" --session {}", file.display()),
    );
    starts.push(claude.clone());
    assert_eq!(engines.started(), starts);
    let Engines {
        scratch,
        client,
        session,
        ..
    } = engines;
    let (client, _) = restart_activation_server(&scratch, client);
    client.send(&json!({"type": "list"})).unwrap();
    entry_where(&client, &session, |entry| entry["agent"] == "claude");
    attach_for_sweep(&client, &session);
    assert_eq!(agents_started(&scratch).last(), Some(&claude));
    assert_eq!(agents_started(&scratch).len(), 4);
}

/// Until the new one took the model, a server that starts again brings back
/// the one that worked.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_change_cut_by_the_end_of_the_server_is_not_kept() {
    let engines = Engines::new("eng-cut", &[("asks-agy", "")]);
    waiting_for_its_file(&engines.scratch);
    engines.choose("m", "antigravity/gemini");
    let asked = |message: &Value| message["record"]["id"] == "trust";
    while !asked(&next(&engines.client, "event")) {}
    let saved = saved_sessions(&engines.scratch);
    assert!(!saved.contains("antigravity"), "{saved}");
}

#[test]
fn a_bot_session_refuses_a_model_of_another_agent() {
    let scratch = Scratch::new("eng-bot");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let started = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    let session = started["sessionId"].as_str().unwrap();
    client.send(&relay::attach(session)).unwrap();
    next(&client, "snapshot");
    let choice = relay::request(session, "m", set_model("claude-code/opus"));
    let refusal = refused(&client, &choice);
    assert_eq!(refusal["id"], "m");
    assert_eq!(
        refusal["message"],
        "a bot session runs only on Gentle Shell"
    );
}
