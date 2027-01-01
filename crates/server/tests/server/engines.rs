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
/// `mode-NAME`, the permission mode it starts in; `chosen-NAME` (JSON in a
/// string), the one it says was chosen; `hides-NAME`, it doesn't tell;
/// `mute-NAME`, it never answers a `get_messages`;
/// `more-models`, what it offers after its own;
/// `keeps-NAME`, it takes no other; `only`, the one it takes; `late`, it
/// answers that in a second; `hangs-NAME`, it never answers a `set_model`;
/// `slow-NAME`, it takes 3 s to stop, after a line in `stops`; `busy`, it
/// compacts; `none`, there is no model; `stays`, it cancels a
/// `new_session`; `moved`, the conversation it is in now; `applies`, what
/// it answers to `apply_profile`, as it goes in its line, with `slowly` in
/// 3 s; it runs then on the model of `takes`; `says-NAME`, what it prints
/// as it starts, before any answer; `mutters`, much on stderr before it
/// takes a mode; `rejects`, it doesn't know `apply_profile`;
/// `says-NAME-METHOD`, the same to another Desktop request; `emit`, what
/// the `emit` command prints. A `bash` never ends.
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
trap 'printf "%s\n" "$who" >> stops; [ -f "slow-$who" ] && sleep 3; rm -f alive; exit 0' TERM
# Nobody reads it any more.
trap 'rm -f alive; exit 1' PIPE
: > alive
if [ -z "$file" ]; then
  file=$PWD/conversation.jsonl
  [ -f unsaid ] || : > "$file"
fi
case $who in claude) provider=claude-code ;; agy) provider=antigravity ;; *) provider=openai ;; esac
case $model in */*) provider=${model%%/*}; model=${model#*/} ;; esac
if [ "$model" = unknown ]; then echo 'No models match pattern "unknown/unknown"' >&2; rm -f alive; exit 1; fi
if [ -z "$model" ] && [ -f none ]; then provider=unknown; model=unknown; fi
[ -n "$model" ] || model=first
held= now= began=
answer() {
  printf '{"type":"response","id":"%s","command":"%s","success":true,"data":%s}\n' "$1" "$2" "$3"
}
desktop() {
  request=$(printf '%s' "$line" | sed -n 's/.*\\"requestId\\":\\"\([^\\]*\)\\".*/\1/p')
  # As Gentle Shell: the command says it, and then it ended.
  printf '{"type":"extension_ui_request","id":"d","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"requestId\\":\\"%s\\",%s}"]}\n' "$request" "$1"
  answer "$id" prompt '{"disposition":"handled"}'
}
while IFS= read -r line; do
  printf '%s %s\n' "$who" "$line" >> lines
  if [ -z "$began" ]; then began=1; cat "says-$who" 2>/dev/null; fi
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *extension_ui_response*)
      case "$held$line" in
        {*) ;;
        *'"value":"Open"'*) answer "$held" set_model "{\"id\":\"$model\",\"provider\":\"$provider\"}" ;;
        *) printf 'agent-rpc: it was not opened\n' >&2; rm -f alive; exit 1 ;;
      esac ;;
    *'"type":"get_messages"'*) [ -f "mute-$who" ] || answer "$id" get_messages '{"messages":[{"role":"user","content":"hello"}]}' ;;
    *'"type":"get_state"'*)
      [ -f moved ] && file=$PWD/$(cat moved)
      if [ -f taken ]; then model=$(cat taken); rm -f taken; fi
      answer "$id" get_state "{\"isStreaming\":false,\"isCompacting\":$([ -f busy ] && echo true || echo false),\"sessionFile\":\"$file\",\"model\":{\"id\":\"$model\",\"provider\":\"$provider\"}}" ;;
    *'"type":"set_model"'*)
      rm -f taken
      model=$(printf '%s' "$line" | sed -n 's/.*"modelId":"\([^"]*\)".*/\1/p')
      provider=$(printf '%s' "$line" | sed -n 's/.*"provider":"\([^"]*\)".*/\1/p')
      if [ -f "refuses-$model" ]; then
        printf '{"type":"response","id":"%s","command":"set_model","success":false,"error":"Model not found: %s"}\n' "$id" "$model"
      elif [ -f "hangs-$who" ]; then :
      elif [ -f "asks-$who" ]; then
        held=$id
        printf '{"type":"extension_ui_request","id":"trust","method":"select","title":"Trust?","options":["Open","No"]}\n'
      else
        answer "$id" set_model "{\"id\":\"$model\",\"provider\":\"$provider\"}"
      fi ;;
    *gentle:desktop*get_permission_mode*)
      mode=$now more=
      [ -n "$mode" ] || mode=$(cat "mode-$who" 2>/dev/null || echo normal)
      [ -f "chosen-$who" ] && more="$more,\\\"chosen_mode\\\":$(cat "chosen-$who")"
      if [ -f "hides-$who" ]; then desktop '\"ok\":false'
      else desktop "\\\"ok\\\":true,\\\"data\\\":{\\\"mode\\\":\\\"$mode\\\",\\\"default_mode\\\":\\\"normal\\\"$more}"; fi ;;
    *gentle:desktop*set_permission_mode*)
      if [ -f mutters ]; then rm mutters; yes x | head -n 60000 >&2; fi
      mode=$(printf '%s' "$line" | sed -n 's/.*\\"mode\\":\\"\([^\\]*\)\\".*/\1/p')
      if [ -f late ]; then
        (sleep 1
          if [ -f "keeps-$who" ]; then
            printf '%s refused the mode\n' "$who" >> lines
            desktop '\"ok\":false'
          else
            printf '%s took the mode\n' "$who" >> lines; printf '%s' "$mode" > "mode-$who"
            desktop "\\\"ok\\\":true,\\\"data\\\":{\\\"mode\\\":\\\"$mode\\\",\\\"persisted\\\":false}"
          fi) &
      elif [ -f only ] && [ "$mode" != "$(cat only)" ] || [ -f "keeps-$who" ] || [ "$who $mode" = 'agy super-yolo' ]; then
        desktop '\"ok\":false,\"error\":{\"code\":\"x\",\"message\":\"not here\"}'
      else now=$mode; desktop "\\\"ok\\\":true,\\\"data\\\":{\\\"mode\\\":\\\"$mode\\\",\\\"persisted\\\":false}"; fi ;;
    *gentle:desktop*apply_profile*)
      if [ -f rejects ]; then
        printf '{"type":"response","id":"%s","command":"prompt","success":false,"error":"no such command"}\n' "$id"
        continue
      fi
      said=$(cat applies 2>/dev/null || printf '%s' '\"ok\":false')
      if [ -f slowly ]; then
        (sleep 3; [ -f takes ] && cat takes > taken; desktop "$said") &
      else desktop "$said"; fi ;;
    *gentle:desktop*)
      method=$(printf '%s' "$line" | sed -n 's/.*\\"method\\":\\"\([^\\]*\)\\".*/\1/p')
      if [ -f "says-$who-$method" ]; then desktop "$(cat "says-$who-$method")"
      else answer "$id" x '{"disposition":"handled"}'; fi ;;
    *'"type":"bash"'*) ;;
    *'"type":"get_available_models"'*)
      answer "$id" get_available_models "{\"models\":[{\"id\":\"own\",\"provider\":\"$provider\",\"name\":\"Own\"}$(cat more-models 2>/dev/null)]}" ;;
    *'"type":"new_session"'*)
      file=$PWD/another.jsonl; : > "$file"
      answer "$id" new_session "{\"cancelled\":$([ -f stays ] && echo true || echo false)}" ;;
    *'"type":"emit"'*) cat emit; answer "$id" emit '{}' ;;
    *) answer "$id" x '{"disposition":"handled"}' ;;
  esac
done
rm -f alive
"#;

pub(super) struct Engines {
    pub scratch: Scratch,
    pub client: Connection,
    pub session: String,
    pub project: PathBuf,
}

impl Engines {
    /// A session of Gentle Shell with a client on it, in a folder where the
    /// files of `with` were written first.
    pub fn new(name: &str, with: &[(&str, &str)]) -> Self {
        Self::with_env(name, with, &[])
    }

    /// The same in a server that has `env`; a name in it that ends in `_FILE`
    /// is of one in its folder.
    fn with_env(name: &str, with: &[(&str, &str)], env: &[(&str, &str)]) -> Self {
        Self::opened(name, with, env, open_attached)
    }

    /// The same, where `open` opens the session.
    pub fn opened(
        name: &str,
        with: &[(&str, &str)],
        env: &[(&str, &str)],
        open: impl FnOnce(&Scratch, &Connection) -> (String, PathBuf),
    ) -> Self {
        let scratch = Scratch::new(name);
        std::fs::create_dir_all(scratch.0.join("gentle-ai")).unwrap();
        for program in ["gentle-shell", "translator"] {
            std::fs::write(scratch.0.join(program), ENGINE).unwrap();
        }
        let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
        for (file, text) in with {
            std::fs::write(project.join(file), text).unwrap();
        }
        let mut command = scratch.command("stdio");
        for (name, value) in env {
            match name.ends_with("_FILE") {
                true => command.env(name, project.join(value)),
                false => command.env(name, value),
            };
        }
        let (client, _) = Scratch::greet(command);
        let (session, project) = open(&scratch, &client);
        Self {
            scratch,
            client,
            session,
            project,
        }
    }

    pub fn file(&self, name: &str, text: &str) {
        std::fs::write(self.project.join(name), text).unwrap();
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.project.join(name)).unwrap_or_default()
    }

    pub fn send(&self, id: &str, command: Value) {
        self.client
            .send(&relay::request(&self.session, id, command))
            .unwrap();
    }

    pub fn choose(&self, id: &str, model: &str) {
        self.send(id, set_model(model));
    }

    /// All that comes to `client` until the answer to `id`, the last. Never
    /// that the session was let go, nor an error.
    pub fn until(client: &Connection, id: &str) -> Vec<Value> {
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
    pub fn answer(&self, id: &str) -> Value {
        let mut came = Self::until(&self.client, id);
        came.pop().unwrap()["record"].take()
    }

    pub fn started(&self) -> Vec<String> {
        agents_started(&self.scratch)
    }

    /// How it starts on `model`, a session with a conversation or a `new` one.
    pub fn start_of(&self, model: &str, new: bool) -> String {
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

    pub fn entry(&self, holds: impl Fn(&Value) -> bool) -> Value {
        self.client.send(&json!({"type": "list"})).unwrap();
        entry_where(&self.client, &self.session, holds)
    }

    /// Waits until `client` is asked whether the folder is trusted.
    fn asked(client: &Connection) {
        while next(client, "event")["record"]["id"] != "trust" {}
    }

    /// Answers it, once the server has it too.
    fn trust(&self, value: &str) {
        self.entry(|entry| !entry["question"].is_null());
        let session = &self.session;
        let answer = json!({"type": "answer", "session": session, "id": "trust", "value": value});
        self.client.send(&answer).unwrap();
    }

    /// The lines that name `what`, each after who read it.
    pub fn heard(&self, what: &str) -> Vec<String> {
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

/// One that takes too long to say its conversation takes the session without a
/// snapshot: the list has it by then, and the mode is the session's.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_without_a_snapshot_is_listed_before_its_clients_are_told() {
    let engines = Engines::new("eng-mute", &[("mode-gentle-shell", "yolo")]);
    let [gentle, claude, _] = TO;
    engines.desktop("set_permission_mode", json!({"mode": "auto"}));
    assert_eq!(engines.change(claude.0, claude.1), "auto");
    engines.file("mute-gentle-shell", "");
    engines.choose("back", gentle.1);
    let mut listed = json!("claude");
    loop {
        let message = plain::first_message(&engines.client, Duration::from_secs(20)).unwrap();
        match message["type"].as_str() {
            Some("sessions") => {
                let mut sessions = message["sessions"].as_array().unwrap().iter();
                let ours = sessions.find(|listed| listed["id"] == engines.session);
                listed = ours.unwrap()["agent"].clone();
            }
            Some("agent_replaced") => break,
            Some("snapshot" | "detached") => panic!("{message}"),
            _ => {}
        }
    }
    assert_eq!(listed, Value::Null);
    assert_eq!(engines.told(gentle.0), "auto");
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
        engines.trust(answer);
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

/// What it writes is for the new one, whoever sent it and left; what only it
/// wanted to read isn't asked.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_message_whose_client_left_still_reaches_the_new_one() {
    let engines = Engines::new("eng-left", &[("asks-agy", "")]);
    let other = engines.scratch.client();
    attach_for_sweep(&other, &engines.session);
    engines.choose("m", "antigravity/gemini");
    Engines::asked(&other);
    for (id, command) in [
        ("p1", json!({"type": "prompt", "message": "kept one"})),
        ("c", json!({"type": "get_commands"})),
        ("p2", json!({"type": "prompt", "message": "kept two"})),
    ] {
        let request = relay::request(&engines.session, id, command);
        other.send(&request).unwrap();
    }
    other.send(&relay::detach(&engines.session)).unwrap();
    next(&other, "detached");
    Engines::asked(&engines.client);
    engines.trust("Open");
    assert_eq!(engines.answer("m")["success"], true);
    engines.send("g", json!({"type": "get_state"}));
    engines.answer("g");
    let kept = engines.heard("kept");
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(kept[0].starts_with("agy ") && kept[0].contains("kept one"));
    assert!(kept[1].starts_with("agy ") && kept[1].contains("kept two"));
    assert_eq!(engines.heard("get_commands"), Vec::<String>::new());
}

/// A model of the one that is left is never told to the next.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_model_held_for_the_one_left_is_refused() {
    let engines = Engines::new("eng-held", &[("asks-agy", "")]);
    engines.choose("m1", "antigravity/gemini");
    Engines::asked(&engines.client);
    engines.choose("m2", "antigravity/flash");
    engines.send("p", json!({"type": "prompt", "message": "for whoever"}));
    engines.choose("m3", "openai/gpt-9");
    let came = Engines::until(&engines.client, "p");
    let answer = |id: &str| {
        let of = |message: &&Value| message["type"] == "response" && message["id"] == id;
        let answer = came.iter().find(of);
        &answer.unwrap_or_else(|| panic!("no answer to {id}: {came:?}"))["record"]
    };
    for id in ["m1", "m2"] {
        assert_eq!(answer(id)["command"], "set_model");
        assert_eq!(answer(id)["success"], false);
        assert_eq!(answer(id)["error"], "Another model was chosen instead");
    }
    assert_eq!(answer("m3")["data"]["id"], "gpt-9");
    assert_eq!(answer("p")["success"], true);
    assert!(engines.heard("for whoever")[0].starts_with("gentle-shell "));
    assert_eq!(engines.heard("flash"), Vec::<String>::new());
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_choice_that_names_no_model_is_refused_and_stops_nothing() {
    let engines = Engines::new("eng-none", &[]);
    let given = [Value::Null, json!(""), json!(7)];
    let bad = given.iter().flat_map(|bad| {
        [
            json!({"provider": bad, "modelId": "opus"}),
            json!({"provider": "claude-code", "modelId": bad}),
        ]
    });
    let bad = bad.chain([json!({}), json!({"provider": "claude-code"})]);
    for mut choice in bad {
        choice["type"] = json!("set_model");
        engines.send("m", choice.clone());
        let record = engines.answer("m");
        assert_eq!(record["success"], false, "{choice}: {record}");
        assert_eq!(record["command"], "set_model");
        assert_eq!(record["error"], "set_model needs a provider and a modelId");
    }
    assert_eq!(engines.started(), ["--mode rpc"]);
    assert_eq!(engines.heard("set_model"), Vec::<String>::new());
    assert_eq!(engines.entry(|_| true).get("nextModel"), None);
}

/// Only the new one is told to ask when nobody knows the mode.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_mode_that_is_not_known_is_not_forced_on_the_one_that_comes_back() {
    let hides = ("hides-gentle-shell", "");
    let engines = Engines::new("eng-mode", &[hides, ("refuses-opus", "")]);
    engines.choose("m1", "claude-code/opus");
    assert_eq!(engines.answer("m1")["success"], false);
    engines.send("g", json!({"type": "get_state"}));
    engines.answer("g");
    let told = engines.heard("set_permission_mode");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("claude ") && told[0].contains("normal"));
}

/// The server can't follow the one it started: it ends before another one
/// opens the conversation.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_cannot_be_followed_is_ended() {
    let env = [("GENTLE_SHELL_SERVER_TEST_UNFOLLOWED_FILE", "unfollowed")];
    let engines = Engines::with_env("eng-alone", &[("slow-claude", "")], &env);
    waiting_for_its_file(&engines.scratch);
    engines.file("unfollowed", "");
    engines.choose("m", "claude-code/opus");
    assert_eq!(engines.answer("m")["success"], false);
    assert_eq!(running_agents(&engines.scratch), 1);
    assert_eq!(engines.read("overlaps"), "");
    // The same when it wakes.
    quiet();
    hibernated(&engines.client, &engines.session);
    engines.file("unfollowed", "");
    let ask = relay::request(&engines.session, "w", json!({"type": "get_state"}));
    refused(&engines.client, &ask);
    assert_eq!(running_agents(&engines.scratch), 0);
    engines.send("w", json!({"type": "get_state"}));
    engines.answer("w");
    assert_eq!(engines.read("overlaps"), "");
    // When it is started again it sleeps, and what is asked wakes it.
    engines.desktop("set_permission_mode", json!({"mode": "auto"}));
    let folder = engines.project.to_str().unwrap();
    let file = engines.project.join("conversation.jsonl");
    let restart = relay::restart(&engines.session, folder, None, file.to_str());
    let why = "a test doesn't let it be followed";
    engines.file("unfollowed", "");
    assert_eq!(refused(&engines.client, &restart)["message"], why);
    engines.entry(|entry| entry["hibernated"] == true);
    assert_eq!(running_agents(&engines.scratch), 0);
    attach_for_sweep(&engines.client, &engines.session);
    engines.send("s", json!({"type": "get_state"}));
    engines.answer("s");
    assert_eq!(engines.told("gentle-shell"), "auto");
    assert_eq!(engines.read("overlaps"), "");
    // A new one is there, asleep.
    engines.file("unfollowed", "");
    let open = relay::open("o2", folder);
    assert_eq!(refused(&engines.client, &open)["message"], why);
    let sleeps = |entry: &Value| entry["id"] != *engines.session && entry["hibernated"] == true;
    engines.client.send(&json!({"type": "list"})).unwrap();
    while !(next(&engines.client, "sessions")["sessions"]
        .as_array()
        .unwrap())
    .iter()
    .any(sleeps)
    {}
    assert_eq!(running_agents(&engines.scratch), 1);
}

/// Without a provider Gentle Shell says a model that it doesn't take.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_without_models_comes_back_and_the_reason_is_the_first() {
    let fails = ("fails-claude", "agent-rpc: claude is not signed in\n");
    let engines = Engines::new("eng-bare", &[("none", ""), fails]);
    engines.choose("m", "claude-code/opus");
    let record = engines.answer("m");
    assert_eq!(record["error"], "claude is not signed in", "{record}");
    let file = engines.project.join("conversation.jsonl");
    let back = format!("--mode rpc --session {}", file.display());
    assert_eq!(engines.started().last(), Some(&back));
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    assert_eq!(engines.answer("p")["success"], true);
}

/// Neither the one that is left nor the one that was tried still writes when
/// the next server starts.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_server_that_stops_waits_for_the_ones_of_a_change() {
    for (name, slow, model) in [
        ("eng-stop-old", "gentle-shell", "claude-code/opus"),
        ("eng-stop-new", "agy", "antigravity/gemini"),
    ] {
        let slow_file = format!("slow-{slow}");
        let engines = Engines::new(name, &[("asks-agy", ""), (&slow_file, "")]);
        waiting_for_its_file(&engines.scratch);
        quiet();
        engines.choose("m", model);
        if slow == "agy" {
            Engines::asked(&engines.client);
            engines.choose("m2", "openai/gpt-9");
        }
        while !engines.read("stops").contains(slow) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let Engines {
            scratch,
            client,
            session,
            project,
        } = engines;
        let (client, _) = restart_activation_server(&scratch, client);
        attach_for_sweep(&client, &session);
        let overlaps = std::fs::read_to_string(project.join("overlaps"));
        assert_eq!(overlaps.unwrap_or_default(), "", "{slow}");
        assert_eq!(running_agents(&scratch), 1);
    }
}

/// It compacts by itself, and no event said so.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_change_waits_for_what_only_the_state_says() {
    let engines = Engines::new("eng-busy", &[("busy", "")]);
    quiet();
    engines.choose("m", "claude-code/opus");
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(engines.started(), ["--mode rpc"]);
    engines.entry(|entry| entry["nextModel"] == "claude-code/opus");
    engines.send("p", json!({"type": "prompt", "message": "meanwhile"}));
    assert_eq!(engines.answer("p")["success"], true);
    assert!(engines.heard("meanwhile")[0].starts_with("gentle-shell "));
    std::fs::remove_file(engines.project.join("busy")).unwrap();
    assert_eq!(engines.answer("m")["success"], true);
}

/// Its connection has other sessions, and this one can be stopped.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn nothing_else_waits_for_a_change_that_waits() {
    let engines = Engines::new("eng-stall", &[]);
    let second = engines.scratch.0.join("second");
    std::fs::create_dir_all(&second).unwrap();
    let second = std::fs::canonicalize(second).unwrap();
    let open = relay::open("o2", second.to_str().unwrap());
    engines.client.send(&open).unwrap();
    let opened = next(&engines.client, "opened");
    let other = opened["session"].as_str().unwrap();
    engines.client.send(&relay::attach(other)).unwrap();
    next(&engines.client, "snapshot");
    engines.send("b", json!({"type": "bash", "command": "sleep 600"}));
    engines.choose("m", "claude-code/opus");
    let start = std::time::Instant::now();
    let mut slowest = Duration::ZERO;
    for n in 0.. {
        if start.elapsed() > Duration::from_secs(5) {
            break;
        }
        let asked = std::time::Instant::now();
        let abort = json!({"type": "abort"});
        engines.send(&format!("a{n}"), abort);
        let state = json!({"type": "get_state"});
        let request = relay::request(other, &format!("o{n}"), state);
        engines.client.send(&request).unwrap();
        let mut left = vec![format!("a{n}"), format!("o{n}")];
        while !left.is_empty() {
            let answer = next(&engines.client, "response");
            left.retain(|id| answer["id"] != **id);
        }
        slowest = slowest.max(asked.elapsed());
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(slowest < Duration::from_millis(900), "{slowest:?}");
    engines.entry(|entry| entry["nextModel"] == "claude-code/opus");
    assert_eq!(engines.started().len(), 2);
}

/// One let in from the tailnet reads why, and not what the owner's programs
/// print.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn each_client_is_told_why_as_far_as_it_may_read() {
    let scratch = Scratch::new("eng-guest");
    for program in ["gentle-shell", "translator"] {
        std::fs::write(scratch.0.join(program), ENGINE).unwrap();
    }
    let project = scratch.0.join("project");
    std::fs::write(project.join("fails-claude"), "agent-rpc: owner@mail\n").unwrap();
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 8);
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .arg("--tailnet-allow-identified")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let owner = scratch.client();
    let (session, _) = open_attached(&scratch, &owner);
    let (guest, _) = dial_tailnet(port).unwrap();
    attach_for_sweep(&guest, &session);
    let commands = json!({"type": "get_commands"});
    for (chooser, other) in [(&owner, &guest), (&guest, &owner)] {
        quiet();
        let choice = relay::request(&session, "m", set_model("claude-code/opus"));
        chooser.send(&choice).unwrap();
        // The list says it, so what comes now is held.
        entry_where(other, &session, |entry| !entry["nextModel"].is_null());
        other
            .send(&relay::request(&session, "c", commands.clone()))
            .unwrap();
        let mut errors = Vec::new();
        for (client, id) in [(chooser, "m"), (other, "c")] {
            let mut came = Engines::until(client, id);
            let error = came.pop().unwrap()["record"]["error"].take();
            errors.push((std::ptr::eq(client, &owner), error));
        }
        for (is_owner, error) in errors {
            let why = if is_owner {
                "owner@mail"
            } else {
                "the agent exited with code 1"
            };
            assert_eq!(error, why);
        }
    }
}

/// The first is still starting, and waits for the user.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_second_model_of_the_one_that_starts_is_tried_by_itself() {
    let engines = Engines::new("eng-same", &[("asks-agy", "")]);
    engines.choose("m1", "antigravity/slow");
    Engines::asked(&engines.client);
    std::fs::remove_file(engines.project.join("asks-agy")).unwrap();
    engines.choose("m2", "antigravity/good");
    let came = Engines::until(&engines.client, "m2");
    let first = came.iter().find(|message| message["id"] == "m1").unwrap();
    assert_eq!(
        first["record"]["error"], "Another model was chosen instead",
        "{first}"
    );
    let record = &came.last().unwrap()["record"];
    assert_eq!(record["data"]["id"], "good", "{record}");
    let start = engines.start_of("antigravity/good", false);
    assert_eq!(engines.started().last(), Some(&start));
    assert_eq!(engines.read("overlaps"), "");
}

impl Engines {
    /// Asks Desktop's `method`; its data.
    pub fn desktop(&self, method: &str, params: Value) -> Value {
        let payload = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": method,
            "method": method, "params": params});
        let ask = relay::desktop(&self.session, method, &payload.to_string());
        self.client.send(&ask).unwrap();
        loop {
            let event = next(&self.client, "event");
            let line = event["record"]["widgetLines"][0].as_str().unwrap_or("{}");
            let mut said: Value = serde_json::from_str(line).unwrap();
            if said["requestId"] == method {
                assert_eq!(said["ok"], true, "{said}");
                return said["data"].take();
            }
        }
    }

    /// The model `model` runs it now, whose agent is `name`: the mode it was
    /// told, which is the one it says.
    fn change(&self, name: &str, model: &str) -> String {
        self.choose(model, model);
        let record = self.answer(model);
        assert_eq!(record["success"], true, "{model}: {record}");
        self.told(name)
    }

    pub fn told(&self, name: &str) -> String {
        let said = self.desktop("get_permission_mode", json!({}))["mode"].take();
        let told = self.heard("set_permission_mode").pop().unwrap();
        assert!(told.starts_with(&format!("{name} ")), "{told}");
        let mode = said.as_str().unwrap();
        assert!(told.contains(&format!(r#"\"mode\":\"{mode}\""#)), "{told}");
        mode.into()
    }

    /// What its agent, `name`, was told last that was allowed.
    fn granted(&self, name: &str) -> Option<Value> {
        let told = self.heard("allow_for_session").pop()?;
        let told = told.strip_prefix(&format!("{name} "))?;
        let told: Value = serde_json::from_str(told).unwrap();
        let payload = told["message"].as_str().unwrap();
        let payload = &payload[payload.find('{').unwrap()..];
        let mut payload: Value = serde_json::from_str(payload).unwrap();
        Some(payload["params"]["grants"].take())
    }

    /// Its agent prints `records`.
    pub(super) fn emit(&self, id: &str, records: &[Value]) {
        let lines = records.iter().map(|record| format!("{record}\n"));
        self.file("emit", &lines.collect::<String>());
        self.send(id, json!({"type": "emit"}));
        self.answer(id);
    }

    /// Gentle Shell asks as `id` about `command`, and then says something.
    fn guards(&self, id: &str, command: &str) {
        let start = json!({"type": "tool_execution_start", "toolCallId": id,
            "toolName": "bash", "args": {"command": command}});
        let shown = command.split_whitespace().collect::<Vec<_>>().join(" ");
        let question = json!({"type": "extension_ui_request", "id": id, "method": "select",
            "title": format!("Allow guarded git push?\n{shown}"),
            "options": ["Allow once", "Allow for this session", "Deny"]});
        self.emit(&format!("e{id}"), &[start, question]);
    }

    /// The command of the question `id` ended.
    fn ran(&self, id: &str) {
        let end = json!({"type": "tool_execution_end", "toolCallId": id, "toolName": "bash"});
        self.emit(&format!("r{id}"), &[end]);
    }

    pub fn sleep(&self) {
        waiting_for_its_file(&self.scratch);
        quiet();
        hibernated(&self.client, &self.session);
    }

    /// The same session in a server that starts now.
    pub fn restart(self) -> Self {
        let (client, _) = restart_activation_server(&self.scratch, self.client);
        attach_for_sweep(&client, &self.session);
        Self { client, ..self }
    }
}

const TO: [(&str, &str); 3] = [
    ("gentle-shell", "openai/gpt-9"),
    ("claude", "claude-code/opus"),
    ("agy", "antigravity/gemini"),
];

/// Every mode, from each of them to each other.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn the_mode_of_a_session_is_the_same_in_every_direction() {
    let modes = ["normal", "auto", "yolo", "super-yolo"];
    std::thread::scope(|scope| {
        for mode in modes {
            scope.spawn(move || {
                // The user's default isn't this session's.
                let default = ("mode-gentle-shell", "yolo");
                let engines = Engines::new(&format!("eng-mode-{mode}"), &[default]);
                engines.desktop("set_permission_mode", json!({"mode": mode}));
                for to in [1, 2, 1, 0, 2, 0] {
                    let (name, model) = TO[to];
                    // Antigravity has the nearest that isn't freer.
                    let runs = match (name, mode) {
                        ("agy", "super-yolo") => "yolo",
                        _ => mode,
                    };
                    assert_eq!(engines.change(name, model), runs, "{mode} to {name}");
                }
                assert_eq!(engines.read("overlaps"), "");
            });
        }
    });
}

/// What it runs in is the session's, also when it is the user's default; a
/// freer mode after "Allow for this session" isn't.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_mode_nobody_chose_here_is_not_lost_nor_widened() {
    let default = ("mode-gentle-shell", "auto");
    let engines = Engines::new("eng-default", &[default]);
    let [gentle, claude, agy] = TO;
    assert_eq!(engines.change(claude.0, claude.1), "auto");

    let with = [default, ("mode-claude", "yolo"), ("chosen-claude", "null")];
    let engines = Engines::new("eng-freer", &with);
    engines.desktop("set_permission_mode", json!({"mode": "normal"}));
    engines.change(claude.0, claude.1);
    let event = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event",
        "event": "permission_mode_changed", "data": {"mode": "yolo", "source": "external"}});
    let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
        "widgetKey": "gentle-desktop-rpc", "widgetLines": [event.to_string()]});
    engines.emit("e", &[widget]);
    assert_eq!(engines.change(agy.0, agy.1), "normal");
    // What the user chooses in it is the session's from then on.
    engines.desktop("set_permission_mode", json!({"mode": "yolo"}));
    assert_eq!(engines.change(gentle.0, gentle.1), "yolo");
}

/// "Allow for this session", with what each of them can express.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn what_was_allowed_for_the_session_goes_on_as_that() {
    let engines = Engines::new("eng-allow", &[]);
    let [gentle, claude, agy] = TO;
    let answer = |engines: &Engines, id: &str, value: &str| {
        let session = &engines.session;
        let answer = json!({"type": "answer", "session": session, "id": id, "value": value});
        engines.client.send(&answer).unwrap();
        next(&engines.client, "resolved");
    };
    engines.guards("q1", "git push  origin main");
    engines.entry(|entry| !entry["question"].is_null());
    answer(&engines, "q1", "Allow for this session");
    engines.ran("q1");
    engines.guards("q2", "git push origin other");
    engines.entry(|entry| !entry["question"].is_null());
    answer(&engines, "q2", "Allow once");
    engines.ran("q2");
    let push = json!({"command": "git push  origin main"});
    assert_eq!(engines.change(claude.0, claude.1), "normal", "never yolo");
    assert_eq!(engines.granted("claude"), Some(json!([push])));

    // Claude's edits, and what only claude understands.
    let theirs = json!([{"claude": [{"type": "setMode"}]}, {"folder": "/w"}]);
    let event = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event",
        "event": "allowed_for_session", "data": {"grants": theirs}});
    let widget = json!({"type": "extension_ui_request", "id": "w", "method": "setWidget",
        "widgetKey": "gentle-desktop-rpc", "widgetLines": [event.to_string()]});
    engines.emit("e", &[widget]);
    let all = json!([push, theirs[0], theirs[1]]);
    assert_eq!(engines.change(agy.0, agy.1), "normal", "never yolo");
    assert_eq!(engines.granted("agy"), Some(all.clone()));

    // Also in one that can't have the model, asleep, and in a new server.
    engines.file("refuses-opus", "");
    engines.choose("no", claude.1);
    assert_eq!(engines.answer("no")["success"], false);
    engines.told("agy");
    assert_eq!(engines.granted("agy"), Some(all.clone()));
    std::fs::remove_file(engines.project.join("refuses-opus")).unwrap();
    let engines = engines.restart();
    engines.told("agy");
    assert_eq!(engines.granted("agy"), Some(all));
    engines.sleep();
    assert_eq!(engines.change(gentle.0, gentle.1), "normal");

    // Gentle Shell can only ask: it is answered for the user, to the letter.
    engines.guards("q3", "git push  origin main");
    let answered = engines.heard("extension_ui_response").pop().unwrap();
    // Its own "for this session" would allow others like it.
    assert!(answered.contains("q3") && answered.contains("Allow once"));
    engines.ran("q3");
    assert!(engines.entry(|_| true)["question"].is_null());
    for (id, other) in [
        ("q4", "git push\norigin main"),
        ("q5", "git push -u origin main"),
    ] {
        engines.guards(id, other);
        engines.entry(|entry| !entry["question"].is_null());
        answer(&engines, id, "Deny");
        engines.ran(id);
    }

    // The mode the user chooses is the last word on what claude's was.
    engines.desktop("set_permission_mode", json!({"mode": "normal"}));
    engines.change(claude.0, claude.1);
    assert_eq!(engines.granted("claude"), Some(json!([push])));
}

/// Nobody is woken to say it.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn the_mode_goes_on_from_a_session_that_sleeps() {
    for (at, (name, _)) in TO.into_iter().enumerate() {
        let default = ("mode-gentle-shell", "yolo");
        let engines = Engines::new(&format!("eng-asleep-{name}"), &[default]);
        engines.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
        if at > 0 {
            engines.change(name, TO[at].1);
        }
        engines.sleep();
        let started = engines.started().len();
        let (next, model) = TO[(at + 1) % 3];
        let nearest = |name| if name == "agy" { "yolo" } else { "super-yolo" };
        assert_eq!(engines.change(next, model), nearest(next));
        assert_eq!(engines.started().len(), started + 1);
        // It is as well when it only sleeps, and in a new server.
        engines.sleep();
        assert_eq!(engines.told(next), nearest(next));
        let engines = engines.restart();
        assert_eq!(engines.told(next), nearest(next));
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_comes_back_has_the_mode_it_had() {
    let with = [("mode-gentle-shell", "yolo"), ("keeps-claude", "")];
    let engines = Engines::new("eng-back", &with);
    for (mode, model) in [
        ("normal", "claude-code/opus"),
        ("super-yolo", "claude-code/opus"),
    ] {
        engines.desktop("set_permission_mode", json!({"mode": mode}));
        engines.choose("m", model);
        let error = engines.answer("m")["error"].take();
        let why = format!("it refused the permission mode {mode}: not here");
        assert_eq!(error, why);
        assert_eq!(engines.told("gentle-shell"), mode);
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_refuses_the_mode_is_left() {
    let engines = Engines::new("eng-keeps", &[("keeps-claude", "")]);
    engines.choose("m", "claude-code/opus");
    let record = engines.answer("m");
    assert_eq!(record["success"], false, "{record}");
    assert_eq!(
        record["error"],
        "it refused the permission mode normal: not here"
    );
    let start = engines.start_of("openai/first", false);
    assert_eq!(engines.started().last(), Some(&start));
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_restart_refuses_the_choice_that_waits() {
    let start = "{\"type\":\"agent_start\"}\n";
    let engines = Engines::new("eng-anew", &[("emit", start)]);
    engines.send("s", json!({"type": "emit"}));
    engines.answer("s");
    engines.choose("m", "claude-code/opus");
    engines.entry(|entry| !entry["nextModel"].is_null());
    let folder = engines.project.to_str().unwrap();
    let restart = relay::restart(&engines.session, folder, None, None);
    engines.client.send(&restart).unwrap();
    let refused = next(&engines.client, "response");
    assert_eq!(refused["id"], "m");
    assert_eq!(refused["record"]["error"], "the session was started again");
    next(&engines.client, "detached");
    engines.entry(|entry| entry.get("nextModel").is_none());
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(engines.started(), ["--mode rpc", "--mode rpc"]);
}

/// Two minutes, here two seconds; not while it waits for the user.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_does_not_answer_is_left_unless_it_asks() {
    let env = [("GENTLE_SHELL_SERVER_TEST_START_SECS", "2")];
    let with = [("hangs-claude", ""), ("asks-agy", "")];
    let engines = Engines::with_env("eng-slow", &with, &env);
    engines.choose("m1", "claude-code/opus");
    let record = engines.answer("m1");
    assert_eq!(record["error"], "it did not answer in time", "{record}");
    assert_eq!(engines.read("overlaps"), "");
    engines.entry(|entry| entry.get("agent").is_none() && entry["state"] == "idle");
    engines.choose("m2", "antigravity/gemini");
    Engines::asked(&engines.client);
    std::thread::sleep(Duration::from_secs(4));
    engines.trust("Open");
    assert_eq!(engines.answer("m2")["success"], true);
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
    // It is listed before the new process says how it was started.
    let limit = std::time::Instant::now() + Duration::from_secs(20);
    while engines.started().len() < 3 && std::time::Instant::now() < limit {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(engines.started().len(), 3);
    assert!(engines.started()[2].starts_with("--mode rpc"));
    assert_eq!(engines.read("overlaps"), "");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_session_that_cannot_go_back_says_so_and_starts_again() {
    let engines = Engines::new("eng-lost", &[("fails-claude", "agent-rpc: no claude\n")]);
    engines.file("fails-gentle-shell", "no node\n");
    engines.choose("m", "claude-code/opus");
    // Why the change failed, and then that nothing is left.
    let refused = next(&engines.client, "response");
    assert_eq!(refused["id"], "m");
    assert_eq!(refused["record"]["error"], "no claude", "{refused}");
    let gone = next(&engines.client, "detached");
    assert_eq!(gone["exitCode"], 1, "{gone}");
    assert_eq!(gone["stderr"], json!(["no node"]), "{gone}");
    let entry = engines.entry(|entry| entry["state"] == "error");
    assert_eq!(entry.get("hibernated"), None, "{entry}");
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
    let Engines {
        scratch,
        client,
        session,
        ..
    } = engines;
    let (client, _) = restart_activation_server(&scratch, client);
    let snapshot = attach_for_sweep(&client, &session);
    assert_eq!(snapshot["state"]["model"]["provider"], "openai");
    assert!(agents_started(&scratch)[2].starts_with("--mode rpc --session "));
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

/// Gentle Shell went to another conversation by itself (`/new`), in a mode of
/// its own: a change right after keeps that one.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_new_conversation_keeps_the_mode_it_is_in() {
    let engines = Engines::new("eng-moved", &[("mode-gentle-shell", "auto")]);
    waiting_for_its_file(&engines.scratch);
    engines.file("other.jsonl", "");
    engines.file("moved", "other.jsonl");
    engines.choose("m", "claude-code/opus");
    assert_eq!(engines.answer("m")["success"], true);
    assert_eq!(engines.told("claude"), "auto");
    assert!(engines.started()[1].contains("other.jsonl"));
}

/// Only the permission mode's own answers say it: `apply_profile` ("Use in
/// this session") has a `mode` too.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn the_mode_of_a_profile_is_not_the_permission_mode() {
    let engines = Engines::new("eng-profile", &[("mode-gentle-shell", "yolo")]);
    engines.desktop("set_permission_mode", json!({"mode": "normal"}));
    for mode in ["session", "default"] {
        let said = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "response",
            "requestId": "relay-9-desktop-1", "ok": true,
            "data": {"profile": "work", "mode": mode, "status": "applied", "notes": []}});
        engines.emit(
            "e",
            &[json!({"type": "extension_ui_request", "id": "w",
            "method": "setWidget", "widgetKey": "gentle-desktop-rpc",
            "widgetLines": [said.to_string()]})],
        );
        engines.sleep();
        assert_eq!(engines.told("gentle-shell"), "normal", "{mode}");
    }
    assert_eq!(engines.change("claude", "claude-code/opus"), "normal");
}

/// Gentle Shell takes "for this session" as every push of that kind.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_command_allowed_elsewhere_is_answered_once_each_time() {
    let engines = Engines::new("eng-once", &[]);
    engines.change("claude", "claude-code/opus");
    let event = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event",
        "event": "allowed_for_session", "data": {"grants": [{"command": "git push origin main"}]}});
    engines.emit(
        "e",
        &[json!({"type": "extension_ui_request", "id": "w",
        "method": "setWidget", "widgetKey": "gentle-desktop-rpc",
        "widgetLines": [event.to_string()]})],
    );
    engines.change("gentle-shell", "openai/gpt-9");
    engines.guards("q", "git push origin main");
    assert!(engines.answered_itself("q"));
    let answered = engines.heard("extension_ui_response").pop().unwrap();
    assert!(answered.contains("Allow once"), "{answered}");
}

/// Its default may be freer than the session's mode.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_refuses_the_mode_as_it_wakes_does_not_go_on_in_its_default() {
    let engines = Engines::new("eng-wake", &[("mode-gentle-shell", "yolo")]);
    engines.desktop("set_permission_mode", json!({"mode": "normal"}));
    engines.sleep();
    engines.file("keeps-gentle-shell", "");
    let prompt = json!({"type": "prompt", "message": "go on"});
    engines
        .client
        .send(&relay::request(&engines.session, "p", prompt))
        .unwrap();
    next(&engines.client, "error");
    assert_eq!(engines.heard("go on"), Vec::<String>::new());
    assert!(saved_sessions(&engines.scratch).contains(r#""permissionMode":"normal""#));
}

/// What was allowed is of the conversation it was allowed in, from its first
/// turn on.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_new_conversation_starts_with_nothing_allowed() {
    let engines = Engines::new("eng-another", &[]);
    waiting_for_its_file(&engines.scratch);
    engines.allows("q1", "git push origin main");
    // One that is cancelled leaves it where it was.
    engines.file("stays", "");
    engines.send("c", json!({"type": "new_session"}));
    engines.answer("c");
    engines.guards("q", "git push origin main");
    assert!(engines.answered_itself("q"));
    std::fs::remove_file(engines.project.join("stays")).unwrap();
    engines.send("n", json!({"type": "new_session"}));
    assert_eq!(engines.answer("n")["success"], true);
    engines.guards("q2", "git push origin main");
    assert!(!engines.answered_itself("q2"));
}

impl Engines {
    /// The user allows `command`, that Gentle Shell asks about as `id`, for
    /// the session.
    fn allows(&self, id: &str, command: &str) {
        self.guards(id, command);
        self.entry(|entry| !entry["question"].is_null());
        let allow = json!({"type": "answer", "session": self.session, "id": id,
            "value": "Allow for this session"});
        self.client.send(&allow).unwrap();
        next(&self.client, "resolved");
        self.ran(id);
    }

    /// Whether the question `id` of Gentle Shell was answered for the user,
    /// or is one for them.
    fn answered_itself(&self, id: &str) -> bool {
        loop {
            if self.entry(|_| true)["question"]["id"] == id {
                return false;
            }
            let answers = self.heard("extension_ui_response");
            if answers
                .iter()
                .any(|line| line.contains(&format!("\"{id}\"")))
            {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// The same words do something else there.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_command_allowed_in_a_folder_is_asked_in_another() {
    let engines = Engines::new("eng-folder", &[]);
    waiting_for_its_file(&engines.scratch);
    engines.allows("q1", "git push origin main");
    let other = engines.project.join("other");
    std::fs::create_dir(&other).unwrap();
    let file = engines.project.join("conversation.jsonl");
    for (at, (folder, asked)) in [(&engines.project, false), (&other, true)]
        .into_iter()
        .enumerate()
    {
        let restart = relay::restart(
            &engines.session,
            folder.to_str().unwrap(),
            None,
            file.to_str(),
        );
        engines.client.send(&restart).unwrap();
        next(&engines.client, "detached");
        engines
            .client
            .send(&relay::attach(&engines.session))
            .unwrap();
        next(&engines.client, "snapshot");
        // The stand-in writes in the folder where it runs.
        let engines = Engines {
            scratch: Scratch(engines.scratch.0.clone()),
            client: engines.scratch.client(),
            session: engines.session.clone(),
            project: folder.clone(),
        };
        attach_for_sweep(&engines.client, &engines.session);
        let id = format!("q2{at}");
        engines.guards(&id, "git push origin main");
        assert_eq!(engines.answered_itself(&id), !asked, "{folder:?}");
        std::mem::forget(engines);
    }
}

/// Its extensions can write any widget.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn gentle_shell_does_not_say_what_was_allowed_for_the_session() {
    let engines = Engines::new("eng-widget", &[]);
    let event = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event",
        "event": "allowed_for_session", "data": {"grants": [{"folder": "/"}]}});
    engines.emit(
        "e",
        &[json!({"type": "extension_ui_request", "id": "w",
        "method": "setWidget", "widgetKey": "gentle-desktop-rpc",
        "widgetLines": [event.to_string()]})],
    );
    engines.change("claude", "claude-code/opus");
    assert_eq!(engines.granted("claude"), None);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn no_client_says_what_was_allowed_for_the_session() {
    let engines = Engines::new("eng-client", &[]);
    engines.change("claude", "claude-code/opus");
    let payload = json!({"schema": "gentle-shell.desktop-rpc/v1", "requestId": "a",
        "method": "allow_for_session", "params": {"grants": [{"folder": "/"}]}});
    let ask = relay::desktop(&engines.session, "a", &payload.to_string());
    engines.client.send(&ask).unwrap();
    let error = next(&engines.client, "error");
    assert_eq!(
        error["message"],
        "only the server says what was allowed for the session"
    );
    assert_eq!(engines.granted("claude"), None);
}

/// Nobody reads the mode it starts in, nor sends it anything in that one.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_wakes_takes_the_mode_before_anything_else() {
    let engines = Engines::new("eng-first", &[("mode-gentle-shell", "yolo")]);
    engines.desktop("set_permission_mode", json!({"mode": "auto"}));
    engines.sleep();
    engines.file("late", "");
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    let mode = engines.desktop("get_permission_mode", json!({}));
    assert_eq!(mode["mode"], "auto");
    let lines = engines.read("lines");
    let at = |what: &str| lines.lines().position(|line| line.contains(what)).unwrap();
    assert!(at("took the mode") < at("go on"), "{lines}");
}

/// The refusal of the one before it comes when the next one already runs.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_started_again_takes_the_mode_though_the_one_before_refused_it() {
    let engines = Engines::new("eng-late", &[("mode-gentle-shell", "yolo")]);
    engines.desktop("set_permission_mode", json!({"mode": "auto"}));
    engines.sleep();
    engines.file("late", "");
    engines.file("keeps-gentle-shell", "");
    engines.send("w", json!({"type": "get_state"}));
    // This waits for it to wake and keeps the others waiting: the restart, and
    // after it whoever puts to sleep the one that refuses.
    engines.choose("m", "claude-code/opus");
    engines.entry(|entry| !entry["nextModel"].is_null());
    std::thread::sleep(Duration::from_millis(300));
    let folder = engines.project.to_str().unwrap();
    let file = engines.project.join("conversation.jsonl");
    let restart = relay::restart(&engines.session, folder, None, file.to_str());
    engines.client.send(&restart).unwrap();
    while engines.heard("refused the mode").is_empty() {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::remove_file(engines.project.join("keeps-gentle-shell")).unwrap();
    next(&engines.client, "detached");
    attach_for_sweep(&engines.client, &engines.session);
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    engines.answer("p");
    let lines = engines.read("lines");
    let at = |what: &str| lines.lines().position(|line| line.contains(what)).unwrap();
    assert!(at("took the mode") < at("go on"), "{lines}");
}

/// The way out when it refuses the one the session has.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_mode_chosen_for_one_that_sleeps_is_the_one_it_wakes_in() {
    let engines = Engines::new("eng-choose", &[]);
    engines.desktop("set_permission_mode", json!({"mode": "auto"}));
    engines.sleep();
    engines.file("only", "normal");
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    let error = next(&engines.client, "error");
    assert_eq!(error["id"], "p");
    assert_eq!(
        error["message"],
        "it was put to sleep again: it refused the permission mode auto: not here"
    );
    let said = engines.desktop("set_permission_mode", json!({"mode": "normal"}));
    assert_eq!(said["mode"], "normal");
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    engines.answer("p");
    assert_eq!(engines.heard("go on").len(), 1);
}

/// The one from before may be freer in its default too.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn one_that_comes_back_and_refuses_the_mode_does_not_go_on() {
    let engines = Engines::new("eng-backno", &[("mode-gentle-shell", "yolo")]);
    engines.desktop("set_permission_mode", json!({"mode": "normal"}));
    engines.file("fails-claude", "agent-rpc: no claude\n");
    engines.file("keeps-gentle-shell", "");
    engines.choose("m", "claude-code/opus");
    assert_eq!(engines.answer("m")["error"], "no claude");
    engines.entry(|entry| entry["hibernated"] == true);
    engines.send("p", json!({"type": "prompt", "message": "go on"}));
    next(&engines.client, "error");
    assert_eq!(engines.heard("go on"), Vec::<String>::new());
}

/// Gentle Shell shows a part of a long command, and more than one can be it.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_command_that_could_be_another_is_asked() {
    let engines = Engines::new("eng-part", &[]);
    let long = format!("git push origin main {}", "x".repeat(200));
    engines.allows("q1", &long);
    let start = |id: &str, tool: &str, command: &str| {
        json!({"type": "tool_execution_start", "toolCallId": id, "toolName": tool,
            "args": {"command": command}})
    };
    let end = |id: &str| json!({"type": "tool_execution_end", "toolCallId": id});
    let asks = |id: &str| {
        json!({"type": "extension_ui_request", "id": id, "method": "select",
            "title": format!("Allow guarded git push?\n{}…", &long[..179]),
            "options": ["Allow once", "Allow for this session", "Deny"]})
    };
    engines.emit("a", &[start("a", "bash", &long), asks("alone"), end("a")]);
    assert!(engines.answered_itself("alone"));
    let other = format!("{long}; git push --force");
    let both = [
        start("b", "bash", &long),
        start("c", "bash_background", &other),
        asks("both"),
    ];
    engines.emit("b", &both);
    assert!(!engines.answered_itself("both"));
    let deny = json!({"type": "answer", "session": engines.session, "id": "both",
        "value": "Deny"});
    engines.client.send(&deny).unwrap();
    next(&engines.client, "resolved");
    engines.emit("e", &[end("b"), asks("apart")]);
    assert!(!engines.answered_itself("apart"));
}

/// The user doesn't see that another program goes on. What Gentle Shell says
/// as it starts comes before any answer of it.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn what_gentle_shell_says_as_it_takes_the_place_of_another_is_not_shown() {
    let notify = |id: &str, kind: &str| {
        json!({"type": "extension_ui_request", "id": id, "method": "notify",
            "message": id, "notifyType": kind})
    };
    let says = format!("{}\n{}\n", notify("start", "info"), notify("bad", "error"));
    let engines = Engines::new("eng-quiet", &[("says-gentle-shell", &says)]);
    let shown = |came: &[Value]| -> Vec<String> {
        let records = came.iter().map(|message| &message["record"]);
        let notices = records.filter(|record| record["method"] == "notify");
        notices
            .map(|it| it["id"].as_str().unwrap().into())
            .collect()
    };
    let until = |id: &str| shown(&Engines::until(&engines.client, id));
    engines.choose("m1", "claude-code/opus");
    assert_eq!(until("m1"), [""; 0]);
    engines.choose("m2", "openai/gpt-9");
    let mut came = until("m2");
    engines.file("emit", &format!("{}\n", notify("asked", "info")));
    engines.send("e", json!({"type": "emit"}));
    came.extend(until("e"));
    assert_eq!(came, ["bad", "asked"]);
    // The same when it comes back, as the other one doesn't start.
    engines.file("fails-claude", "agent-rpc: no claude\n");
    engines.choose("m3", "claude-code/opus");
    let mut came = until("m3");
    engines.send("x", json!({"type": "x"}));
    came.extend(until("x"));
    assert_eq!(came, ["bad"]);
    // One that wakes says it.
    engines.sleep();
    engines.send("w", json!({"type": "x"}));
    assert_eq!(until("w"), ["start", "bad"]);
}

/// The server knows the mode before the user reads that it is set, though it
/// has much to do before.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_mode_is_kept_when_the_session_is_started_again_at_once() {
    let engines = Engines::new("eng-soon", &[]);
    engines.file("mutters", "");
    engines.desktop("set_permission_mode", json!({"mode": "auto"}));
    let folder = engines.project.to_str().unwrap();
    let file = engines.project.join("conversation.jsonl");
    let restart = relay::restart(&engines.session, folder, None, file.to_str());
    engines.client.send(&restart).unwrap();
    next(&engines.client, "detached");
    attach_for_sweep(&engines.client, &engines.session);
    assert_eq!(engines.told("gentle-shell"), "auto");
}
