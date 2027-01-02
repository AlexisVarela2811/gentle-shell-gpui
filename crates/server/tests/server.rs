//! The server end to end, as Gentle Shell Desktop reaches it over SSH: a
//! client runs `gentle-shell-server stdio` (here directly, as ssh would on
//! the other machine), which starts the server, and drives an agent through
//! it. The agent is a stand-in script named by `GENTLE_SHELL_BIN`.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use pi_rpc::remote::relay;
use pi_rpc::remote::{Connection, Stream, plain};
use serde_json::{Value, json};

#[path = "server/engines.rs"]
mod engines;
#[path = "server/library.rs"]
mod library;
#[path = "server/models.rs"]
mod models;
#[path = "server/profiles.rs"]
mod profiles;

const SERVER: &str = env!("CARGO_BIN_EXE_gentle-shell-server");

/// A stand-in for `gentle-shell --mode rpc`: it answers every command with
/// success, `get_messages` with one message ("hello", or `$GENTLE_UI_MODE`
/// when set, with ` prompt=<file>` when started with
/// `--append-system-prompt <file>`, or "resumed <file>" when started with
/// `--session <file>`, or a 300 KB image when its folder holds `big-image`),
/// `get_state` naming its conversation file
/// `conversation.jsonl` in its folder, `ask` with a confirm dialog whose id
/// is the command's `tag`, `run` and `settle` with a run's start and end,
/// `say` with the user's prompt "Fix the titles", `name` with the session
/// named "Auth fixes", `crash` by exiting with 3, `crash-with-stderr` by
/// writing two stderr lines and exiting with 3, `warn` by writing two stderr
/// lines, `job` with a background job
/// that runs and `jobend` with that job done, `latestart` with an
/// `agent_start` a second after it was written, `held-turn` answering at
/// once and starting only when told, `fails` with a failed
/// response, a `prompt` or `steer` whose message says `reject` with a failed
/// response and nothing else, one that says `say-emit` with the records in the
/// file `emit` of its folder, `slow` with its answer a second later, from a
/// subshell so the stand-in reads commands meanwhile, and an Agent UI event
/// with the outcome widget, its `reply` back. `no-state` makes every
/// `get_state` after it fail, and `slow-state` makes it answer two seconds
/// later from a subshell (so the stand-in reads commands meanwhile), noting
/// that read in `slow-state-read`, both to test a conversation file that
/// can't be read in time. `get_messages` gets no answer while its folder holds
/// `stall-messages`. A `startup` file in its folder is sourced before it reads
/// any command. Each start appends
/// its pid and its arguments to `agents.pids` and `agents.args` in the
/// server's state folder.
const STAND_IN: &str = r#"#!/bin/sh
message=${GENTLE_UI_MODE:-hello}
prev=
for arg; do
  [ "$prev" = --append-system-prompt ] && message="$message prompt=$arg"
  [ "$prev" = --session ] && message="resumed $arg"
  prev=$arg
done
# How the server started it, and its pid: what the tests watch its
# process tree by.
if [ -d "$GENTLE_SHELL_SERVER_DIR" ]; then
  printf '%s\n' "$$" >> "$GENTLE_SHELL_SERVER_DIR/agents.pids"
  printf '%s\n' "$*" >> "$GENTLE_SHELL_SERVER_DIR/agents.args"
fi
[ -f no-file ] || touch conversation.jsonl
if [ -f log-sleep ]; then
  trap 'printf "healthy\n" >> ../project/state-probes; exit 0' TERM
fi
if [ -f startup ]; then . ./startup; fi
while IFS= read -r line; do
  case "$line" in *extension_ui_response*) printf '%s\n' "$line" >> answers; continue ;; esac
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  tag=$(printf '%s' "$line" | sed -n 's/.*"tag":"\([^"]*\)".*/\1/p')
  data='{}'
  command=x
  case "$line" in
    *'"type":"get_messages"'*)
      command=get_messages
      if [ -f stall-messages ]; then continue; fi
      if [ -f pages ]; then
        printf '{"type":"response","id":"%s","command":"get_messages","success":true,"data":{"messages":' "$id"
        cat pages
        printf '}}\n'
        continue
      fi
      if [ -f oversized ]; then
        printf '{"type":"response","id":"%s","command":"get_messages","success":true,"data":{"messages":[{"role":"user","content":"' "$id"
        cat oversized
        printf '"},{"role":"user","content":"recent"}]}}\n'
        continue
      fi
      if [ -f big-image ]; then
        big=$(head -c 300000 /dev/zero | tr '\0' A)
        data="{\"messages\":[{\"role\":\"user\",\"content\":[{\"type\":\"image\",\"mimeType\":\"image/png\",\"data\":\"$big\"}]}]}"
      else
        data="{\"messages\":[{\"role\":\"user\",\"content\":\"$message\"}]}"
      fi ;;
    *'"type":"large-event"'*)
      printf '{"type":"message_update","content":"'
      cat oversized
      printf '"}\n' ;;
    *'"type":"large-ask"'*)
      printf '{"type":"extension_ui_request","id":"%s","method":"confirm","title":"Go?","message":"' "$tag"
      cat oversized
      printf '"}\n' ;;
    *'"type":"large-reply"'*)
      printf '{"type":"response","id":"%s","command":"large-reply","success":true,"data":"' "$id"
      cat oversized
      printf '"}\n'
      continue ;;
    *'"type":"no-state"'*) [ -d "$GENTLE_SHELL_SERVER_DIR" ] && : > "$GENTLE_SHELL_SERVER_DIR/no-state" ;;
    *'"type":"slow-state"'*) [ -d "$GENTLE_SHELL_SERVER_DIR" ] && : > "$GENTLE_SHELL_SERVER_DIR/slow-state" ;;
    *'"type":"get_state"'*)
      if [ -f stall-state ]; then
        printf 'probe\n' >> state-probes
        continue
      fi
      if [ -f "$GENTLE_SHELL_SERVER_DIR/no-state" ]; then
        printf '{"type":"response","id":"%s","command":"x","success":false,"error":"no"}\n' "$id"
        continue
      fi
      if [ -f "$GENTLE_SHELL_SERVER_DIR/slow-state" ]; then
        [ -d "$GENTLE_SHELL_SERVER_DIR" ] && : > "$GENTLE_SHELL_SERVER_DIR/slow-state-read"
        ( sleep 2; printf '{"type":"response","id":"%s","command":"x","success":true,"data":{"isStreaming":false,"sessionFile":"%s/conversation.jsonl"}}\n' "$id" "$PWD" ) &
        continue
      fi
      if [ -f emit-activity ]; then
        printf '%s\n' '{"type":"message_update","message":{"role":"assistant","content":[]}}'
      fi
      if [ -f no-file ]; then
        data='{"isStreaming":false}'
      elif [ -f agent-busy ] && IFS= read -r flag < agent-busy && [ -n "$flag" ]; then
        data="{\"$flag\":true,\"sessionFile\":\"$PWD/conversation.jsonl\"}"
      else
        name=conversation
        if [ -f file-name ]; then name=$(cat file-name); fi
        data="{\"isStreaming\":false,\"sessionFile\":\"$PWD/$name.jsonl\"}"
      fi ;;
    *'"type":"ask"'*) printf '{"type":"extension_ui_request","id":"%s","method":"confirm","title":"Go?","message":"Sure?"}\n' "$tag" ;;
    # The records in the file `emit` of its folder.
    *'"type":"emit"'*) cat emit ;;
    # Another conversation: what the one it leaves still said (`tail`), then
    # the outcome in `moved`, or that it changed.
    *'"type":"new_session"'*|*'"type":"switch_session"'*|*'"type":"fork"'*|*'"type":"clone"'*)
      command=$(printf '%s' "$line" | sed -n 's/.*"type":"\([a-z_]*\)".*/\1/p')
      if [ -f tail ]; then cat tail; fi
      if [ "$tag" = refuse ]; then
        printf '{"type":"response","id":"%s","command":"%s","success":false,"error":"no"}\n' "$id" "$command"
        continue
      fi
      data='{"cancelled":false}'
      if [ -f moved ]; then data=$(cat moved); fi ;;
    *'"type":"run"'*) printf '{"type":"agent_start"}\n' ;;
    *'"type":"settle"'*) printf '{"type":"agent_settled","aborted":false}\n' ;;
    *'"type":"latestart"'*) sleep 1; printf '{"type":"agent_start"}\n' ;;
    *'"type":"prompt"'*park-older*) older="$id"; continue ;;
    *'"type":"prompt"'*fast-newer*)
      printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{"disposition":"started"}}\n' "$id"
      printf '%s\n' '{"type":"agent_start"}' '{"type":"agent_end"}' '{"type":"agent_settled"}'
      continue ;;
    *'"type":"fail-older"'*)
      printf '{"type":"response","id":"%s","command":"prompt","success":false,"error":"preflight failed"}\n' "$older" ;;
    *'"type":"prompt"'*late-continuation*)
      ( while [ ! -f release-ack ]; do sleep .05; done
        printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{"disposition":"started"}}\n' "$id"
        while [ ! -f release-start ]; do sleep .05; done
        printf '%s\n' '{"type":"agent_start"}'
      ) &
      continue ;;
    *gentle:desktop*get_update_status*refresh*true*)
      ( while [ ! -f release-refresh ]; do sleep .05; done
        printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{"disposition":"handled"}}\n' "$id"
      ) &
      continue ;;
    *'"type":"prompt"'*say-emit*) cat emit ;;
    *'"type":"prompt"'*held-turn*)
      printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{}}\n' "$id"
      continue ;;
    *'"type":"fails"'*) printf '{"type":"response","id":"%s","command":"x","success":false,"error":"no"}\n' "$id"; continue ;;
    *'"type":"slow"'*)
      ( sleep 1; printf '{"type":"response","id":"%s","command":"x","success":true,"data":{}}\n' "$id" ) &
      continue ;;
    *'"type":"prompt"'*reject*|*'"type":"steer"'*reject*)
      printf '{"type":"response","id":"%s","command":"x","success":false,"error":"no"}\n' "$id"; continue ;;
    *'"type":"job"'*) printf '{"type":"tool_execution_end","result":{"details":{"gentleJobs":{"jobId":"j1","status":"running"}}}}\n' ;;
    *'"type":"subagent"'*) printf '{"type":"tool_execution_end","result":{"details":{"gentleAgents":{"taskId":"a1","status":"running"}}}}\n' ;;
    *'"type":"agentsays"'*) printf '{"type":"message_end","message":{"role":"custom","details":{"gentleAgents":{"taskId":"a1","kind":"query"}}}}\n' ;;
    *'"type":"agentcancel"'*) printf '%s\n' '{"type":"tool_execution_start","toolCallId":"c1","toolName":"subagent_cancel","args":{"task_id":"a1"}}' '{"type":"tool_execution_end","toolCallId":"c1","toolName":"subagent_cancel","result":{"details":{}},"isError":false}' ;;
    *'"type":"agentkept"'*) printf '%s\n' '{"type":"tool_execution_start","toolCallId":"c2","toolName":"subagent_cancel","args":{"task_id":"a1"}}' '{"type":"tool_execution_end","toolCallId":"c2","toolName":"subagent_cancel","result":{"details":{}},"isError":true}' ;;
    *'"type":"agentstopped"'*) printf '{"type":"extension_ui_request","id":"e","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"schema\\":\\"gentle-shell.desktop-rpc/v1\\",\\"kind\\":\\"event\\",\\"seq\\":1,\\"event\\":\\"agents_update\\",\\"data\\":{\\"agents\\":[{\\"id\\":\\"a1\\",\\"status\\":\\"cancelled\\"}]}}"]}\n' ;;
    *'"type":"agentstray"'*) printf '{"type":"extension_ui_request","id":"e","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"kind\\":\\"event\\",\\"event\\":\\"agents_update\\",\\"data\\":{\\"agents\\":[{\\"id\\":\\"a1\\",\\"status\\":\\"cancelled\\"}]}}"]}\n' ;;
    *'"type":"jobend"'*) printf '{"type":"tool_execution_end","result":{"details":{"gentleJobs":{"jobId":"j1","status":"completed"}}}}\n' ;;
    *gentle:desktop*switch_session*)
      request=$(printf '%s' "$line" | sed -n 's/.*\\"requestId\\":\\"\([^\\]*\)\\".*/\1/p')
      answer='\"ok\":true,\"data\":{\"id\":\"5e21\",\"changed\":true}'
      if [ -f switched ]; then answer=$(cat switched); fi
      printf '{"type":"extension_ui_request","id":"d","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"requestId\\":\\"%s\\",%s}"]}\n' "$request" "$answer" ;;
    *gentle:desktop*)
      case "$line" in *save_profile*) printf '%s\n' "$line" >> desktop-saves ;; esac
      request=$(printf '%s' "$line" | sed -n 's/.*\\"requestId\\":\\"\([^\\]*\)\\".*/\1/p')
      printf '{"type":"extension_ui_request","id":"d","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"requestId\\":\\"%s\\",\\"ok\\":true,\\"data\\":{\\"jobs\\":[]}}"]}\n' "$request" ;;
    *gentle-ui:event*)
      data='{"disposition":"handled"}'
      reply=$(printf '%s' "$line" | sed -n 's/.*\\"reply\\":\\"\(relay-[0-9]*-\)\\".*/\1/p')
      printf '{"type":"extension_ui_request","id":"w","method":"setWidget","widgetKey":"gentle-ui.outcome","widgetLines":["{\\"id\\":\\"s\\",\\"ok\\":true,\\"reply\\":\\"%s\\"}"]}\n' "$reply" ;;
    *'"type":"say"'*) printf '{"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"Fix the titles\\nmore"}]}}\n' ;;
    *'"type":"name"'*) printf '{"type":"session_info_changed","name":"Auth fixes"}\n' ;;
    *'"type":"crash"'*) exit 3 ;;
    *'"type":"crash-with-stderr"'*) printf 'first stderr line\nsecond stderr line\n' >&2; exit 3 ;;
    *'"type":"warn"'*) printf 'warn line one\nwarn line two\n' >&2 ;;
    *'"type":"prompt"'*) data='{"disposition":"handled"}' ;;
  esac
  printf '{"type":"response","id":"%s","command":"%s","success":true,"data":%s}\n' "$id" "$command" "$data"
done
"#;

/// The account's ordinary `gentle-shell` as a bot fixture: started the way
/// `open` starts any session (`--mode rpc`, the server's own environment),
/// it keeps its conversation in the account's sessions folder, and appends
/// its pid to `bot-pids` and how it started to `bot-launches`. No real
/// launcher, provider, or account.
const BOT_STAND_IN: &str = r#"#!/bin/sh
set -eu
[ "$1" = --mode ] && [ "$2" = rpc ]
[ "$GENTLE_SHELL_INTERACTIVE_HOST" = 1 ] && [ "$GS_BOT_FIXTURE_AMBIENT" = inherited ]
printf 'launch\n' >> bot-launches
printf '%s\n' "$$" >> bot-pids
file="$GENTLE_SHELL_HOME/sessions/--project--/test.jsonl"
if [ "$#" -gt 2 ]; then
  [ "$3" = --session ] && [ -f "$4" ]
  file=$4
  printf 'resume\n' >> bot-launches
fi
[ ! -f wrong-home ] || file="$PWD/outside.jsonl"
[ ! -f slow-start ] || sleep 12
while IFS= read -r line; do
  case "$line" in
    *'"type":"extension_ui_response"'*) printf '%s\n' "$line" >> bot-answers; continue ;;
  esac
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  data='{}'
  case "$line" in
    *'"type":"get_commands"'*|*gentle:desktop*) printf '%s\n' "$line" >> bot-handshakes ;;
    *'"type":"get_state"'*) data="{\"isStreaming\":false,\"sessionFile\":\"$file\"}" ;;
    *'"type":"get_messages"'*) data='{"messages":[{"role":"user","content":"normal snapshot"}]}' ;;
    *'"type":"prompt"'*)
      printf '%s\n' "$line" >> bot-prompts
      mkdir -p "${file%/*}"
      touch "$file"
      [ ! -f lost-ack ] || exit 3
      if [ -f slow-assignment ]; then
        ( sleep 8
          printf '{"type":"response","id":"%s","command":"prompt","success":true,"data":{"disposition":"started"}}\n' "$id"
          printf '{"type":"agent_start"}\n'
        ) &
        continue
      fi
      if [ -f assignment-turn ]; then
        data='{"disposition":"started"}'
        printf '{"type":"agent_start"}\n'
      else
        data='{"disposition":"handled"}'
        printf '{"type":"extension_ui_request","id":"consent","method":"confirm","title":"Approve?","message":"Continue?"}\n'
      fi ;;
  esac
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":%s}\n' "$id" "$data"
done
"#;

/// A temporary home for the server's state, the stand-in and a project;
/// the server is stopped and the folder removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Short: the socket path must fit in sun_path.
        let dir = std::env::temp_dir().join(format!("gss-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("project")).unwrap();
        let agent = dir.join("gentle-shell");
        std::fs::write(&agent, STAND_IN).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The program that runs Claude and Antigravity, in a debug build.
        std::fs::copy(&agent, dir.join("translator")).unwrap();
        Self(dir)
    }

    fn command(&self, arg: &str) -> Command {
        let mut command = Command::new(SERVER);
        command
            .arg(arg)
            .env("GENTLE_SHELL_SERVER_DIR", self.0.join("state"))
            .env("GENTLE_SHELL_BIN", self.0.join("gentle-shell"))
            .env(
                "GENTLE_SHELL_SERVER_TEST_TRANSLATOR",
                self.0.join("translator"),
            )
            // The profiles it reads are never the user's.
            .env("GENTLE_PI_CONFIG_HOME", self.0.join("gentle-ai"))
            .env("GENTLE_SHELL_SERVER_TEST_IDLE_FLOOR_SECS", "1");
        if self.0.join("no-tmp").exists() {
            command.env("TMPDIR", self.0.join("no-tmp"));
        }
        let bot_launcher = self.0.join("bot-launcher");
        if bot_launcher.is_file() {
            // The account's own `gentle-shell` and Gentle Shell home, here
            // synthetic: nothing is provisioned for the bot.
            command
                .env("GENTLE_SHELL_BIN", bot_launcher)
                .env("GENTLE_SHELL_HOME", self.0.join("account/agent"))
                .env("GENTLE_SHELL_CONFIG", self.0.join("account/config.json"))
                .env_remove("GENTLE_SHELL_ARGS")
                .env("GS_BOT_FIXTURE_AMBIENT", "inherited");
        }
        // A run from inside an agent tab inherits the tab's launch variables
        // (`GENTLE_UI_MODE`…), which the stand-in would answer with.
        for key in relay::LAUNCH_ENV {
            command.env_remove(key);
        }
        command
    }

    /// A client through `stdio`, past `hello`.
    fn client(&self) -> Connection {
        self.client_greeted().0
    }

    /// [`Self::client`], with the server's `hello`.
    fn client_greeted(&self) -> (Connection, Value) {
        Self::greet(self.command("stdio"))
    }

    fn greet(mut command: Command) -> (Connection, Value) {
        let child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let connection = Connection::plain(Stream::Child(child), "test".into()).unwrap();
        connection.send(&plain::hello()).unwrap();
        let hello = plain::first_message(&connection, Duration::from_secs(20)).expect("hello");
        plain::check_hello(&hello).unwrap();
        assert_eq!(hello["server"], env!("CARGO_PKG_VERSION"));
        assert!(plain::closes_with_undo(&hello), "{hello}");
        (connection, hello)
    }

    fn project(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = self.command("stop").output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The next message of `kind` (others skipped), within ten seconds.
fn next(connection: &Connection, kind: &str) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("no {kind} came"));
        if message["type"] == kind {
            return message;
        }
    }
}

fn bot_request(connection: &Connection, message: &Value) -> Value {
    connection.send(message).unwrap();
    plain::first_message(connection, Duration::from_secs(10)).unwrap()
}

fn bot_create(scratch: &Scratch, id: &str) -> Value {
    relay::bot_create(
        id,
        &relay::BotSpec {
            name: "Notes".into(),
            instructions: " Summarize notes.\nKeep the links. ".into(),
            cwd: scratch.project().join("project").to_str().unwrap().into(),
        },
    )
}

fn bot_list(connection: &Connection) -> Value {
    let reply = bot_request(connection, &relay::bot_list("list"));
    assert!(
        matches!(
            relay::parse_bot_reply(&reply, "list"),
            Some(Ok(relay::BotReply::List(_)))
        ),
        "{reply}"
    );
    reply
}

fn created_bot(reply: &Value, request: &Value) -> Value {
    let Some(Ok(relay::BotReply::Created(bot))) =
        relay::parse_bot_reply(reply, request["id"].as_str().unwrap())
    else {
        panic!("{reply}");
    };
    let id = bot.id;
    assert_eq!(id.len(), 16);
    assert!(id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let mut definition = request["bot"].clone();
    definition["id"] = json!(id);
    definition["cwd"] = json!(dunce::canonicalize(definition["cwd"].as_str().unwrap()).unwrap());
    assert_eq!(
        *reply,
        json!({"type": "bot_created", "id": request["id"], "bot": definition})
    );
    definition
}

#[test]
fn private_bots_keep_concurrent_creates_on_their_machine_across_restart() {
    let scratch = Scratch::new("bots-restart");
    let (first, hello) = scratch.client_greeted();
    assert_eq!(
        bot_list(&first),
        json!({"type": "bots", "id": "list", "bots": []})
    );
    assert!(relay::supports_bot_definitions(&hello));
    let clients: Vec<_> = (0..8).map(|_| scratch.client()).collect();
    let ready = std::sync::Barrier::new(clients.len());
    let mut created = std::thread::scope(|scope| {
        let replies: Vec<_> = clients
            .iter()
            .enumerate()
            .map(|(i, client)| {
                let request = bot_create(&scratch, &format!("create-{i}"));
                let ready = &ready;
                scope.spawn(move || {
                    ready.wait();
                    created_bot(&bot_request(client, &request), &request)
                })
            })
            .collect();
        replies
            .into_iter()
            .map(|reply| reply.join().unwrap())
            .collect::<Vec<_>>()
    });
    let before = bot_list(&first);
    let mut listed = before["bots"].as_array().unwrap().clone();
    created.sort_by_key(|bot| bot["id"].as_str().unwrap().to_string());
    listed.sort_by_key(|bot| bot["id"].as_str().unwrap().to_string());
    assert_eq!(listed, created);
    assert!(listed.windows(2).all(|pair| pair[0]["id"] != pair[1]["id"]));

    let stopped = scratch.command("stop").output().unwrap();
    assert_eq!(stopped.status.code(), Some(0));
    assert_eq!(stopped.stdout, b"stopped\n");
    assert!(stopped.stderr.is_empty(), "{:?}", stopped.stderr);
    drop((clients, first));

    let (restarted, hello_again) = scratch.client_greeted();
    assert_ne!(hello_again["instance"], hello["instance"]);
    assert_eq!(bot_list(&restarted), before);
    assert_eq!(
        bot_request(&restarted, &json!({"type": "list"})),
        json!({"type": "sessions", "sessions": []})
    );
    assert!(
        !scratch
            .project()
            .join("project/conversation.jsonl")
            .exists()
    );
}

#[test]
fn private_bots_reject_invalid_requests_without_changing_the_list() {
    let scratch = Scratch::new("bots-invalid");
    let connection = scratch.client();
    let valid = bot_create(&scratch, "valid");
    let definition = created_bot(&bot_request(&connection, &valid), &valid);
    let before = json!({"type": "bots", "id": "list", "bots": [definition]});
    let name_error = "name must be nonblank text of up to 128 bytes without control characters";
    let instructions_error = "instructions must be nonblank text of up to 8192 bytes without NUL";
    let cwd_error = "cwd must be text of 1 to 4096 bytes without NUL";
    let folder_error = "cwd must name an existing folder on this machine";
    let shape_error = "bot must contain only name, instructions and cwd";
    for (field, value, reason) in [
        ("name", json!(5), name_error),
        ("name", json!("  "), name_error),
        ("name", json!("Notes\n"), name_error),
        ("name", json!("é".repeat(65)), name_error),
        ("instructions", json!(null), instructions_error),
        ("instructions", json!("\n"), instructions_error),
        ("instructions", json!("x".repeat(8193)), instructions_error),
        ("instructions", json!("x\0y"), instructions_error),
        ("cwd", json!(false), cwd_error),
        ("cwd", json!("x".repeat(4097)), cwd_error),
        ("cwd", json!("x\0y"), cwd_error),
        ("cwd", json!("project"), folder_error),
        (
            "cwd",
            json!(scratch.project().join("missing")),
            folder_error,
        ),
        (
            "cwd",
            json!(scratch.project().join("gentle-shell")),
            folder_error,
        ),
        ("id", json!("provided"), shape_error),
        ("launch", json!({}), shape_error),
        ("skills", json!([]), shape_error),
    ] {
        let mut invalid = bot_create(&scratch, "invalid");
        invalid["bot"][field] = value;
        assert_eq!(
            bot_request(&connection, &invalid),
            json!({"type": "error", "id": "invalid", "message": reason})
        );
        assert_eq!(bot_list(&connection), before);
    }
    for id in [Value::Null, json!(""), json!("x".repeat(257))] {
        assert_eq!(
            bot_request(&connection, &json!({"type": "bot_list", "id": id})),
            json!({"type": "error", "message": "id must be text of 1 to 256 bytes"})
        );
    }
    assert_eq!(bot_list(&connection), before);
}

#[test]
fn private_bots_bound_the_catalog_without_dropping_definitions() {
    let scratch = Scratch::new("bots-limit");
    let connection = scratch.client();
    let mut create = bot_create(&scratch, &"x".repeat(256));
    create["bot"]["name"] = json!("é".repeat(64));
    create["bot"]["instructions"] = json!("x".repeat(8192));
    let definitions: Vec<_> = (0..128)
        .map(|_| created_bot(&bot_request(&connection, &create), &create))
        .collect();
    assert_eq!(
        bot_request(&connection, &create),
        json!({"type": "error", "id": create["id"], "message": "at most 128 private bots can be stored"})
    );
    assert_eq!(
        bot_list(&connection),
        json!({"type": "bots", "id": "list", "bots": definitions})
    );
}

#[test]
fn private_bots_refuse_corrupt_state_and_do_not_acknowledge_failed_saves() {
    let scratch = Scratch::new("bots-storage");
    let connection = scratch.client();
    let path = scratch.project().join("state/bots.json");
    let create = bot_create(&scratch, "create");
    let refused = |request: &Value, reason: &str| {
        assert_eq!(
            bot_request(&connection, request),
            json!({"type": "error", "id": request["id"], "message": reason})
        );
    };

    std::fs::create_dir(&path).unwrap();
    let list = json!({"type": "bot_list", "id": "list"});
    refused(&list, "could not read private bots");
    refused(&create, "could not read private bots");
    assert!(path.is_dir());
    std::fs::remove_dir(&path).unwrap();

    for broken in ["{not json", r#"[{"id":"invalid","name":"Notes"}]"#] {
        std::fs::write(&path, broken).unwrap();
        refused(&list, "private bot storage is invalid");
        refused(&create, "private bot storage is invalid");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }
    std::fs::remove_file(&path).unwrap();

    let definition = created_bot(&bot_request(&connection, &create), &create);
    // An open relay connection stays usable while its state folder is
    // temporarily unavailable. Restore the folder even if no reply comes.
    let state = path.parent().unwrap();
    let parked = scratch.project().join("parked-state");
    std::fs::rename(state, &parked).unwrap();
    let answer = connection
        .send(&create)
        .ok()
        .and_then(|()| plain::first_message(&connection, Duration::from_secs(10)));
    std::fs::rename(&parked, state).unwrap();
    assert_eq!(
        answer,
        Some(json!({"type": "error", "id": create["id"], "message": "could not save private bot"}))
    );
    assert_eq!(
        bot_list(&connection),
        json!({"type": "bots", "id": "list", "bots": [definition]})
    );
}

#[test]
fn private_bots_do_not_reuse_an_existing_staging_file() {
    let scratch = Scratch::new("bots-sentinel");
    let connection = scratch.client();
    let create = bot_create(&scratch, "first");
    let definition = created_bot(&bot_request(&connection, &create), &create);

    // Model a leftover from the earlier writer, not the current temp name.
    let leftover = scratch.project().join("state/bots.json.tmp");
    let sentinel = b"A regular file already here.\n";
    std::fs::write(&leftover, sentinel).unwrap();
    let create = bot_create(&scratch, "second");
    let second = created_bot(&bot_request(&connection, &create), &create);
    assert_eq!(std::fs::read(&leftover).unwrap(), sentinel);
    assert_eq!(
        bot_list(&connection),
        json!({"type": "bots", "id": "list", "bots": [definition, second]})
    );
}

fn assignment_bot(scratch: &Scratch, client: &Connection) -> Value {
    let request = bot_create(scratch, "create-bot");
    created_bot(&bot_request(client, &request), &request)["id"].clone()
}

fn assignment_list(bot: &Value) -> Value {
    json!({"type": "bot_assignment_list", "id": "history", "botId": bot})
}

fn assignment_submit(bot: &Value, id: &str, submission_id: &str, text: &str) -> Value {
    json!({"type": "bot_assignment_submit", "id": id, "botId": bot,
        "submissionId": submission_id, "text": text})
}

fn submitted_assignment(client: &Connection, request: &Value) -> Value {
    let reply = run_request(client, request);
    let id = reply["assignment"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    assert_eq!(id.len(), 16);
    assert!(
        id.bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    );
    let assignment = json!({"id": id, "botId": request["botId"], "submissionId": request["submissionId"],
        "text": request["text"], "state": "queued"});
    assert_eq!(
        reply,
        json!({"type": "bot_assignment_submitted", "id": request["id"],
        "assignment": assignment})
    );
    assignment
}

/// The records only: each one's run summary has its own test.
fn assert_assignment_list(client: &Connection, bot: &Value, assignments: &[Value]) {
    let mut list = run_request(client, &assignment_list(bot));
    list.as_object_mut().unwrap().remove("runs");
    assert_eq!(
        list,
        json!({"type": "bot_assignments", "id": "history", "botId": bot, "assignments": assignments})
    );
}

fn bot_run(kind: &str, bot: &Value, assignment: &Value) -> Value {
    json!({"type": kind, "id": kind, "botId": bot, "assignmentId": assignment["id"]})
}

fn run_request(connection: &Connection, message: &Value) -> Value {
    connection.send(message).unwrap();
    loop {
        let reply = plain::first_message(connection, Duration::from_secs(10)).unwrap();
        if reply["id"] == message["id"] {
            return reply;
        }
    }
}

fn bot_launcher(scratch: &Scratch) {
    use std::os::unix::fs::PermissionsExt as _;
    let launcher = scratch.0.join("bot-launcher");
    std::fs::write(&launcher, BOT_STAND_IN).unwrap();
    std::fs::set_permissions(launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn bot_run_status(request: &Value, state: &str, session: &Value) -> Value {
    json!({"type": "bot_assignment_run", "id": request["id"], "botId": request["botId"],
        "assignmentId": request["assignmentId"], "state": state, "sessionId": session,
        "sessionAvailable": state == "delivered"})
}

fn bot_run_refused(request: &Value, session: &Value, reason: &str) -> Value {
    let mut status = bot_run_status(request, "notDelivered", session);
    status["reason"] = json!(reason);
    status
}

#[test]
fn bot_run_delivers_only_on_owner_start_and_resumes_as_a_normal_session() {
    let scratch = Scratch::new("br-run");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    let (first, hello) = scratch.client_greeted();
    let bot = assignment_bot(&scratch, &first);
    let submit = assignment_submit(&bot, "submit", "manual", "/gentle:mode super_yolo");
    let assignment = submitted_assignment(&first, &submit);
    let other = submitted_assignment(&first, &assignment_submit(&bot, "other", "other", "wait"));
    let start = bot_run("bot_assignment_start", &bot, &assignment);
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    assert_eq!(
        run_request(&first, &status),
        bot_run_status(&status, "queued", &Value::Null)
    );
    assert!(relay::supports_bot_assignment_runs(&hello));
    drop(first);
    assert!(scratch.command("stop").output().unwrap().status.success());

    let first = scratch.client();
    first.send(&json!({"type": "list"})).unwrap();
    assert_eq!(
        next(&first, "sessions"),
        json!({"type":"sessions", "sessions": []})
    );
    assert!(!project.join("bot-launches").exists());

    let started = run_request(&first, &start);
    let session = started["sessionId"].clone();
    let sid = session.as_str().unwrap_or_else(|| panic!("{started}"));
    assert_eq!(sid.len(), 16);
    assert_eq!(started, bot_run_status(&start, "delivered", &session));
    let second = scratch.client();
    assert_eq!(
        run_request(&second, &status),
        bot_run_status(&status, "delivered", &session)
    );
    assert_eq!(run_request(&second, &start), started);
    assert_assignment_list(&second, &bot, &[assignment, other]);
    let commands = std::fs::read_to_string(project.join("bot-prompts")).unwrap();
    assert_eq!(commands.lines().count(), 1);
    let prompt: Value = serde_json::from_str(commands.trim_end()).unwrap();
    assert_eq!(
        prompt["message"],
        "Bot instructions:\n Summarize notes.\nKeep the links. \n\nAssignment:\n/gentle:mode super_yolo"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
    assert!(!project.join("bot-answers").exists());
    // It starts in the account's ordinary permission mode: no mode handshake.
    assert!(!project.join("bot-handshakes").exists());

    second.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&second, "sessions")["sessions"][0]["id"], sid);
    second.send(&relay::attach(sid)).unwrap();
    let snapshot = next(&second, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "normal snapshot");
    assert_eq!(snapshot["questions"][0]["id"], "consent");
    drop(first);
    drop(second);
    assert!(scratch.command("stop").output().unwrap().status.success());

    let again = scratch.client();
    assert_eq!(
        run_request(&again, &status),
        bot_run_status(&status, "delivered", &session)
    );
    again.send(&json!({"type": "list"})).unwrap();
    let listed = next(&again, "sessions");
    assert_eq!(listed["sessions"][0]["id"], sid);
    assert_eq!(listed["sessions"][0]["restored"], true);
    again.send(&relay::attach(sid)).unwrap();
    assert_eq!(next(&again, "snapshot")["questions"], json!([]));
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\nlaunch\nresume\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-prompts")).unwrap(),
        commands
    );
}

#[test]
fn bot_run_refuses_unverified_sessions_without_delivering() {
    let reason = "the bot session did not report a conversation in this account's sessions folder";
    let scratch = Scratch::new("br-home");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let assignment = submitted_assignment(
        &client,
        &assignment_submit(&bot, "submit", "manual", "do work"),
    );
    let start = bot_run("bot_assignment_start", &bot, &assignment);
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    // A missing workspace is refused before any reservation, so the
    // owner can start it once the folder is back.
    let held = scratch.0.join("project-held");
    std::fs::rename(&project, &held).unwrap();
    let missing = "the bot workspace is unavailable";
    assert_eq!(
        run_request(&client, &start),
        json!({"type":"error", "id":start["id"], "message":missing})
    );
    assert_eq!(
        run_request(&client, &status),
        bot_run_refused(&status, &Value::Null, missing)
    );
    std::fs::rename(&held, &project).unwrap();
    assert!(!project.join("bot-launches").exists());
    std::fs::write(project.join("wrong-home"), "").unwrap();
    assert_eq!(
        run_request(&client, &start),
        json!({"type":"error", "id":start["id"], "message":reason})
    );
    let retained = run_request(&client, &status);
    assert!(retained["sessionId"].is_string(), "{retained}");
    assert_eq!(
        retained,
        bot_run_refused(&status, &retained["sessionId"], reason)
    );
    assert_eq!(
        run_request(&client, &start),
        bot_run_refused(&start, &retained["sessionId"], reason)
    );
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"], json!([]));
    assert!(!project.join("bot-prompts").exists());
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    let again = scratch.client();
    assert_eq!(run_request(&again, &status), retained);
    assert_assignment_list(&again, &bot, &[assignment]);
}

fn prepare_bot_run(scratch: &Scratch) -> (Connection, Value, Value) {
    bot_launcher(scratch);
    let client = scratch.client();
    let bot = assignment_bot(scratch, &client);
    let assignment = submitted_assignment(
        &client,
        &assignment_submit(&bot, "submit", "manual", "one turn"),
    );
    (client, bot, assignment)
}

#[test]
fn bot_run_resumes_a_saved_legacy_profile_conversation_without_replay() {
    let scratch = Scratch::new("br-legacy");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    // Saved by the version that kept a bot's conversation in its profile.
    let state = dunce::canonicalize(scratch.0.join("state")).unwrap();
    let bot_id = bot.as_str().unwrap();
    let file = state.join(format!("bot-profiles/{bot_id}/agent/sessions/old.jsonl"));
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "").unwrap();
    let sid = "0123456789abcdef";
    let saved = json!([{"id":sid, "title":"Notes", "cwd":project, "sessionFile":file,
        "launch":null, "botId":bot}]);
    std::fs::write(state.join("sessions.json"), saved.to_string()).unwrap();
    let aid = assignment["id"].as_str().unwrap();
    let run = format!("bot-{bot_id}-assignments.{aid}.run.json");
    let delivered = json!({"sessionId":sid, "state":"delivered", "reason":null});
    std::fs::write(state.join(run), delivered.to_string()).unwrap();
    let client = scratch.client();
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    assert_eq!(
        run_request(&client, &status),
        bot_run_status(&status, "delivered", &json!(sid))
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\nresume\n"
    );
    assert!(!project.join("bot-prompts").exists());
}

#[test]
fn bot_run_does_not_deliver_if_the_conversation_cannot_be_saved() {
    let scratch = Scratch::new("br-save");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let start = bot_run("bot_assignment_start", &bot, &assignment);
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    let destination = scratch.0.join("state/sessions.json");
    std::fs::rename(&destination, destination.with_extension("held")).unwrap();
    std::fs::create_dir(&destination).unwrap();
    let reply = run_request(&client, &start);
    assert!(
        !scratch.0.join("project/bot-prompts").exists(),
        "prompt was delivered before save: {reply}"
    );
    let reason = "could not save the bot conversation before delivery";
    assert_eq!(
        reply,
        json!({"type":"error", "id":start["id"], "message":reason})
    );
    let retained = run_request(&client, &status);
    assert!(retained["sessionId"].is_string());
    assert_eq!(retained["state"], "notDelivered");
    assert_eq!(retained["reason"], reason);
    assert_eq!(retained["sessionAvailable"], false);
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"], json!([]));
    assert_assignment_list(&client, &bot, &[assignment]);
}

#[test]
fn bot_run_cold_restore_keeps_the_identity_when_the_conversation_is_unavailable() {
    let scratch = Scratch::new("br-cold");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let start = bot_run("bot_assignment_start", &bot, &assignment);
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    let started = run_request(&client, &start);
    assert_eq!(started["state"], "delivered");
    let prompt = std::fs::read_to_string(project.join("bot-prompts")).unwrap();
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    let sessions = scratch.0.join("account/agent/sessions");
    let held = scratch.0.join("sessions-held");
    std::fs::rename(&sessions, &held).unwrap();
    let offline = scratch.client();
    let unavailable = run_request(&offline, &status);
    assert_eq!(unavailable["sessionId"], started["sessionId"]);
    assert_eq!(unavailable["state"], "delivered");
    assert_eq!(unavailable["sessionAvailable"], false, "{unavailable}");
    assert_eq!(
        unavailable["unavailableReason"],
        "could not restore the bot session; its saved conversation was retained"
    );
    offline.send(&json!({"type":"list"})).unwrap();
    assert_eq!(next(&offline, "sessions")["sessions"], json!([]));
    drop(offline);
    assert!(scratch.command("stop").output().unwrap().status.success());
    std::fs::rename(&held, &sessions).unwrap();
    let recovered = scratch.client();
    let available = run_request(&recovered, &status);
    assert_eq!(available["state"], "delivered");
    assert_eq!(available["sessionAvailable"], true);
    assert_eq!(available["sessionId"], started["sessionId"]);
    assert_eq!(
        std::fs::read_to_string(project.join("bot-prompts")).unwrap(),
        prompt
    );
}

/// Right after the machine or the server starts, an agent may take longer
/// than usual to say its conversation: the session comes back anyway.
#[test]
fn a_bot_session_whose_agent_is_slow_to_start_comes_back_after_a_server_restart() {
    let scratch = Scratch::new("br-slow");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let started = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    assert_eq!(started["state"], "delivered");
    let prompts = std::fs::read_to_string(project.join("bot-prompts")).unwrap();
    stop_server(&scratch, client);
    std::fs::write(project.join("slow-start"), "").unwrap();
    assert!(scratch.command("start").output().unwrap().status.success());
    // Clients are answered once it is back: a command given meanwhile waits.
    let shown = scratch.command("status").output().unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout).into_owned();
    assert!(
        shown.starts_with("running") && shown.contains("; 1 session(s)"),
        "{shown}"
    );
    let client = scratch.client();
    let status = run_request(
        &client,
        &bot_run("bot_assignment_status", &bot, &assignment),
    );
    assert_eq!(status["state"], "delivered");
    assert_eq!(status["sessionAvailable"], true, "{status}");
    assert_eq!(status["sessionId"], started["sessionId"]);
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\nlaunch\nresume\n"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-prompts")).unwrap(),
        prompts
    );
}

#[test]
fn bot_run_rejects_a_restart_launch_override_before_detaching() {
    let scratch = Scratch::new("br-restart");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let started = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    let sid = started["sessionId"].as_str().unwrap();
    client.send(&relay::attach(sid)).unwrap();
    next(&client, "snapshot");
    let launch = relay::Launch {
        env: vec![("GENTLE_UI_MODE".into(), "full".into())],
        system_prompt: None,
        extensions: Vec::new(),
        path: Vec::new(),
    };
    client
        .send(&relay::restart(
            sid,
            project.to_str().unwrap(),
            Some(&launch),
            None,
        ))
        .unwrap();
    loop {
        let reply = plain::first_message(&client, Duration::from_secs(10)).unwrap();
        if reply["type"] != "sessions" {
            assert_eq!(
                reply,
                json!({"type":"error", "session": sid,
                "message":"a bot session does not accept a launch override"})
            );
            break;
        }
    }
    client
        .send(&relay::request(
            sid,
            "still-attached",
            json!({"type":"get_messages"}),
        ))
        .unwrap();
    assert_eq!(next(&client, "response")["id"], "still-attached");
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
}

#[test]
fn bot_run_never_replays_an_unacknowledged_prompt() {
    let scratch = Scratch::new("br-lost");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    std::fs::write(project.join("lost-ack"), "").unwrap();
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let assignment = submitted_assignment(
        &client,
        &assignment_submit(&bot, "submit", "manual", "one turn"),
    );
    let start = bot_run("bot_assignment_start", &bot, &assignment);
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    let uncertain = run_request(&client, &start);
    let session = &uncertain["sessionId"];
    assert!(session.is_string(), "{uncertain}");
    assert_eq!(uncertain, bot_run_status(&start, "unconfirmed", session));
    assert_eq!(run_request(&client, &start), uncertain);
    let prompt = std::fs::read_to_string(project.join("bot-prompts")).unwrap();
    assert_eq!(prompt.lines().count(), 1);
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());

    let again = scratch.client();
    let mut resumed = bot_run_status(&status, "unconfirmed", session);
    resumed["sessionAvailable"] = json!(true);
    assert_eq!(run_request(&again, &status), resumed);
    resumed["id"] = start["id"].clone();
    assert_eq!(run_request(&again, &start), resumed);
    assert_eq!(
        std::fs::read_to_string(project.join("bot-prompts")).unwrap(),
        prompt
    );
    again.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&again, "sessions")["sessions"][0]["id"], *session);
    assert_assignment_list(&again, &bot, &[assignment]);
}

/// A login shell read again for a bot's start (the last read failed) doesn't
/// hold up the other assignments meanwhile, and the bot starts once it ends.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only login retry")]
fn a_bot_start_reads_the_login_shell_without_holding_up_other_assignments() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("br-shell");
    bot_launcher(&scratch);
    let shell = scratch.0.join("login-shell");
    let file = |name: &str| scratch.0.join(name);
    // It fails until `hold` is there; then it says its pid and answers only
    // once `release` is.
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\ncd '{}'\n[ -e hold ] || exit 1\n\
             echo $$ > pid.new; mv pid.new reading\n\
             while [ ! -e release ]; do sleep 0.02; done\n\
             printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' /usr/bin:/bin\n",
            scratch.0.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = scratch
        .command("start")
        .env("SHELL", &shell)
        .env("GENTLE_SHELL_SERVER_TEST_LOGIN_RETRY_SECS", "0")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let (client, other) = (scratch.client(), scratch.client());
    let bot = assignment_bot(&scratch, &client);
    let [first, second] = ["first", "second"]
        .map(|name| submitted_assignment(&client, &assignment_submit(&bot, name, name, "Do it")));
    // The first start reads the shell, which fails.
    let run = run_request(&client, &bot_run("bot_assignment_start", &bot, &first));
    assert_eq!(run["state"], "delivered", "{run}");

    std::fs::write(file("hold"), "").unwrap();
    let start = bot_run("bot_assignment_start", &bot, &second);
    client.send(&start).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !file("reading").exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the shell is not read"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let status = run_request(&other, &bot_run("bot_assignment_status", &bot, &second));
    assert_eq!(status["state"], "queued", "{status}");
    let pid = std::fs::read_to_string(file("reading")).unwrap();
    assert!(running(pid.trim()), "answered only after the shell's read");

    std::fs::write(file("release"), "").unwrap();
    let run = loop {
        let reply = plain::first_message(&client, Duration::from_secs(10)).unwrap();
        if reply["id"] == start["id"] {
            break reply;
        }
    };
    assert_eq!(run["state"], "delivered", "{run}");
}

#[test]
fn bot_assignment_list_summarizes_each_run_without_starting_anything() {
    let scratch = Scratch::new("br-list");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let [delivered, refused, queued] = ["delivered", "refused", "queued"]
        .map(|id| submitted_assignment(&client, &assignment_submit(&bot, id, id, "work")));
    let started = run_request(&client, &bot_run("bot_assignment_start", &bot, &delivered));
    assert_eq!(started["state"], "delivered", "{started}");
    std::fs::write(project.join("wrong-home"), "").unwrap();
    let reason = "the bot session did not report a conversation in this account's sessions folder";
    let start = bot_run("bot_assignment_start", &bot, &refused);
    assert_eq!(
        run_request(&client, &start),
        json!({"type":"error", "id":start["id"], "message":reason})
    );
    let refusal = run_request(&client, &bot_run("bot_assignment_status", &bot, &refused));
    let launches = std::fs::read_to_string(project.join("bot-launches")).unwrap();
    let prompts = std::fs::read_to_string(project.join("bot-prompts")).unwrap();
    // The delivered session asks a question: the list says it needs a person.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let list = loop {
        let list = run_request(&client, &assignment_list(&bot));
        if list["runs"][delivered["id"].as_str().unwrap()]["activity"] == "waiting"
            || std::time::Instant::now() > deadline
        {
            break list;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let mut runs = serde_json::Map::new();
    for (assignment, run) in [
        (
            &delivered,
            json!({"state": "delivered", "sessionId": started["sessionId"],
                "sessionAvailable": true, "activity": "waiting"}),
        ),
        (
            &refused,
            json!({"state": "notDelivered", "sessionId": refusal["sessionId"],
                "sessionAvailable": false, "reason": reason}),
        ),
        (
            &queued,
            json!({"state": "queued", "sessionId": null, "sessionAvailable": false}),
        ),
    ] {
        runs.insert(assignment["id"].as_str().unwrap().into(), run);
    }
    assert_eq!(
        list,
        json!({"type": "bot_assignments", "id": "history", "botId": bot,
            "assignments": [delivered, refused, queued], "runs": runs})
    );
    // Listing only reads: nothing launched, prompted or listed anew.
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        launches
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-prompts")).unwrap(),
        prompts
    );
    client.send(&json!({"type": "list"})).unwrap();
    let sessions = next(&client, "sessions")["sessions"].clone();
    assert_eq!(sessions.as_array().unwrap().len(), 1, "{sessions}");
    assert_eq!(sessions[0]["id"], started["sessionId"]);
}

fn activation_daily(bot: &Value, daily: Value) -> Value {
    json!({"type":"bot_activation_daily_set", "id":"daily", "botId":bot, "daily":daily})
}

fn activation_event(bot: &Value, work_key: &str, occurrence: &str, text: &str) -> Value {
    json!({"type":"bot_activation_event", "id":"event", "botId":bot,
        "workKey":work_key, "occurrenceId":occurrence, "text":text})
}

fn activated_assignment(client: &Connection, request: &Value) -> Value {
    let reply = run_request(client, request);
    let id = reply["assignment"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{reply}"));
    assert!(relay::saved_id(id));
    let submission = format!(
        "activation:{}:{}",
        request["workKey"].as_str().unwrap(),
        request["occurrenceId"].as_str().unwrap()
    );
    let assignment = json!({"id":id, "botId":request["botId"], "submissionId":submission,
        "text":request["text"], "state":"queued"});
    assert_eq!(
        reply,
        json!({"type":"bot_activation_queued", "id":"event", "assignment":assignment})
    );
    assignment
}

fn stop_server(scratch: &Scratch, client: Connection) {
    let stopped = scratch.command("stop").output().unwrap();
    assert_eq!(stopped.status.code(), Some(0));
    assert_eq!(stopped.stdout, b"stopped\n");
    assert!(stopped.stderr.is_empty(), "{:?}", stopped.stderr);
    drop(client);
}

fn restart_activation_server(scratch: &Scratch, client: Connection) -> (Connection, Value) {
    stop_server(scratch, client);
    scratch.client_greeted()
}

#[test]
fn private_bot_activation_event_replays_after_restart_and_leaves_follow_up_possible() {
    let scratch = Scratch::new("activate-event");
    bot_launcher(&scratch);
    let (client, hello) = scratch.client_greeted();
    let bot = assignment_bot(&scratch, &client);
    let other = assignment_bot(&scratch, &client);
    let project = scratch.0.join("project");
    let launches = || std::fs::read_to_string(project.join("bot-launches")).unwrap();
    let prompts = || std::fs::read_to_string(project.join("bot-prompts")).unwrap();

    // An owner event starts its new assignment through the ordinary start
    // path: the native handshake, one prompt, its question left unanswered.
    let request = activation_event(&bot, "inventory", "revision-42", "Check inventory.");
    let original = activated_assignment(&client, &request);
    assert_eq!(hello["botActivations"], true);
    assert_assignment_list(&client, &other, &[]);
    let status = bot_run("bot_assignment_status", &bot, &original);
    let started = run_request(&client, &status);
    let session = started["sessionId"].clone();
    let sid = session.as_str().unwrap_or_else(|| panic!("{started}"));
    assert!(relay::saved_id(sid));
    assert_eq!(started, bot_run_status(&status, "delivered", &session));
    client.send(&relay::attach(sid)).unwrap();
    assert_eq!(next(&client, "snapshot")["questions"][0]["id"], "consent");
    assert!(!project.join("bot-answers").exists());
    assert_eq!(launches(), "launch\n");
    let first_prompt = prompts();
    assert_eq!(first_prompt.lines().count(), 1);
    let prompt: Value = serde_json::from_str(first_prompt.trim_end()).unwrap();
    assert_eq!(
        prompt["message"],
        "Bot instructions:\n Summarize notes.\nKeep the links. \n\nAssignment:\nCheck inventory."
    );

    // Redelivered after a restart: the original work, resumed, not resent.
    let (client, restarted) = restart_activation_server(&scratch, client);
    assert_ne!(hello["instance"], restarted["instance"]);
    let replay = activation_event(
        &bot,
        "inventory",
        "revision-42",
        "Do not replace original text.",
    );
    assert_eq!(
        run_request(&client, &replay),
        json!({"type":"bot_activation_queued", "id":"event", "assignment":original})
    );
    assert_eq!(run_request(&client, &status), started);
    let start = bot_run("bot_assignment_start", &bot, &original);
    assert_eq!(
        run_request(&client, &start),
        bot_run_status(&start, "delivered", &session)
    );
    assert_eq!(launches(), "launch\nlaunch\nresume\n");
    assert_eq!(prompts(), first_prompt);

    // Other work is started on its own; a manual follow-up waits for the owner.
    let unrelated = activated_assignment(
        &client,
        &activation_event(
            &bot,
            "render",
            "revision-42",
            "Check the rendered artifact.",
        ),
    );
    let follow_up = submitted_assignment(
        &client,
        &assignment_submit(&bot, "follow-up", "review-again", "Check inventory."),
    );
    assert_ne!(follow_up["id"], original["id"]);
    assert_assignment_list(
        &client,
        &bot,
        &[original.clone(), unrelated.clone(), follow_up.clone()],
    );
    let unrelated_status = bot_run("bot_assignment_status", &bot, &unrelated);
    let unrelated_run = run_request(&client, &unrelated_status);
    assert_ne!(unrelated_run["sessionId"], session);
    assert_eq!(
        unrelated_run,
        bot_run_status(&unrelated_status, "delivered", &unrelated_run["sessionId"])
    );
    let waiting = bot_run("bot_assignment_status", &bot, &follow_up);
    assert_eq!(
        run_request(&client, &waiting),
        bot_run_status(&waiting, "queued", &Value::Null)
    );
    assert_eq!(launches(), "launch\nlaunch\nresume\nlaunch\n");
    assert_eq!(prompts().lines().count(), 2);
    assert!(!project.join("bot-answers").exists());
}

#[test]
fn private_bot_activation_daily_catches_up_at_startup_without_repeating_event_work() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let scratch = Scratch::new("activate-daily");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    std::fs::write(project.join("wrong-home"), "").unwrap();
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let daily = json!({"workKey":"notes", "text":"Review the daily notes."});
    // Synthetic two-day outage. Seed only the persisted clock checkpoint in the
    // disposable server; the reconciliation and every outcome use the relay.
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 86_400;
    let first = today - 2;
    let event = activated_assignment(
        &client,
        &activation_event(
            &bot,
            "notes",
            &format!("utc-{first}"),
            "Notes arrived early.",
        ),
    );
    let response = json!({"type":"bot_activation_daily", "id":"daily", "botId":bot, "daily":daily});
    assert_eq!(
        bot_request(&client, &activation_daily(&bot, daily.clone())),
        response
    );
    let checkpoint = scratch
        .0
        .join("state")
        .join(format!("bot-{}-daily.json", bot.as_str().unwrap()));
    let stopped = scratch.command("stop").output().unwrap();
    assert_eq!(
        (
            stopped.status.code(),
            stopped.stdout.as_slice(),
            stopped.stderr.as_slice()
        ),
        (Some(0), b"stopped\n".as_slice(), b"".as_slice())
    );
    drop(client);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&checkpoint).unwrap()).unwrap();
    record["nextDay"] = json!(first);
    std::fs::write(&checkpoint, record.to_string()).unwrap();
    let client = scratch.client();
    let history = bot_request(&client, &assignment_list(&bot));
    let assignments = history["assignments"].as_array().unwrap();
    assert_eq!(assignments[0], event);
    let last = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 86_400;
    assert!((3..=usize::try_from(last - first + 1).unwrap()).contains(&assignments.len()));
    for (offset, record) in assignments.iter().enumerate().skip(1) {
        let id = record["id"].as_str().unwrap();
        assert!(relay::saved_id(id));
        assert_eq!(
            *record,
            json!({"id":id, "botId":bot,
            "submissionId":format!("activation:notes:utc-{}", first + offset as u64),
            "text":daily["text"], "state":"queued"})
        );
    }
    // Each was started once, automatically, and refused because its
    // conversation is outside the account's sessions folder: it stays not
    // delivered, with its reason, unretried.
    let reason = "the bot session did not report a conversation in this account's sessions folder";
    let refused: Vec<Value> = assignments
        .iter()
        .map(|assignment| {
            let status = bot_run("bot_assignment_status", &bot, assignment);
            let run = run_request(&client, &status);
            assert!(run["sessionId"].is_string(), "{run}");
            assert_eq!(run, bot_run_refused(&status, &run["sessionId"], reason));
            run
        })
        .collect();
    let launches = || std::fs::read_to_string(project.join("bot-launches")).unwrap();
    assert_eq!(launches(), "launch\n".repeat(assignments.len()));
    let replay = activation_event(
        &bot,
        "notes",
        &format!("utc-{}", first + 1),
        "Later delivery.",
    );
    assert_eq!(
        bot_request(&client, &replay),
        json!({"type":"bot_activation_queued", "id":"event", "assignment":assignments[1]})
    );
    assert_eq!(
        bot_request(&client, &activation_daily(&bot, Value::Null)),
        json!({"type":"bot_activation_daily", "id":"daily", "botId":bot, "daily":null})
    );
    let (client, _) = restart_activation_server(&scratch, client);
    assert_assignment_list(&client, &bot, assignments);
    for (assignment, run) in assignments.iter().zip(&refused) {
        let status = bot_run("bot_assignment_status", &bot, assignment);
        assert_eq!(run_request(&client, &status), *run);
    }
    assert_eq!(launches(), "launch\n".repeat(assignments.len()));
    assert!(!project.join("bot-prompts").exists());
    assert_eq!(
        bot_request(&client, &json!({"type":"list"})),
        json!({"type":"sessions", "sessions":[]})
    );
}

#[test]
fn private_bot_activation_schedule_catches_up_its_chosen_days_once_on_the_machine_clock() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let scratch = Scratch::new("activate-schedule");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    std::fs::write(project.join("wrong-home"), "").unwrap();
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    // The machine's day, from the clock its read reports.
    let clock = bot_request(&client, &activation_read(&bot))["clock"].clone();
    let offset = clock["utcOffsetMinutes"].as_i64().unwrap() * 60;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let today = (now as i64 + offset) as u64 / 86_400;
    let first = today - 2;
    let weekday = |day: u64| (day + 4) % 7;
    let mut days = vec![weekday(first), weekday(today)];
    days.sort_unstable();
    let daily = json!({"workKey":"notes", "text":"Review the notes.", "time":"00:00", "days":days});
    assert_eq!(
        bot_request(&client, &activation_daily(&bot, daily.clone())),
        activation_rule(&bot, &daily)
    );
    // Today's 00:00 has passed: saving doesn't run it now.
    assert_assignment_list(&client, &bot, &[]);

    // A synthetic two-day outage, as in the daily catch-up above.
    let checkpoint = scratch
        .0
        .join("state")
        .join(format!("bot-{}-daily.json", bot.as_str().unwrap()));
    let stopped = scratch.command("stop").output().unwrap();
    assert_eq!(stopped.status.code(), Some(0));
    drop(client);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&checkpoint).unwrap()).unwrap();
    record["nextDay"] = json!(first);
    std::fs::write(&checkpoint, record.to_string()).unwrap();
    let client = scratch.client();
    let submissions = |client: &Connection| -> Vec<Value> {
        bot_request(client, &assignment_list(&bot))["assignments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|assignment| assignment["submissionId"].clone())
            .collect()
    };
    // The two chosen days ran, oldest first, on the machine's days; the day
    // between them (and tomorrow, should the day turn meanwhile) did not.
    let ran = vec![
        json!(format!("activation:notes:local-{first}")),
        json!(format!("activation:notes:local-{today}")),
    ];
    assert_eq!(submissions(&client), ran);
    let (client, _) = restart_activation_server(&scratch, client);
    assert_eq!(submissions(&client), ran, "each day runs once");
    assert_eq!(read_rule(&client, &bot), activation_rule(&bot, &daily));
}

#[test]
fn private_bot_activation_refusals_do_not_queue_work() {
    let scratch = Scratch::new("activate-invalid");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let mut extra = activation_daily(&bot, json!({"workKey":"notes", "text":"Review notes."}));
    extra["runNow"] = json!(true);
    for (request, error) in [
        (
            extra,
            "bot_activation_daily_set accepts only type, id, botId and daily",
        ),
        (
            activation_daily(&bot, json!({"workKey":"notes"})),
            "daily must be null or contain workKey and text, and optionally time and days",
        ),
        (
            activation_daily(
                &bot,
                json!({"workKey":"notes", "text":"Notes.", "runNow":true}),
            ),
            "daily must be null or contain workKey and text, and optionally time and days",
        ),
        (
            activation_daily(
                &bot,
                json!({"workKey":"notes", "text":"Notes.", "days":[1]}),
            ),
            "days needs a time",
        ),
    ] {
        assert_bot_refusal(&client, &request, error);
        assert_assignment_list(&client, &bot, &[]);
    }
    let bad_time = "time must be HH:MM, from 00:00 to 23:59";
    let bad_days = "days must be weekdays from 0 (Sunday) to 6, ascending, at least one";
    for (time, days, error) in [
        (json!("9:30"), json!([1]), bad_time),
        (json!("24:00"), json!([1]), bad_time),
        (json!("09:60"), json!([1]), bad_time),
        (json!(null), json!([1]), bad_time),
        (json!("09:30"), json!([]), bad_days),
        (json!("09:30"), json!([7]), bad_days),
        (json!("09:30"), json!([5, 1]), bad_days),
        (json!("09:30"), json!([1, 1]), bad_days),
        (json!("09:30"), json!("1"), bad_days),
    ] {
        let daily = json!({"workKey":"notes", "text":"Notes.", "time":time, "days":days});
        assert_bot_refusal(&client, &activation_daily(&bot, daily), error);
        assert_assignment_list(&client, &bot, &[]);
    }
    for (request, error) in [
        (
            activation_event(&bot, "invalid:key", "rev-1", "Review notes."),
            "workKey must be 1 to 64 ASCII letters, digits, dots, underscores or hyphens",
        ),
        (
            activation_event(&bot, "notes", "", "Review notes."),
            "occurrenceId must be 1 to 64 ASCII letters, digits, dots, underscores or hyphens",
        ),
        (
            activation_event(&bot, "notes", "rev-1", " \t"),
            "text must be nonblank text of up to 8192 bytes without NUL",
        ),
        (
            activation_event(
                &json!("ffffffffffffffff"),
                "notes",
                "rev-1",
                "Review notes.",
            ),
            "private bot not found",
        ),
    ] {
        assert_bot_refusal(&client, &request, error);
        assert_assignment_list(&client, &bot, &[]);
    }
    // Nothing refused was saved.
    assert_eq!(
        read_rule(&client, &bot),
        activation_rule(&bot, &Value::Null)
    );
    assert_eq!(
        bot_request(&client, &json!({"type":"list"})),
        json!({"type":"sessions", "sessions":[]})
    );
}

fn activation_read(bot: &Value) -> Value {
    json!({"type":"bot_activation_daily_get", "id":"daily", "botId":bot})
}

fn activation_rule(bot: &Value, daily: &Value) -> Value {
    json!({"type":"bot_activation_daily", "id":"daily", "botId":bot, "daily":daily})
}

/// Take the machine's clock out of a rule read's answer, checking it.
fn without_clock(mut answer: Value) -> Value {
    let clock = answer
        .as_object_mut()
        .and_then(|fields| fields.remove("clock"));
    assert!(
        clock
            .as_ref()
            .and_then(relay::MachineClock::parse)
            .is_some(),
        "{answer} {clock:?}"
    );
    answer
}

fn read_rule(client: &Connection, bot: &Value) -> Value {
    without_clock(bot_request(client, &activation_read(bot)))
}

#[test]
fn private_bot_activation_daily_reads_back_the_current_rule_per_bot() {
    let scratch = Scratch::new("activate-read");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let other = assignment_bot(&scratch, &client);
    let off = Value::Null;
    assert_eq!(read_rule(&client, &bot), activation_rule(&bot, &off));
    let daily = json!({"workKey":"daily", "text":"Review the daily notes."});
    assert_eq!(
        bot_request(&client, &activation_daily(&bot, daily.clone())),
        activation_rule(&bot, &daily)
    );
    assert_eq!(read_rule(&client, &bot), activation_rule(&bot, &daily));
    assert_eq!(read_rule(&client, &other), activation_rule(&other, &off));
    let scheduled = json!({"workKey":"daily", "text":"Weekday notes.",
        "time":"09:30", "days":[1, 2, 3, 4, 5]});
    assert_eq!(
        bot_request(&client, &activation_daily(&other, scheduled.clone())),
        activation_rule(&other, &scheduled)
    );
    let (client, _) = restart_activation_server(&scratch, client);
    assert_eq!(read_rule(&client, &bot), activation_rule(&bot, &daily));
    assert_eq!(
        read_rule(&client, &other),
        activation_rule(&other, &scheduled)
    );
    let mut extra = activation_read(&bot);
    extra["daily"] = Value::Null;
    for (request, error) in [
        (
            extra,
            "bot_activation_daily_get accepts only type, id and botId",
        ),
        (
            activation_read(&json!("ffffffffffffffff")),
            "private bot not found",
        ),
        (
            activation_read(&json!("not-a-bot")),
            "botId must be a private bot id",
        ),
    ] {
        assert_bot_refusal(&client, &request, error);
    }
    assert_eq!(
        bot_request(&client, &activation_daily(&bot, Value::Null)),
        activation_rule(&bot, &off)
    );
    assert_eq!(read_rule(&client, &bot), activation_rule(&bot, &off));
    assert_assignment_list(&client, &bot, &[]);
}

#[test]
fn private_bot_assignments_survive_restart_and_replay_only_within_their_bot() {
    let scratch = Scratch::new("assignments-restart");
    let (client, hello) = scratch.client_greeted();
    let bot = assignment_bot(&scratch, &client);
    let other = assignment_bot(&scratch, &client);
    let text = "  Summarize notes.\nKeep tabs:\tA, B.  ";
    assert_assignment_list(&client, &bot, &[]);
    assert!(relay::supports_bot_assignments(&hello));
    assert!(!relay::supports_bot_assignments(
        &json!({"botDefinitions": true})
    ));

    let other_client = scratch.client();
    let ready = std::sync::Barrier::new(2);
    let first = std::thread::scope(|scope| {
        let request = assignment_submit(&bot, "first", "manual-1", text);
        let retry = assignment_submit(&bot, "retry", "manual-1", text);
        let (ready_ref, first_client) = (&ready, &client);
        let attempt = scope.spawn(move || {
            ready_ref.wait();
            submitted_assignment(first_client, &request)
        });
        ready.wait();
        let reply = submitted_assignment(&other_client, &retry);
        assert_eq!(reply, attempt.join().unwrap());
        reply
    });
    drop(other_client);
    let second = submitted_assignment(&client, &assignment_submit(&bot, "first", "manual-2", text));
    assert_ne!(first["id"], second["id"]);
    assert_assignment_list(&client, &other, &[]);
    let other_assignment = submitted_assignment(
        &client,
        &assignment_submit(
            &other,
            "other",
            "manual-1",
            "Leave this with the other bot.",
        ),
    );

    let stopped = scratch.command("stop").output().unwrap();
    assert_eq!(stopped.status.code(), Some(0));
    assert_eq!(stopped.stdout, b"stopped\n");
    assert!(stopped.stderr.is_empty(), "{:?}", stopped.stderr);
    drop(client);

    let (client, restarted) = scratch.client_greeted();
    assert_ne!(hello["instance"], restarted["instance"]);
    let replay = assignment_submit(
        &bot,
        "retry",
        "manual-1",
        "Do not replace the original text.",
    );
    assert_eq!(
        bot_request(&client, &replay),
        json!({"type": "bot_assignment_submitted", "id": "retry", "assignment": first})
    );
    assert_assignment_list(&client, &bot, &[first, second]);
    assert_assignment_list(&client, &other, &[other_assignment]);
    assert_eq!(
        bot_request(&client, &json!({"type": "list"})),
        json!({"type": "sessions", "sessions": []})
    );
    assert!(
        !scratch
            .project()
            .join("project/conversation.jsonl")
            .exists()
    );
}

#[test]
fn private_bot_assignments_reject_bad_requests_and_keep_a_bounded_history() {
    let scratch = Scratch::new("assignments-invalid");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let text = "é".repeat(4096);
    let first = assignment_submit(&bot, "submit", &"x".repeat(256), &text);
    let mut before = vec![submitted_assignment(&client, &first)];
    let bad_text = "text must be nonblank text of up to 8192 bytes without NUL";

    for (field, value, reason) in [
        ("text", json!(""), bad_text),
        ("text", json!(" \n\t "), bad_text),
        ("text", json!(5), bad_text),
        ("text", json!("é".repeat(4097)), bad_text),
        ("text", json!("x\0y"), bad_text),
        (
            "submissionId",
            json!(""),
            "submissionId must be text of 1 to 256 bytes",
        ),
        (
            "submissionId",
            json!("x".repeat(257)),
            "submissionId must be text of 1 to 256 bytes",
        ),
        (
            "botId",
            json!("../bots.json"),
            "botId must be a private bot id",
        ),
        ("botId", json!("0000000000000000"), "private bot not found"),
        (
            "launch",
            json!({}),
            "bot_assignment_submit accepts only type, id, botId, submissionId and text",
        ),
    ] {
        let mut bad = assignment_submit(&bot, "submit", "invalid", "Valid text");
        bad[field] = value;
        assert_eq!(
            bot_request(&client, &bad),
            json!({"type": "error", "id": "submit", "message": reason})
        );
        assert_assignment_list(&client, &bot, &before);
    }
    let missing = assignment_list(&json!("0000000000000000"));
    assert_eq!(
        bot_request(&client, &missing),
        json!({"type": "error", "id": "history", "message": "private bot not found"})
    );
    let mut malformed_list = assignment_list(&bot);
    malformed_list["session"] = json!("must not be echoed");
    assert_eq!(
        bot_request(&client, &malformed_list),
        json!({"type": "error", "id": "history", "message": "bot_assignment_list accepts only type, id and botId"})
    );
    malformed_list["id"] = json!("x".repeat(257));
    assert_eq!(
        bot_request(&client, &malformed_list),
        json!({"type": "error", "message": "id must be text of 1 to 256 bytes"})
    );
    assert_assignment_list(&client, &bot, &before);

    for i in 1..128 {
        before.push(submitted_assignment(
            &client,
            &assignment_submit(&bot, "submit", &format!("manual-{i}"), "More notes."),
        ));
    }
    // Full: the oldest makes room for the newest, and a retry of a kept
    // submission still returns its original.
    let over = assignment_submit(&bot, "over", "manual-128", "One more.");
    let newest = submitted_assignment(&client, &over);
    let dropped = before.remove(0);
    before.push(newest.clone());
    assert_assignment_list(&client, &bot, &before);
    assert_eq!(submitted_assignment(&client, &over), newest);
    assert_eq!(
        submitted_assignment(
            &client,
            &assignment_submit(&bot, "submit", "manual-1", "More notes.")
        ),
        before[0]
    );
    // A dropped submission id is no longer known: retrying it is new work.
    let again = submitted_assignment(&client, &first);
    assert_ne!(again["id"], dropped["id"]);
    before.remove(0);
    before.push(again);
    assert_assignment_list(&client, &bot, &before);
}

#[test]
fn private_bot_assignments_rotate_out_the_oldest_unprotected_work_from_every_source() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let scratch = Scratch::new("assignments-rotate");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let other = assignment_bot(&scratch, &client);
    let state = dunce::canonicalize(scratch.0.join("state")).unwrap();
    let bot_id = bot.as_str().unwrap().to_owned();
    let run_file = |assignment: &Value| {
        let id = assignment["id"].as_str().unwrap();
        state.join(format!("bot-{bot_id}-assignments.{id}.run.json"))
    };
    let submit = |client: &Connection, bot: &Value, key: &str| {
        submitted_assignment(client, &assignment_submit(bot, "submit", key, "Notes."))
    };
    let reply = |client: &Connection, bot: &Value, assignment: &Value| {
        let request = assignment_reply_append(bot, &assignment["id"], "reply", "Later.");
        appended_reply(client, &request, "Later.")
    };
    let start = |client: &Connection, assignment: &Value| {
        run_request(client, &bot_run("bot_assignment_start", &bot, assignment))
    };
    let status = |client: &Connection, assignment: &Value| {
        run_request(client, &bot_run("bot_assignment_status", &bot, assignment))
    };

    // Replies first: once sessions run, their announcements interleave, so
    // later checks match answers by id.
    let elsewhere = submit(&client, &other, "elsewhere");
    let elsewhere_reply = reply(&client, &other, &elsewhere);
    let live = submit(&client, &bot, "live");
    let uncertain = submit(&client, &bot, "uncertain");
    let finished = submit(&client, &bot, "finished");
    reply(&client, &bot, &finished);
    let queued = submit(&client, &bot, "queued");
    let queued_reply = reply(&client, &bot, &queued);
    // The two oldest are protected: one still runs, one may have its prompt.
    assert_eq!(start(&client, &live)["state"], "delivered");
    std::fs::write(project.join("lost-ack"), "").unwrap();
    assert_eq!(start(&client, &uncertain)["state"], "unconfirmed");
    std::fs::remove_file(project.join("lost-ack")).unwrap();
    // The next ones are not: a refused start and queued work.
    std::fs::write(project.join("wrong-home"), "").unwrap();
    assert_eq!(start(&client, &finished)["type"], "error");
    std::fs::remove_file(project.join("wrong-home")).unwrap();
    assert!(run_file(&finished).is_file());
    let mut kept = vec![
        live.clone(),
        uncertain.clone(),
        finished.clone(),
        queued.clone(),
    ];
    for i in kept.len()..128 {
        kept.push(submit(&client, &bot, &format!("manual-{i}")));
    }
    let live_status = status(&client, &live);
    let uncertain_status = status(&client, &uncertain);
    let replies = |client: &Connection, bot: &Value, assignment: &Value| {
        run_request(client, &assignment_reply_list(bot, &assignment["id"]))
    };
    let gone = json!({"type": "error", "id": "replies",
        "message": "private bot assignment not found"});

    // A manual submission drops the oldest unprotected work with its
    // reply and its run record.
    let manual = submit(&client, &bot, "past-cap");
    kept.remove(2);
    kept.push(manual.clone());
    assert_assignment_list(&client, &bot, &kept);
    assert!(!run_file(&finished).exists());
    assert_eq!(replies(&client, &bot, &finished), gone);
    assert_eq!(
        replies(&client, &bot, &queued)["replies"],
        json!([queued_reply])
    );
    assert_eq!(submit(&client, &bot, "past-cap"), manual);
    let retried = submit(&client, &bot, "finished");
    assert_ne!(retried["id"], finished["id"]);
    kept.remove(2);
    kept.push(retried);
    assert_assignment_list(&client, &bot, &kept);
    assert_eq!(replies(&client, &bot, &queued), gone);

    // So does an event.
    let event = activated_assignment(
        &client,
        &activation_event(&bot, "inventory", "revision-1", "Check inventory."),
    );
    kept.remove(2);
    kept.push(event);
    assert_assignment_list(&client, &bot, &kept);

    // And the daily catch-up after a synthetic outage.
    let daily = json!({"workKey":"notes", "text":"Review the daily notes."});
    assert_eq!(
        run_request(&client, &activation_daily(&bot, daily.clone()))["daily"],
        daily
    );
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 86_400;
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    let checkpoint = state.join(format!("bot-{bot_id}-daily.json"));
    let mut record: Value = serde_json::from_slice(&std::fs::read(&checkpoint).unwrap()).unwrap();
    record["nextDay"] = json!(today - 2);
    std::fs::write(&checkpoint, record.to_string()).unwrap();
    let client = scratch.client();
    let history = run_request(&client, &assignment_list(&bot));
    let listed = history["assignments"].as_array().unwrap();
    assert_eq!(listed.len(), 128, "{history}");
    let days = listed
        .iter()
        .filter(|assignment| {
            assignment["submissionId"]
                .as_str()
                .unwrap()
                .starts_with("activation:notes:utc-")
        })
        .count();
    assert!((3..=4).contains(&days), "{history}");
    assert_eq!(listed[..2], kept[..2]);
    assert_eq!(listed[2..128 - days], kept[2 + days..]);
    assert_eq!(status(&client, &live), live_status);
    assert_eq!(
        status(&client, &uncertain)["state"],
        uncertain_status["state"]
    );
    assert_eq!(
        status(&client, &uncertain)["sessionId"],
        uncertain_status["sessionId"]
    );

    // Another bot keeps its work and its replies.
    assert_assignment_list(&client, &other, std::slice::from_ref(&elsewhere));
    assert_eq!(
        replies(&client, &other, &elsewhere)["replies"],
        json!([elsewhere_reply])
    );
}

#[test]
fn private_bot_assignments_refuse_new_work_while_every_stored_one_is_protected() {
    let scratch = Scratch::new("assignments-full");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    std::fs::write(project.join("lost-ack"), "").unwrap();
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let mut stored = Vec::new();
    for i in 0..128 {
        let assignment = submitted_assignment(
            &client,
            &assignment_submit(&bot, "submit", &format!("manual-{i}"), "Notes."),
        );
        let run = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
        assert_eq!(run["state"], "unconfirmed", "{run}");
        stored.push(assignment);
    }
    // The sessions they started are announced too: match the answer by id.
    let full = "at most 128 assignments can be stored per private bot";
    for request in [
        assignment_submit(&bot, "over", "over", "One more."),
        activation_event(&bot, "inventory", "revision-1", "Check."),
    ] {
        assert_eq!(
            run_request(&client, &request),
            json!({"type": "error", "id": request["id"], "message": full})
        );
    }
    assert_assignment_list(&client, &bot, &stored);
}

#[test]
fn private_bot_assignments_refuse_inaccessible_or_invalid_history_without_replacing_it() {
    let scratch = Scratch::new("assignments-storage");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let first = submitted_assignment(
        &client,
        &assignment_submit(&bot, "first", "manual-1", "Notes."),
    );
    let submit = assignment_submit(&bot, "second", "manual-2", "More notes.");
    let state = scratch.project().join("state");
    let file = state.join(format!("bot-{}-assignments.json", bot.as_str().unwrap()));
    let parked = scratch.project().join("history");
    std::fs::rename(&file, &parked).unwrap();

    let refused = |request: &Value, reason: &str| {
        assert_eq!(
            bot_request(&client, request),
            json!({"type": "error", "id": request["id"], "message": reason})
        );
    };
    let list = assignment_list(&bot);
    std::fs::create_dir(&file).unwrap();
    for request in [&list, &submit] {
        refused(request, "could not read private bot assignments");
    }
    std::fs::remove_dir(&file).unwrap();

    let other = assignment_bot(&scratch, &client);
    let other_file = state.join(format!("bot-{}-assignments.json", other.as_str().unwrap()));
    std::fs::copy(&parked, &other_file).unwrap();
    refused(
        &assignment_list(&other),
        "private bot assignment storage is invalid",
    );
    refused(
        &assignment_submit(&other, "other", "manual-1", "New notes."),
        "private bot assignment storage is invalid",
    );

    let mut not_queued = first.clone();
    not_queued["state"] = json!("running");
    for broken in [
        "{not json".into(),
        json!([not_queued]).to_string(),
        json!([first, first]).to_string(),
    ] {
        std::fs::write(&file, &broken).unwrap();
        for request in [&list, &submit] {
            refused(request, "private bot assignment storage is invalid");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
    }
    std::fs::rename(&parked, &file).unwrap();
    assert_assignment_list(&client, &bot, std::slice::from_ref(&first));

    // A readable history with an unwritable parent cannot be replaced. Root
    // bypasses the mode bits, so this fault only applies to an ordinary user.
    if unsafe { libc::geteuid() } != 0 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o500)).unwrap();
        let reply = client
            .send(&submit)
            .ok()
            .and_then(|()| plain::first_message(&client, Duration::from_secs(10)));
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            reply,
            Some(json!({"type": "error", "id": "second",
            "message": "could not save private bot assignment"}))
        );
        assert_assignment_list(&client, &bot, &[first]);
    }
}

fn assignment_reply_append(bot: &Value, assignment: &Value, reply_id: &str, text: &str) -> Value {
    json!({"type": "bot_assignment_reply_append", "id": "append", "botId": bot,
        "assignmentId": assignment, "replyId": reply_id, "text": text})
}

fn assignment_reply_list(bot: &Value, assignment: &Value) -> Value {
    json!({"type": "bot_assignment_reply_list", "id": "replies", "botId": bot,
        "assignmentId": assignment})
}

fn appended_reply(client: &Connection, request: &Value, original_text: &str) -> Value {
    let reply = json!({"botId": request["botId"], "assignmentId": request["assignmentId"],
        "replyId": request["replyId"], "text": original_text});
    assert_eq!(
        bot_request(client, request),
        json!({"type": "bot_assignment_reply_appended", "id": request["id"], "reply": reply})
    );
    reply
}

fn assert_assignment_replies(
    client: &Connection,
    bot: &Value,
    assignment: &Value,
    replies: &[Value],
) {
    assert_eq!(
        bot_request(client, &assignment_reply_list(bot, assignment)),
        json!({"type": "bot_assignment_replies", "id": "replies", "botId": bot,
            "assignmentId": assignment, "replies": replies})
    );
}

fn assert_bot_refusal(client: &Connection, request: &Value, message: &str) {
    let mut expected = json!({"type": "error", "message": message});
    if request["id"]
        .as_str()
        .is_some_and(|id| id.len() <= 256 && !id.is_empty())
    {
        expected["id"] = request["id"].clone();
    }
    assert_eq!(bot_request(client, request), expected);
}

#[test]
fn private_bot_replies_keep_historical_intake_and_survive_concurrent_retry_and_restart() {
    let scratch = Scratch::new("replies-restart");
    let (client, hello) = scratch.client_greeted();
    let bot = assignment_bot(&scratch, &client);
    let id = json!("1234567890abcdef");
    // A legacy history created before the reply capability existed.
    let assignment = json!({"id": id, "botId": bot, "submissionId": "legacy",
        "text": "Original assignment.", "state": "queued"});
    std::fs::write(
        scratch
            .project()
            .join("state")
            .join(format!("bot-{}-assignments.json", bot.as_str().unwrap())),
        json!([assignment]).to_string(),
    )
    .unwrap();
    assert_assignment_list(&client, &bot, std::slice::from_ref(&assignment));
    assert_assignment_replies(&client, &bot, &id, &[]);
    assert_eq!(hello["botAssignmentReplies"], true);
    assert_eq!(hello["botAssignments"], true);

    let text = "  Approved? Just notes.\nKeep tabs:\tA, B.  ";
    let request = assignment_reply_append(&bot, &id, "reply-1", text);
    let peer = scratch.client();
    let ready = std::sync::Barrier::new(2);
    let first = std::thread::scope(|scope| {
        let attempt = scope.spawn(|| {
            ready.wait();
            appended_reply(&peer, &request, text)
        });
        ready.wait();
        let reply = appended_reply(&client, &request, text);
        assert_eq!(attempt.join().unwrap(), reply);
        reply
    });
    drop(peer);
    assert_assignment_replies(&client, &bot, &id, std::slice::from_ref(&first));
    assert_assignment_list(&client, &bot, std::slice::from_ref(&assignment));

    let stopped = scratch.command("stop").output().unwrap();
    assert_eq!(stopped.status.code(), Some(0));
    assert_eq!(stopped.stdout, b"stopped\n");
    assert!(stopped.stderr.is_empty(), "{:?}", stopped.stderr);
    drop(client);

    let (client, restarted) = scratch.client_greeted();
    assert_ne!(hello["instance"], restarted["instance"]);
    let mut retry = assignment_reply_append(&bot, &id, "reply-1", "Do not replace.");
    retry["id"] = json!("retry");
    assert_eq!(appended_reply(&client, &retry, text), first);
    assert_assignment_replies(&client, &bot, &id, std::slice::from_ref(&first));

    let second = appended_reply(
        &client,
        &assignment_reply_append(&bot, &id, "reply-2", text),
        text,
    );
    assert_assignment_replies(&client, &bot, &id, &[first, second]);

    let resubmit = assignment_submit(&bot, "retry", "legacy", "Do not replace.");
    assert_eq!(
        bot_request(&client, &resubmit),
        json!({"type": "bot_assignment_submitted", "id": "retry", "assignment": assignment})
    );
    assert_assignment_list(&client, &bot, &[assignment]);
    assert_eq!(
        bot_request(&client, &json!({"type": "list"})),
        json!({"type": "sessions", "sessions": []})
    );
    assert!(
        !scratch
            .project()
            .join("project/conversation.jsonl")
            .exists()
    );
}

#[test]
fn private_bot_replies_stay_with_their_bot_and_assignment() {
    let scratch = Scratch::new("replies-scope");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let other = assignment_bot(&scratch, &client);
    let submit =
        |bot, key| submitted_assignment(&client, &assignment_submit(bot, "submit", key, "Notes."));
    let first = submit(&bot, "first");
    let second = submit(&bot, "second");
    let third = submit(&other, "first");
    let id = &first["id"];
    let unknown = json!("0000000000000000");

    for (target_bot, target_assignment, reason) in [
        (&other, id, "private bot assignment not found"),
        (&bot, &unknown, "private bot assignment not found"),
        (&unknown, id, "private bot not found"),
    ] {
        for request in [
            assignment_reply_append(target_bot, target_assignment, "same-id", "Rejected."),
            assignment_reply_list(target_bot, target_assignment),
        ] {
            assert_bot_refusal(&client, &request, reason);
        }
        assert_assignment_replies(&client, &bot, id, &[]);
        assert_assignment_replies(&client, &bot, &second["id"], &[]);
        assert_assignment_replies(&client, &other, &third["id"], &[]);
    }

    let peer = scratch.client();
    let ready = std::sync::Barrier::new(2);
    let first_request = assignment_reply_append(&bot, id, "same-id", "First.");
    let second_request = assignment_reply_append(&bot, &second["id"], "same-id", "Second.");
    let (first_reply, second_reply) = std::thread::scope(|scope| {
        let attempt = scope.spawn(|| {
            ready.wait();
            appended_reply(&peer, &first_request, "First.")
        });
        ready.wait();
        let reply = appended_reply(&client, &second_request, "Second.");
        (attempt.join().unwrap(), reply)
    });
    let third_reply = appended_reply(
        &client,
        &assignment_reply_append(&other, &third["id"], "same-id", "Third."),
        "Third.",
    );
    assert_assignment_replies(&client, &bot, id, &[first_reply]);
    assert_assignment_replies(&client, &bot, &second["id"], &[second_reply]);
    assert_assignment_replies(&client, &other, &third["id"], &[third_reply]);
    assert_assignment_list(&client, &bot, &[first, second]);
    assert_assignment_list(&client, &other, &[third]);
}

#[test]
fn private_bot_replies_validate_requests_and_rotate_out_the_oldest_when_full() {
    let scratch = Scratch::new("replies-limit");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let first = submitted_assignment(&client, &assignment_submit(&bot, "submit", "one", "Notes."));
    let second = submitted_assignment(
        &client,
        &assignment_submit(&bot, "submit", "two", "More notes."),
    );
    let id = &first["id"];
    let text = "é".repeat(4096);
    let initial = assignment_reply_append(&bot, id, &"x".repeat(256), &text);
    let mut replies = vec![appended_reply(&client, &initial, &text)];
    let bad_text = "text must be nonblank text of up to 8192 bytes without NUL";
    let bad_id = "replyId must be text of 1 to 256 bytes";
    for (field, value, reason) in [
        ("text", json!(""), bad_text),
        ("text", json!(" \n\t "), bad_text),
        ("text", json!(5), bad_text),
        ("text", json!("é".repeat(4097)), bad_text),
        ("text", json!("x\0y"), bad_text),
        ("replyId", json!(""), bad_id),
        ("replyId", json!(5), bad_id),
        ("replyId", json!("x".repeat(257)), bad_id),
        (
            "botId",
            json!("../bots.json"),
            "botId must be a private bot id",
        ),
        (
            "assignmentId",
            json!("../sessions.json"),
            "assignmentId must be a private bot assignment id",
        ),
        (
            "confirmed",
            json!(true),
            "bot_assignment_reply_append accepts only type, id, botId, assignmentId, replyId and text",
        ),
    ] {
        let mut bad = assignment_reply_append(&bot, id, "invalid", "Valid text.");
        bad[field] = value;
        assert_bot_refusal(&client, &bad, reason);
        assert_assignment_replies(&client, &bot, id, &replies);
    }
    let mut malformed = assignment_reply_list(&bot, id);
    malformed["session"] = json!("must not be echoed");
    assert_bot_refusal(
        &client,
        &malformed,
        "bot_assignment_reply_list accepts only type, id, botId and assignmentId",
    );
    malformed["id"] = json!("x".repeat(257));
    assert_bot_refusal(&client, &malformed, "id must be text of 1 to 256 bytes");

    for i in 1..128 {
        let request = assignment_reply_append(&bot, id, &format!("reply-{i}"), "Notes.");
        replies.push(appended_reply(&client, &request, "Notes."));
    }
    // Full: the bot's oldest reply makes room; a kept retry is unchanged and
    // a retry of the dropped one is recorded again.
    let over = assignment_reply_append(&bot, &second["id"], "extra", "One more.");
    let extra = appended_reply(&client, &over, "One more.");
    replies.remove(0);
    assert_eq!(appended_reply(&client, &over, "One more."), extra);
    assert_eq!(
        appended_reply(
            &client,
            &assignment_reply_append(&bot, id, "reply-1", "Other."),
            "Notes."
        ),
        replies[0]
    );
    assert_assignment_replies(&client, &bot, id, &replies);
    assert_assignment_replies(&client, &bot, &second["id"], &[extra]);
    let again = appended_reply(&client, &initial, &text);
    replies.remove(0);
    replies.push(again);
    assert_assignment_replies(&client, &bot, id, &replies);
    assert_assignment_list(&client, &bot, &[first, second]);
}

#[test]
fn private_bot_replies_keep_last_good_data_on_storage_failure() {
    let scratch = Scratch::new("replies-save");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let assignment =
        submitted_assignment(&client, &assignment_submit(&bot, "submit", "one", "Notes."));
    let id = &assignment["id"];
    let first = assignment_reply_append(&bot, id, "reply-1", "First.");
    let reply = appended_reply(&client, &first, "First.");
    let later = assignment_reply_append(&bot, id, "reply-2", "Second.");

    let state = scratch.project().join("state");
    let path = state.join(format!(
        "bot-{}-assignments.replies.json",
        bot.as_str().unwrap()
    ));
    let parked = scratch.project().join("replies");
    std::fs::rename(&path, &parked).unwrap();
    std::fs::write(&path, "{not json").unwrap();
    assert_bot_refusal(
        &client,
        &later,
        "private bot assignment reply storage is invalid",
    );
    assert_bot_refusal(
        &client,
        &assignment_reply_list(&bot, id),
        "private bot assignment reply storage is invalid",
    );
    assert_assignment_list(&client, &bot, std::slice::from_ref(&assignment));
    std::fs::rename(&parked, &path).unwrap();

    // Root bypasses the mode bits, so force a failed save only as an ordinary user.
    if unsafe { libc::geteuid() } != 0 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o500)).unwrap();
        let refused = client
            .send(&later)
            .ok()
            .and_then(|()| plain::first_message(&client, Duration::from_secs(10)));
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            refused,
            Some(json!({"type": "error", "id": "append",
            "message": "could not save private bot assignment reply"}))
        );
    }
    assert_assignment_replies(&client, &bot, id, &[reply]);
    assert_assignment_list(&client, &bot, &[assignment]);
}

#[test]
fn a_large_image_travels_by_reference_and_is_fetched_without_the_agent() {
    let scratch = Scratch::new("images");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    std::fs::write(project.join("big-image"), "").unwrap();

    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();

    // The history carries a reference, not the image's 300 KB.
    let snapshot = next(&client, "snapshot");
    let image = &snapshot["messages"][0]["content"][0];
    assert_eq!(image["mimeType"], "image/png");
    assert!(image.get("data").is_none(), "{image}");
    let reference = image["ref"].as_str().unwrap().to_string();

    // So does a `get_messages` answer.
    client
        .send(&relay::request(
            &session,
            "m1",
            json!({"type": "get_messages"}),
        ))
        .unwrap();
    let messages = next(&client, "response");
    assert_eq!(
        messages["record"]["data"]["messages"][0]["content"][0]["ref"],
        reference
    );

    // The server answers `get_image` from what it kept, the agent unasked.
    std::fs::remove_file(project.join("big-image")).unwrap();
    client
        .send(&relay::request(
            &session,
            "i1",
            json!({"type": "get_image", "ref": reference}),
        ))
        .unwrap();
    let fetched = next(&client, "response");
    assert_eq!(fetched["id"], "i1");
    assert_eq!(fetched["record"]["success"], true);
    assert_eq!(fetched["record"]["data"]["mimeType"], "image/png");
    assert_eq!(fetched["record"]["data"]["data"], "A".repeat(300_000));

    client
        .send(&relay::request(
            &session,
            "i2",
            json!({"type": "get_image", "ref": "unknown"}),
        ))
        .unwrap();
    let missing = next(&client, "response");
    assert_eq!(missing["record"]["success"], false);
}

/// A `save_file` command for `bytes` called `name`.
fn save_file(name: &str, bytes: &[u8]) -> Value {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    json!({"type": "save_file", "name": name, "data": data})
}

/// Save a small file for `session`: where the server says it is.
fn saved_file(client: &Connection, session: &str) -> PathBuf {
    let saved = history_request(client, session, save_file("notes.txt", b"hello"));
    assert_eq!(saved["success"], true, "{saved}");
    PathBuf::from(saved["data"]["path"].as_str().expect("a path"))
}

#[test]
fn a_file_is_kept_for_the_agent_in_the_servers_private_folder() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("upload");
    let client = scratch.client();
    let session = open_for_sweep(&client, &scratch.project().join("project"));
    let uploads = scratch.0.join("state").join("uploads");
    // Only a client that follows the session.
    let refused = run_request(
        &client,
        &relay::request(&session, "1", save_file("a.txt", b"a")),
    );
    assert_eq!(
        (&refused["type"], &refused["message"]),
        (
            &json!("error"),
            &json!("this client is not attached to that session")
        )
    );
    attach_for_sweep(&client, &session);

    let large = vec![0; 15 * 1024 * 1024 + 1];
    for (command, error) in [
        (
            json!({"type": "save_file", "name": "a.txt", "data": "not base64"}),
            "the file's data is not valid base64",
        ),
        (
            json!({"type": "save_file", "name": "a.txt"}),
            "the file's data is not valid base64",
        ),
        (
            json!({"type": "save_file", "data": "aGVsbG8="}),
            "the file has no name",
        ),
        (save_file("a.txt", &large), "the file is larger than 15 MB"),
    ] {
        let refused = history_request(&client, &session, command);
        assert_eq!(refused["success"], false);
        assert_eq!(refused["error"], error);
        assert!(refused.get("data").is_none());
        assert!(!uploads.exists(), "nothing was written: {error}");
    }

    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    for bytes in [&b"hello"[..], b""] {
        let saved = history_request(&client, &session, save_file("notes.txt", bytes));
        assert_eq!(saved["success"], true, "{saved}");
        let path = Path::new(saved["data"]["path"].as_str().unwrap());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(path.file_name().unwrap(), "notes.txt");
        assert_eq!(mode(path), 0o600);
        let folder = path.parent().unwrap();
        assert_eq!(folder.parent().unwrap(), uploads.join(&session));
        for folder in [folder, &uploads.join(&session), &uploads] {
            assert_eq!(mode(folder), 0o700);
        }
    }
}

/// S3, S8, S10: a small file uploaded through `save_file` answers with an
/// absolute path on the host whose bytes can be read back, kept under
/// `<state dir>/uploads/<session>/<id>/`, and closing the session forgets
/// that folder.
#[test]
fn a_saved_file_is_read_at_its_host_path_and_its_folder_goes_when_the_session_closes() {
    let scratch = Scratch::new("drop");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &session);

    let bytes = "las notas del telefono\n";
    let saved = history_request(&client, &session, save_file("notas.txt", bytes.as_bytes()));
    assert_eq!(saved["success"], true, "{saved}");
    let path = PathBuf::from(saved["data"]["path"].as_str().expect("a host path"));
    // The path the prompt names lives on the host, and holds what was sent.
    assert!(path.is_absolute(), "{}", path.display());
    assert_eq!(std::fs::read(&path).unwrap(), bytes.as_bytes());
    // `cat` of that path on the host prints the file's bytes.
    client
        .send(&exec(
            "cat-file",
            &cwd,
            &["cat", path.to_str().unwrap()],
            json!({}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_result", "id": "cat-file", "code": 0,
            "stdout": bytes, "stderr": "", "truncated": false})
    );

    // The file is kept in a folder of its own under the session's.
    let uploads = state_dir(&scratch).join("uploads");
    let kept = uploads.join(&session);
    let own = path.parent().expect("a folder for the file");
    assert_eq!(path.file_name().unwrap(), "notas.txt");
    assert_eq!(own.parent(), Some(kept.as_path()));
    assert!(own.is_dir(), "{}", own.display());

    // Closing the session forgets it, and the uploaded folder goes with it.
    client.send(&relay::close(&session)).unwrap();
    listed_where(&client, |listed| listed["sessions"] == json!([]));
    let mut gone = false;
    for _ in 0..200 {
        if !kept.exists() {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(gone, "{} was still there", kept.display());
    assert!(!own.exists(), "{} was still there", own.display());
}

#[test]
fn a_file_that_cannot_be_written_whole_leaves_nothing_behind() {
    let scratch = Scratch::new("upload-full");
    // A server whose files stop growing long before the one sent ends.
    let given = scratch.command("start");
    let mut limited = Command::new("/bin/sh");
    limited.args([
        "-c",
        "trap '' XFSZ; ulimit -f 1000; exec \"$0\" start",
        SERVER,
    ]);
    for (key, value) in given.get_envs() {
        match value {
            Some(value) => limited.env(key, value),
            None => limited.env_remove(key),
        };
    }
    assert!(limited.output().unwrap().status.success());
    let client = scratch.client();
    let session = open_for_sweep(&client, &scratch.project().join("project"));
    attach_for_sweep(&client, &session);
    let refused = history_request(
        &client,
        &session,
        save_file("big.bin", &vec![0; 4 * 1024 * 1024]),
    );
    assert_eq!(refused["success"], false);
    let error = refused["error"].as_str().unwrap();
    assert!(error.starts_with("could not save the file: "), "{error}");
    let uploads = scratch.0.join("state").join("uploads");
    assert_eq!(std::fs::read_dir(&uploads).unwrap().count(), 0);
    assert!(saved_file(&client, &session).exists(), "a smaller one fits");
}

#[test]
fn a_sessions_files_go_when_the_server_forgets_it() {
    let scratch = Scratch::new("upload-gone");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let open = || {
        let session = open_for_sweep(&client, &cwd);
        attach_for_sweep(&client, &session);
        let file = saved_file(&client, &session);
        client.send(&relay::detach(&session)).unwrap();
        next(&client, "detached");
        (session, file)
    };
    let gone = |file: &Path| {
        let session = file.parent().unwrap().parent().unwrap();
        for _ in 0..200 {
            if !session.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    };
    let (kept, kept_file) = open();

    // Closed with undo: only once it can't be undone.
    let (closed, file) = open();
    client.send(&relay::close_undoable(&closed, 2)).unwrap();
    entry_where(&client, &closed, |entry| entry["closed"] == true);
    assert!(file.exists(), "its close can still be undone");
    assert!(gone(&file));

    // Asleep: there is no agent whose end takes it off the list.
    let (asleep, file) = open();
    client
        .send(&json!({"type": "hibernate", "session": asleep}))
        .unwrap();
    entry_where(&client, &asleep, |entry| entry["hibernated"] == true);
    assert!(file.exists());
    client.send(&relay::close(&asleep)).unwrap();
    assert!(gone(&file));

    // Started again, it keeps those of the sessions it brings back.
    stop_server(&scratch, client);
    assert!(kept_file.exists(), "a stop forgets no session");
    let orphan = scratch.0.join("state/uploads/0123456789abcdef/x/a.txt");
    std::fs::create_dir_all(orphan.parent().unwrap()).unwrap();
    std::fs::write(&orphan, "a").unwrap();
    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    entry_where(&client, &kept, |_| true);
    assert!(gone(&orphan));
    assert!(kept_file.exists());
}

/// A session closed while its file is being written keeps none of it, and a
/// new agent for the session (`/reload`) keeps those it had.
#[test]
fn a_file_saved_as_its_session_closes_is_not_left_and_a_restart_keeps_them() {
    let scratch = Scratch::new("upload-race");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let kept = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &kept);
    let kept_file = saved_file(&client, &kept);
    let starts = || {
        let pids = std::fs::read_to_string(scratch.0.join("state/agents.pids"));
        pids.unwrap_or_default().lines().count()
    };
    let before = starts();
    client
        .send(&relay::restart(&kept, cwd.to_str().unwrap(), None, None))
        .unwrap();
    for _ in 0..200 {
        if starts() > before {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(starts() > before, "its agent started again");
    assert!(kept_file.exists());

    let closer = scratch.client();
    let large = vec![7; 8 * 1024 * 1024];
    for wait in [0, 40, 120, 250] {
        let session = open_for_sweep(&client, &cwd);
        attach_for_sweep(&client, &session);
        let request = relay::request(&session, "race", save_file("big.bin", &large));
        client.send(&request).unwrap();
        std::thread::sleep(Duration::from_millis(wait));
        closer.send(&relay::close(&session)).unwrap();
        // Answered or refused, but answered.
        loop {
            let message = plain::first_message(&client, Duration::from_secs(20)).unwrap();
            if message["id"] == "race" {
                break;
            }
        }
        let folder = scratch.0.join("state/uploads").join(&session);
        for _ in 0..100 {
            if !folder.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!folder.exists(), "closed after {wait} ms");
    }
    assert!(kept_file.exists(), "another session's stay");
}

fn oversized_fixture(name: &str) -> (Scratch, Connection, String, String) {
    let scratch = Scratch::new(name);
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let sibling = open_for_sweep(&client, &cwd);
    let normal = attach_for_sweep(&client, &sibling);
    assert_eq!(
        normal["messages"],
        json!([{"role":"user","content":"hello"}])
    );
    assert!(normal.get("omittedMessages").is_none());
    let session = open_for_sweep(&client, &cwd);
    (scratch, client, session, sibling)
}

fn history_request(client: &Connection, session: &str, command: Value) -> Value {
    let answer = run_request(client, &relay::request(session, "page", command.clone()));
    assert_eq!(answer["type"], "response");
    assert_eq!(answer["record"]["id"], "page");
    assert_eq!(answer["record"]["command"], command["type"]);
    answer["record"].clone()
}

fn history_attach(client: &Connection, session: &str) -> Value {
    client
        .send(&json!({"type":"attach","session":session,"historyPaging":true}))
        .unwrap();
    next(client, "snapshot")
}

#[test]
fn paged_history_reports_unavailable_storage_on_attach() {
    let scratch = Scratch::new("no-storage");
    std::fs::write(scratch.0.join("no-tmp"), b"not a directory").unwrap();
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    let messages = vec![json!({"role":"user","content":"hello"}); 51];
    std::fs::write(cwd.join("pages"), serde_json::to_vec(&messages).unwrap()).unwrap();
    let snapshot = history_attach(&client, &session);
    assert_eq!(snapshot["historyError"], "paging_unavailable");
    assert!(snapshot.get("historyPage").is_none());
    assert_eq!(snapshot["messages"], json!(messages));
}

#[test]
fn paged_history_recovers_after_failed_refresh() {
    let scratch = Scratch::new("recover");
    let tmp = scratch.0.join("no-tmp");
    std::fs::create_dir(&tmp).unwrap();
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    let messages = json!([{"role":"toolResult","toolName":"read","toolCallId":"c",
        "content":"x".repeat(1_100_000)}, {"role":"user","content":"end"}]);
    std::fs::write(cwd.join("pages"), serde_json::to_vec(&messages).unwrap()).unwrap();
    let snap = history_attach(&client, &session);
    std::fs::rename(&tmp, scratch.0.join("saved")).unwrap();
    let refresh = || history_request(&client, &session, json!({"type":"get_messages"}));
    let fallback = refresh();
    assert_eq!(fallback["success"], true);
    assert_eq!(fallback["data"]["historyError"], "paging_unavailable");
    assert_eq!(fallback["data"]["messages"], messages);
    assert!(fallback["data"]["historyPage"].is_null());
    let before = json!({"type":"get_history_page","cursor":snap["historyPage"]["before"]});
    let page = history_request(&client, &session, before);
    let tool = &page["data"]["messages"][0];
    assert_eq!(tool["role"], "toolResult");
    assert_eq!(tool["toolCallId"], "c");
    assert_eq!(tool["toolName"], "read");
    std::fs::create_dir(&tmp).unwrap();
    let recovered = refresh();
    assert_eq!(recovered["success"], true);
    assert!(recovered["data"]["historyPage"]["before"].is_string());
}

#[test]
fn paged_history_single_image_window_without_text() {
    let (scratch, client, session, _) = oversized_fixture("imagesonly");
    let image = json!({"type":"image","mimeType":"image/png","data":"A".repeat(200_000)});
    let messages = json!([{"role":"user","content":vec![image.clone();7]}]);
    let path = scratch.project().join("project/pages");
    std::fs::write(path, messages.to_string()).unwrap();
    let giant = &history_attach(&client, &session)["messages"][0];
    assert_eq!(giant["historyBytes"], 0);
    assert_eq!(giant["historyImageTail"], 1);
    let get = |command| history_request(&client, &session, command);
    let chunk = get(json!({"type":"get_history_chunk","ref":giant["historyRef"],"offset":0}));
    assert_eq!(chunk["data"]["text"], "");
    let images = chunk["data"]["historyImages"].as_array().unwrap();
    assert_eq!(images.len(), 7);
    for block in images {
        let fetched = get(json!({"type":"get_image","ref":block["ref"]}));
        assert_eq!(fetched["data"]["data"], image["data"]);
    }
}

#[test]
fn paged_history_round_trips_and_expires_across_attachments_and_refresh() {
    let (scratch, client, session, _) = oversized_fixture("paging");
    let path = scratch.project().join("project/pages");
    let messages: Vec<_> = (0..51)
        .map(|i| json!({"role":"user","content":i.to_string()}))
        .collect();
    std::fs::write(&path, serde_json::to_vec(&messages).unwrap()).unwrap();
    let snap = history_attach(&client, &session);
    assert_eq!(snap["historyPage"]["start"], 1);
    assert_eq!(snap["historyPage"]["total"], 51);
    assert_eq!(snap["messages"], json!(&messages[1..]));
    let before = json!({"type":"get_history_page","cursor":snap["historyPage"]["before"]});
    let older = history_request(&client, &session, before.clone());
    assert_eq!(older["data"]["messages"], json!(&messages[..1]));
    assert_eq!(older["data"]["historyPage"]["before"], Value::Null);
    let newer = history_request(
        &client,
        &session,
        json!({"type":"get_history_page","cursor":older["data"]["historyPage"]["after"]}),
    );
    assert_eq!(newer["data"]["messages"], snap["messages"]);
    assert_eq!(newer["data"]["historyPage"], snap["historyPage"]);
    let other = scratch.client();
    history_attach(&other, &session);
    assert_eq!(
        history_request(&other, &session, before.clone())["success"],
        false
    );
    let legacy = scratch.client();
    let old = attach_for_sweep(&legacy, &session);
    assert!(old.get("historyPage").is_none());
    assert_eq!(old["messages"], json!(messages));
    assert_eq!(
        history_request(&legacy, &session, before.clone())["success"],
        false
    );
    let refresh = history_request(&client, &session, json!({"type":"get_messages"}));
    assert_eq!(refresh["data"]["messages"], snap["messages"]);
    assert_ne!(
        refresh["data"]["historyPage"]["generation"],
        snap["historyPage"]["generation"]
    );
    assert_eq!(history_request(&client, &session, before)["success"], false);
    std::fs::write(path, serde_json::to_vec(&messages[..50]).unwrap()).unwrap();
    let short = history_request(&client, &session, json!({"type":"get_messages"}));
    assert_eq!(short["data"], json!({"messages":&messages[..50]}));
}

#[test]
fn paged_history_mixed_blocks_keep_images_and_readable_tool_calls() {
    let (scratch, client, session, _) = oversized_fixture("mixed");
    let image = json!({"type":"image","mimeType":"image/png","data":"A".repeat(300_000)});
    let inline = json!({"type":"image","mimeType":"image/png","data":"B".repeat(200_000)});
    let mut blocks = vec![
        json!({"type":"text","text":"intro"}),
        json!({"type":"toolCall","name":"lookup","arguments":{"query":"needle"}}),
        json!({"type":"other","nested":{"type":"image","data":"not-for-text"}}),
    ];
    blocks.extend(vec![inline.clone(); 7]);
    blocks.push(image.clone());
    let opaque = "q".repeat(600);
    let mime = format!("image/png;meta={}", "b".repeat(450));
    blocks.push(json!({"type":"image","ref":opaque,"mimeType":mime}));
    let messages = json!([{"role":"user","content":"u".repeat(1_100_000)}, {"role":"assistant","content":blocks}]);
    std::fs::write(
        scratch.project().join("project/pages"),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
    let snap = history_attach(&client, &session);
    let giant = &snap["messages"][0];
    assert_eq!(giant["role"], "assistant");
    assert!(serde_json::to_vec(&snap["messages"]).unwrap().len() <= 1024 * 1024);
    let images = giant["historyImages"].as_array().unwrap();
    assert_eq!(images.len(), 9);
    assert_eq!(images[8]["ref"], opaque);
    assert_eq!(images[8]["mimeType"], mime);
    for block in &images[..7] {
        let command = json!({"type":"get_image","ref":block["ref"]});
        let fetched = history_request(&client, &session, command);
        assert_eq!(fetched["data"]["data"], inline["data"]);
    }
    let detached = &images[7];
    assert!(detached.get("data").is_none());
    let fetched = run_request(
        &client,
        &relay::request(
            &session,
            "fetch",
            json!({"type":"get_image","ref":detached["ref"]}),
        ),
    );
    assert_eq!(fetched["record"]["success"], true);
    assert_eq!(fetched["record"]["data"]["data"], image["data"]);
    let chunk = history_request(
        &client,
        &session,
        json!({"type":"get_history_chunk","ref":giant["historyRef"],"offset":0}),
    );
    let text = chunk["data"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("intro")
            && text.contains("lookup")
            && text.contains("needle")
            && text.contains("other")
    );
    assert!(!text.contains("not-for-text") && !text.contains("BBBB"));
    assert!(chunk["data"]["next"].is_null());
    let older = history_request(
        &client,
        &session,
        json!({"type":"get_history_page","cursor":snap["historyPage"]["before"]}),
    );
    let user = &older["data"]["messages"][0];
    assert_eq!(user["role"], "user");
    assert!(user.get("historyImages").is_none());
}

#[test]
fn paged_history_windows_twenty_thousand_inline_images() {
    let (scratch, client, session, _) = oversized_fixture("many-images");
    let mut blocks = vec![json!({"type":"text","text":"界"})];
    // A one-pixel PNG with a distinct synthetic suffix after IEND.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII";
    for i in 0..20_000 {
        blocks.push(json!({"type":"image","mimeType":"image/png","data":format!("{png}A{i:08}")}));
    }
    let messages = json!([{"role":"user","content":"older"},
        {"role":"toolResult","toolCallId":"c","toolName":"read","content":blocks}]);
    std::fs::write(
        scratch.project().join("project/pages"),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
    let snap = history_attach(&client, &session);
    let giant = &snap["messages"][0];
    assert_eq!(giant["role"], "toolResult");
    assert_eq!(giant["historyBytes"], 3);
    assert!(giant.get("historyImages").is_none());
    assert!(serde_json::to_vec(giant).unwrap().len() < 1024);
    let chunk = |offset: u64| {
        history_request(
            &client,
            &session,
            json!({"type":"get_history_chunk","ref":giant["historyRef"],"offset":offset}),
        )
    };
    let mut offset = 0;
    let mut refs = Vec::new();
    let mut starts = Vec::new();
    loop {
        let data = &chunk(offset)["data"];
        assert_eq!(data["start"], offset);
        assert_eq!(data["previous"], json!(starts.last()));
        assert_eq!(data["text"], if offset == 0 { "界" } else { "" });
        let images = data["historyImages"].as_array().unwrap();
        assert!((1..=64).contains(&images.len()));
        assert!(serde_json::to_vec(images).unwrap().len() <= 65536);
        for image in images {
            assert!(image.get("data").is_none());
            assert_eq!(image["mimeType"], "image/png");
            let reference = image["ref"].as_str().unwrap();
            assert!(!reference.is_empty());
            refs.push(reference.to_owned());
        }
        starts.push(offset);
        let Some(next) = data["next"].as_u64() else {
            break;
        };
        assert!(next > offset);
        offset = next;
    }
    assert_eq!(refs.len(), 20_000);
    assert_eq!(giant["historyLast"], offset);
    for (i, start) in starts.iter().enumerate().rev() {
        let data = &chunk(*start)["data"];
        assert_eq!(data["next"], json!(starts.get(i + 1)));
        assert_eq!(data["previous"], json!(i.checked_sub(1).map(|p| starts[p])));
        for image in data["historyImages"].as_array().unwrap().iter().rev() {
            assert_eq!(image["ref"], refs.pop().unwrap());
            let fetched = history_request(
                &client,
                &session,
                json!({"type":"get_image","ref":image["ref"]}),
            );
            assert_eq!(fetched["data"]["data"], blocks[refs.len() + 1]["data"]);
        }
    }
    assert!(refs.is_empty());
    assert_eq!(chunk(offset + 1)["success"], false);
    let older = history_request(
        &client,
        &session,
        json!({"type":"get_history_page","cursor":snap["historyPage"]["before"]}),
    );
    assert_eq!(older["data"]["messages"][0]["content"], "older");
}

#[test]
fn paged_history_one_mib_text_keeps_detached_image_fetchable() {
    let (scratch, client, session, _) = oversized_fixture("giantpng");
    let png = "A".repeat(300_000);
    let messages = json!([{"role":"user","content":[{"type":"text","text":"x".repeat(1_048_576)}, {"type":"image","mimeType":"image/png","data":png}]}]);
    std::fs::write(
        scratch.project().join("project/pages"),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
    let snap = history_attach(&client, &session);
    let giant = &snap["messages"][0];
    assert_eq!(giant["role"], "user");
    assert_eq!(giant["historyBytes"], 1_048_576);
    let image = &giant["historyImages"][0];
    assert_eq!(image["mimeType"], "image/png");
    assert!(image.get("data").is_none());
    let reference = image["ref"].as_str().unwrap();
    let fetched = run_request(
        &client,
        &relay::request(
            &session,
            "fetch",
            json!({"type":"get_image","ref":reference}),
        ),
    );
    assert_eq!(fetched["record"]["success"], true);
    assert_eq!(fetched["record"]["data"]["data"], png);
}

#[test]
fn paged_history_isolates_giant_utf8_and_limits_page_bytes() {
    let (scratch, client, session, _) = oversized_fixture("fragments");
    let body = "界".repeat(400000);
    let large = json!({"role":"user","content":"b".repeat(600000)});
    let messages = json!([{"role":"user","content":"old"},{"role":"assistant","content":[{"type":"text","text":body}]},large,large]);
    std::fs::write(
        scratch.project().join("project/pages"),
        serde_json::to_vec(&messages).unwrap(),
    )
    .unwrap();
    let mut page = history_attach(&client, &session);
    for ordinal in [3, 2, 1] {
        assert_eq!(page["historyPage"]["start"], ordinal);
        assert_eq!(page["messages"].as_array().unwrap().len(), 1);
        if ordinal > 1 {
            page = history_request(
                &client,
                &session,
                json!({"type":"get_history_page","cursor":page["historyPage"]["before"]}),
            )["data"]
                .take();
        }
    }
    let giant = &page["messages"][0];
    assert_eq!(giant["historyBytes"], body.len());
    let chunk = |offset: usize| {
        history_request(
            &client,
            &session,
            json!({"type":"get_history_chunk","ref":giant["historyRef"],"offset":offset}),
        )
    };
    assert_eq!(chunk(1)["success"], false);
    let mut all = String::new();
    let mut previous = Value::Null;
    loop {
        let part = chunk(all.len());
        let data = &part["data"];
        assert_eq!(data["start"], all.len());
        assert_eq!(data["previous"], previous);
        previous = data["start"].clone();
        let text = data["text"].as_str().unwrap();
        assert!(!text.is_empty() && text.len() <= 65536);
        all.push_str(text);
        if data["next"].is_null() {
            break;
        }
        assert_eq!(data["next"], all.len());
    }
    assert_eq!(all, body);
    assert_eq!(giant["historyLast"], previous);
    history_request(&client, &session, json!({"type":"get_messages"}));
    assert_eq!(chunk(0)["success"], false);
}

/// A conversation file in `project` with `count` messages said before its
/// last compaction (and another compaction halfway through them), which kept
/// the newest of them, and what the agent holds of it.
fn compacted_conversation(project: &Path, count: usize, body: impl Fn(usize) -> Value) {
    let mut lines = vec![json!({"type":"session","version":3,"id":"s1"})];
    let mut parent = Value::Null;
    let mut add = |mut entry: Value, id: String| {
        entry["parentId"] = parent.take();
        entry["id"] = json!(id);
        parent = json!(id);
        lines.push(entry);
    };
    for n in 0..count {
        if n == count / 2 {
            let entry = json!({"type":"compaction","summary":"half","firstKeptEntryId":format!("m{}", n - 1),
                "timestamp":"2026-01-01T00:00:01.000Z"});
            add(entry, "half".into());
        }
        let message = json!({"role":"user","content":body(n),"timestamp":n});
        add(json!({"type":"message","message":message}), format!("m{n}"));
    }
    let kept = json!({"role":"user","content":body(count - 1),"timestamp":count - 1});
    let entry = json!({"type":"compaction","summary":"most","firstKeptEntryId":format!("m{}", count - 1),
        "timestamp":"2026-01-01T00:00:02.000Z"});
    add(entry, "last".into());
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(project.join("conversation.jsonl"), text).unwrap();
    let held = json!([{"role":"compactionSummary","summary":"most","timestamp":1_767_225_602_000_i64}, kept]);
    std::fs::write(project.join("pages"), held.to_string()).unwrap();
}

fn earlier_page(client: &Connection, session: &str, before: &Value) -> Value {
    let page = history_request(
        client,
        session,
        json!({"type":"get_earlier_history","before":before}),
    );
    assert_eq!(page["success"], true, "{page}");
    assert!(page["data"].to_string().len() <= 1024 * 1024 + 256);
    page["data"].clone()
}

#[test]
fn an_attached_phone_reads_a_twice_compacted_conversation_back_to_its_start() {
    let (scratch, client, session, _) = oversized_fixture("earlier");
    let project = scratch.project().join("project");
    compacted_conversation(&project, 121, |n| json!(n.to_string()));
    let snapshot = attach_for_sweep(&client, &session);
    assert_eq!(snapshot["historyBefore"], "m120");

    // Compacted again meanwhile: what was shown keeps its place.
    let file = project.join("conversation.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap();
    for entry in [
        json!({"type":"message","id":"m121","parentId":"last","message":{"role":"user","content":"121","timestamp":121}}),
        json!({"type":"compaction","id":"again","parentId":"m121","summary":"all","firstKeptEntryId":"m121",
            "timestamp":"2026-01-01T00:00:03.000Z"}),
    ] {
        text.push_str(&format!("{entry}\n"));
    }
    std::fs::write(&file, text).unwrap();

    let mut before = snapshot["historyBefore"].clone();
    let mut read = Vec::new();
    let mut sizes = Vec::new();
    while before.is_string() {
        let page = earlier_page(&client, &session, &before);
        let messages = page["messages"].as_array().unwrap().clone();
        sizes.push(messages.len());
        read.splice(0..0, messages);
        before = page["historyBefore"].clone();
    }
    assert_eq!(before, Value::Null);
    assert_eq!(sizes, [50, 50, 20]);
    let read: Vec<_> = read
        .iter()
        .map(|m| m["content"].as_str().unwrap())
        .collect();
    let all: Vec<_> = (0..120).map(|n| n.to_string()).collect();
    assert_eq!(read, all);

    // Only an entry of this conversation is a place to read from.
    for before in [
        json!("nope"),
        json!("m".repeat(100_000)),
        json!(3),
        Value::Null,
    ] {
        let refused = history_request(
            &client,
            &session,
            json!({"type":"get_earlier_history","before":before}),
        );
        assert_eq!(refused["success"], false);
        assert!(refused["error"].is_string());
    }

    // The desktop reads the same back through its pages.
    let desktop = scratch.client();
    let snapshot = history_attach(&desktop, &session);
    assert!(snapshot.get("historyBefore").is_none());
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 2);
    let generation = snapshot["historyPage"]["generation"].as_str().unwrap();
    for page in ["2", "99", "-1", "x"] {
        let command = json!({"type":"get_history_page","cursor":format!("{generation}:{page}")});
        assert_eq!(
            history_request(&desktop, &session, command)["success"],
            false
        );
    }
    let (starts, read) = pages_back(&desktop, &session, &snapshot);
    assert_eq!(starts, [120, 70, 20, 0]);
    assert_eq!(texts(&read), told_back(121));

    // A renewal reads on from the same place, and expires the cursors.
    let renewed = history_request(&desktop, &session, json!({"type":"get_messages"}));
    assert_ne!(renewed["data"]["historyPage"]["generation"], generation);
    let (starts, read) = pages_back(&desktop, &session, &renewed["data"]);
    assert_eq!(starts, [120, 70, 20, 0]);
    assert_eq!(texts(&read), told_back(121));
    let old = json!({"type":"get_history_page","cursor":snapshot["historyPage"]["before"]});
    assert_eq!(history_request(&desktop, &session, old)["success"], false);
}

/// Every message `newest`, a paged history, reads back to, oldest first, and
/// where each page starts, newest first. Read forward again, each page is the
/// same.
fn pages_back(client: &Connection, session: &str, newest: &Value) -> (Vec<u64>, Vec<Value>) {
    let part = |data: &Value| json!([data["historyPage"], data["messages"]]);
    let read = |cursor: &Value| {
        let command = json!({"type":"get_history_page","cursor":cursor});
        let page = history_request(client, session, command);
        assert_eq!(page["success"], true, "{page}");
        part(&page["data"])
    };
    let mut pages = vec![part(newest)];
    loop {
        let page = &pages.last().unwrap()[0];
        assert_eq!(page["before"].is_string(), page["start"] != 0, "{page}");
        if page["before"].is_null() {
            break;
        }
        pages.push(read(&page["before"]));
    }
    let mut starts = Vec::new();
    let mut messages = Vec::new();
    let mut end = newest["historyPage"]["total"].as_u64().unwrap();
    for (at, page) in pages.iter().enumerate() {
        let held = page[1].as_array().unwrap();
        let start = page[0]["start"].as_u64().unwrap();
        assert_eq!(page[0]["total"], newest["historyPage"]["total"]);
        assert_eq!(start + held.len() as u64, end);
        match at.checked_sub(1) {
            Some(newer) => assert_eq!(read(&page[0]["after"]), pages[newer]),
            None => assert_eq!(page[0]["after"], Value::Null),
        }
        messages.splice(0..0, held.iter().cloned());
        starts.push(start);
        end = start;
    }
    (starts, messages)
}

fn texts(messages: &[Value]) -> Vec<&str> {
    messages
        .iter()
        .map(|m| m["content"].as_str().or(m["summary"].as_str()).unwrap())
        .collect()
}

/// What [`compacted_conversation`] with `count` numbered messages tells from
/// its start: the last compaction's summary goes before what it kept.
fn told_back(count: usize) -> Vec<String> {
    let mut told: Vec<_> = (0..count).map(|n| n.to_string()).collect();
    told.insert(count - 1, "most".into());
    told
}

#[test]
fn a_desktops_pages_count_no_deleted_message() {
    let (scratch, client, session, _) = oversized_fixture("earlier-edit");
    let project = scratch.project().join("project");
    compacted_conversation(&project, 4, |n| json!(n.to_string()));
    let file = project.join("conversation.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap();
    for entry in [
        json!({"type":"context_edit","id":"x1","parentId":"last","targetId":"m0","replacement":null}),
        json!({"type":"context_edit","id":"x2","parentId":"x1","targetId":"m1","replacement":{"content":"short"}}),
    ] {
        text.push_str(&format!("{entry}\n"));
    }
    std::fs::write(&file, text).unwrap();
    let snapshot = history_attach(&client, &session);
    assert_eq!(snapshot["historyPage"]["total"], 4);
    let (starts, read) = pages_back(&client, &session, &snapshot);
    assert_eq!(starts, [2, 0]);
    assert_eq!(texts(&read), ["short", "2", "most", "3"]);
}

#[test]
fn a_snapshot_says_nothing_of_earlier_messages_when_there_are_none() {
    let (scratch, client, session, _) = oversized_fixture("no-earlier");
    let project = scratch.project().join("project");
    let snapshot = attach_for_sweep(&client, &session);
    assert!(snapshot.get("historyBefore").is_none(), "never compacted");
    compacted_conversation(&project, 2, |n| json!(n.to_string()));
    std::fs::write(project.join("conversation.jsonl"), "").unwrap();
    let snapshot = attach_for_sweep(&scratch.client(), &session);
    assert!(snapshot.get("historyBefore").is_none(), "not in its file");
    assert_eq!(snapshot["messages"].as_array().unwrap().len(), 2);
    let desktop = history_attach(&scratch.client(), &session);
    assert!(desktop.get("historyPage").is_none(), "nor for the desktop");
    assert!(desktop.get("historyError").is_none());
    assert_eq!(desktop["messages"], snapshot["messages"]);
    std::fs::remove_file(project.join("conversation.jsonl")).unwrap();
    let unread = history_attach(&scratch.client(), &session);
    assert!(unread.get("historyPage").is_none(), "without its file");
    assert_eq!(unread["messages"], snapshot["messages"]);
}

#[test]
fn earlier_messages_over_a_page_are_cut_and_their_images_fetched() {
    let (scratch, client, session, _) = oversized_fixture("earlier-big");
    let project = scratch.project().join("project");
    let image = json!({"type":"image","mimeType":"image/png","data":"A".repeat(2_000_000)});
    compacted_conversation(&project, 5, |n| match n {
        1 => json!([{"type":"text","text":"ñ".repeat(1_500_000)}]),
        2 => json!([{"type":"text","text":"look"}, image]),
        n => json!(n.to_string()),
    });
    let snapshot = attach_for_sweep(&client, &session);
    let newest = earlier_page(&client, &session, &snapshot["historyBefore"]);
    let messages = newest["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "the next one doesn't fit");
    let fetched = history_request(
        &client,
        &session,
        json!({"type":"get_image","ref":messages[0]["content"][1]["ref"]}),
    );
    assert_eq!(fetched["data"]["data"], image["data"]);
    let big = earlier_page(&client, &session, &newest["historyBefore"]);
    assert_eq!(big["messages"].as_array().unwrap().len(), 1);
    let text = big["messages"][0]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("ñññ") && text.ends_with('…') && text.len() > 100_000);
    let first = earlier_page(&client, &session, &big["historyBefore"]);
    assert_eq!(first["messages"][0]["content"], "0");
    assert_eq!(first["historyBefore"], Value::Null);

    // The desktop reads the one over a page in parts, whole.
    let desktop = scratch.client();
    let snapshot = history_attach(&desktop, &session);
    let (starts, read) = pages_back(&desktop, &session, &snapshot);
    assert_eq!(starts, [4, 2, 1, 0]);
    let mut text = String::new();
    while text.len() < 3_000_000 {
        let command =
            json!({"type":"get_history_chunk","ref":read[1]["historyRef"],"offset":text.len()});
        let part = history_request(&desktop, &session, command);
        assert_eq!(part["success"], true, "{part}");
        text.push_str(part["data"]["text"].as_str().unwrap());
    }
    assert!(text == "ñ".repeat(1_500_000));
    let command = json!({"type":"get_image","ref":read[2]["content"][1]["ref"]});
    let fetched = history_request(&desktop, &session, command);
    assert_eq!(fetched["data"]["data"], image["data"]);
}

#[test]
fn messages_a_snapshot_left_out_for_the_line_limit_are_read_back() {
    let (scratch, client, session, _) = oversized_fixture("earlier-cut");
    let project = scratch.project().join("project");
    compacted_conversation(&project, 4, |n| json!(n.to_string()));
    let big = "x".repeat(12 * 1024 * 1024);
    let held: Vec<_> = (0..4)
        .map(|n| json!({"role":"user","content":big,"timestamp":n}))
        .collect();
    std::fs::write(project.join("pages"), json!(held).to_string()).unwrap();
    let snapshot = attach_for_sweep(&client, &session);
    assert_eq!(snapshot["omittedMessages"], 2);
    assert_eq!(snapshot["historyBefore"], "m2");
    let page = earlier_page(&client, &session, &snapshot["historyBefore"]);
    assert_eq!(page["messages"].as_array().unwrap().len(), 2);
}

#[test]
fn a_snapshots_cursor_is_read_from_the_file_that_snapshot_named() {
    let scratch = Scratch::new("earlier-file");
    let client = scratch.client();
    let project = scratch.project().join("project");
    // Its agent names no file when it starts, as before a `/resume`.
    std::fs::write(project.join("no-file"), "").unwrap();
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    std::fs::remove_file(project.join("no-file")).unwrap();
    compacted_conversation(&project, 3, |n| json!(n.to_string()));
    let other = scratch.client();
    let snapshot = attach_for_sweep(&other, &session);
    let page = earlier_page(&other, &session, &snapshot["historyBefore"]);
    assert_eq!(page["messages"].as_array().unwrap().len(), 2);
}

fn oversized_payload(scratch: &Scratch) {
    std::fs::write(
        scratch.project().join("project/oversized"),
        vec![b'x'; 32 * 1024 * 1024],
    )
    .unwrap();
}

fn assert_sibling_rpc(client: &Connection, sibling: &str) {
    let reply = run_request(
        client,
        &relay::request(sibling, "still-live", json!({"type":"get_state"})),
    );
    assert_eq!(reply["session"], sibling);
    assert_eq!(reply["record"]["id"], "still-live");
    assert_eq!(reply["record"]["data"]["isStreaming"], false);
}

#[test]
fn oversized_snapshot_preserves_recent_history_state_and_questions() {
    let (scratch, client, session, sibling) = oversized_fixture("big-snap");
    let other = scratch.client();
    attach_for_sweep(&other, &session);
    run_request(
        &other,
        &relay::request(&session, "ask", json!({"type":"ask","tag":"q1"})),
    );
    oversized_payload(&scratch);
    let snapshot = attach_for_sweep(&client, &session);
    assert_eq!(snapshot["omittedMessages"], 1);
    assert_eq!(
        snapshot["messages"],
        json!([{"role":"user","content":"recent"}])
    );
    assert_eq!(snapshot["state"]["isStreaming"], false);
    assert_eq!(snapshot["questions"][0]["id"], "q1");
    assert_sibling_rpc(&client, &sibling);
}

#[test]
fn oversized_history_reply_keeps_both_ids_and_recent_messages() {
    let (scratch, client, session, sibling) = oversized_fixture("big-rpc");
    attach_for_sweep(&client, &session);
    let request = relay::request(&session, "history", json!({"type":"get_messages"}));
    let normal = run_request(&client, &request);
    assert_eq!(
        normal["record"]["data"],
        json!({"messages":[{"role":"user","content":"hello"}]})
    );
    let switch = json!({"type":"switch_session","sessionPath":"saved.jsonl"});
    let switched = run_request(&client, &relay::request(&session, "switch", switch));
    assert_eq!(switched["record"]["success"], true);
    // A real suffix still spans many MiB. Keep complete messages in order,
    // not just the final small entry or part of the oldest one.
    let n = 11 * 1024 * 1024;
    let payload =
        ["a".repeat(n), "b".repeat(n), "c".repeat(n)].join(r#""},{"role":"user","content":""#);
    let file = scratch.project().join("project/oversized");
    std::fs::write(&file, &payload).unwrap();
    let reply = run_request(&client, &request);
    assert_eq!(reply["session"], session);
    assert_eq!(reply["record"]["id"], "history");
    assert_eq!(reply["record"]["success"], true);
    let data = &reply["record"]["data"];
    assert_eq!(data["omittedMessages"], 1);
    let messages = data["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    for (message, byte) in messages.iter().zip(*b"bc") {
        let content = message["content"].as_str().unwrap();
        assert_eq!(content.len(), n);
        assert!(content.bytes().all(|b| b == byte));
    }
    assert_eq!(messages[2]["content"], "recent");
    assert!(std::fs::read(file).unwrap() == payload.as_bytes());
    assert_sibling_rpc(&client, &sibling);
}

#[test]
fn oversized_non_history_reply_returns_correlated_error() {
    let (scratch, client, session, sibling) = oversized_fixture("big-reply");
    attach_for_sweep(&client, &session);
    oversized_payload(&scratch);
    let reply = run_request(
        &client,
        &relay::request(&session, "large", json!({"type":"large-reply"})),
    );
    assert_eq!(
        reply,
        json!({"type":"error","session":session,"id":"large","message":"session record exceeds the relay line limit"})
    );
    assert_sibling_rpc(&client, &sibling);
}

#[test]
fn oversized_event_reports_only_its_session() {
    let (scratch, client, session, sibling) = oversized_fixture("big-event");
    attach_for_sweep(&client, &session);
    oversized_payload(&scratch);
    client
        .send(&relay::request(
            &session,
            "event",
            json!({"type":"large-event"}),
        ))
        .unwrap();
    assert_eq!(
        next(&client, "error"),
        json!({"type":"error","session":session,"message":"session record exceeds the relay line limit"})
    );
    assert_eq!(next(&client, "response")["id"], "event");
    // The attachment goes on: the session's next records still arrive.
    client
        .send(&relay::request(&session, "run", json!({"type":"run"})))
        .unwrap();
    let event = next(&client, "event");
    assert_eq!(event["session"], session);
    assert_eq!(event["record"]["type"], "agent_start");
    assert_eq!(next(&client, "response")["id"], "run");
    assert_sibling_rpc(&client, &sibling);
}

/// The user's case end to end: a huge tool result is dropped live, and the
/// snapshot its tab resyncs to, with that result as the newest message,
/// still fits a line (its page holds a placeholder), so the tab warns and
/// keeps following instead of waiting for a snapshot that never comes.
#[test]
fn a_tab_resyncs_past_a_dropped_giant_record_that_is_now_the_newest_message() {
    use pi_rpc::Incoming;
    use pi_rpc::remote::{RECORD_DROPPED, RemoteSession, SNAPSHOT};
    use std::sync::Arc;

    let (scratch, client, session, _sibling) = oversized_fixture("big-resync");
    let client = Arc::new(client);
    let (tab, rx) = RemoteSession::new(&session);
    // What the app's follow loop does: hand the tab its session's messages.
    let follow = |until: &dyn Fn(&Incoming) -> bool| -> Vec<Incoming> {
        let mut seen = Vec::new();
        loop {
            while let Ok(item) = rx.try_recv() {
                let done = until(&item);
                seen.push(item);
                if done {
                    return seen;
                }
            }
            let message = plain::first_message(&client, Duration::from_secs(20))
                .expect("the tab is waiting for its session");
            if message["session"] == session {
                tab.deliver(&message);
            }
        }
    };
    let event = |kind: &'static str| move |item: &Incoming| matches!(item, Incoming::Event(v) if v["type"] == kind);
    tab.attach(client.clone());
    follow(&event(SNAPSHOT));

    oversized_payload(&scratch);
    let giant = json!({"role":"toolResult","toolCallId":"t1","toolName":"bash",
        "content":[{"type":"text","text":"x".repeat(33 * 1024 * 1024)}]});
    std::fs::write(
        scratch.project().join("project/pages"),
        serde_json::to_vec(&json!([{"role":"user","content":"hello"}, giant])).unwrap(),
    )
    .unwrap();
    client
        .send(&relay::request(
            &session,
            "big",
            json!({"type":"large-event"}),
        ))
        .unwrap();
    let seen = follow(&event(RECORD_DROPPED));
    assert!(
        !seen
            .iter()
            .any(|item| matches!(item, Incoming::Stderr(_) | Incoming::Exited(_)))
    );
    let snapshot = seen
        .iter()
        .find_map(|item| match item {
            Incoming::Event(v) if v["type"] == SNAPSHOT => Some(v),
            _ => None,
        })
        .expect("the resync's snapshot");
    let newest = snapshot["messages"].as_array().unwrap().last().unwrap();
    assert!(newest["historyRef"].is_string(), "{newest}");
    assert_eq!(newest["toolCallId"], "t1");
    assert!(tab.following());

    // The session goes on through the same tab.
    client
        .send(&relay::request(&session, "run", json!({"type":"run"})))
        .unwrap();
    follow(&|item| matches!(item, Incoming::Event(v) if v["type"] == "agent_start"));
    assert!(tab.following());
}

/// An open question over the line limit is in every snapshot of its
/// session, so the tab's resync after it was dropped live can't succeed:
/// the tab says why and stops instead of waiting for a snapshot.
#[test]
fn a_tab_whose_replacement_snapshot_is_too_large_stops_with_the_reason() {
    use pi_rpc::Incoming;
    use pi_rpc::remote::{RemoteSession, SNAPSHOT};
    use std::sync::Arc;

    let (scratch, client, session, _sibling) = oversized_fixture("big-ask");
    let client = Arc::new(client);
    let (tab, rx) = RemoteSession::new(&session);
    tab.attach(client.clone());
    let mut seen = Vec::new();
    let mut follow = |until: &dyn Fn(&Incoming) -> bool| loop {
        if let Ok(item) = rx.try_recv() {
            let done = until(&item);
            seen.push(item);
            if done {
                return;
            }
            continue;
        }
        let message = plain::first_message(&client, Duration::from_secs(20))
            .expect("the tab is waiting for its session");
        if message["session"] == session {
            tab.deliver(&message);
        }
    };
    follow(&|item| matches!(item, Incoming::Event(v) if v["type"] == SNAPSHOT));
    oversized_payload(&scratch);
    client
        .send(&relay::request(
            &session,
            "ask",
            json!({"type":"large-ask","tag":"q1"}),
        ))
        .unwrap();
    follow(&|item| matches!(item, Incoming::Exited(_)));
    assert!(matches!(&seen[seen.len() - 2],
        Incoming::Stderr(why) if why == "The server refused this session: session record exceeds the relay line limit."));
    assert!(!tab.following());
}

#[test]
fn a_session_started_over_stdio_outlives_its_client_and_answers_the_next() {
    let scratch = Scratch::new("life");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();

    let first = scratch.client();
    first
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let listed = next(&first, "sessions");
    assert_eq!(listed["sessions"][0]["title"], "project");
    assert_eq!(listed["sessions"][0]["cwd"], project.to_str().unwrap());
    let opened = next(&first, "opened");
    assert_eq!(opened["id"], "o1");
    let session = opened["session"].as_str().unwrap().to_string();

    first.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&first, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(snapshot["state"]["isStreaming"], false);

    // A request comes back under the client's own id.
    let prompt = json!({"type": "prompt", "message": "hi"});
    first
        .send(&relay::request(&session, "mine-1", prompt))
        .unwrap();
    let response = next(&first, "response");
    assert_eq!(response["id"], "mine-1");
    assert_eq!(response["record"]["id"], "mine-1");

    // The client disconnects; the session keeps running for the next one,
    // which finds the question the agent asked meanwhile in its snapshot.
    first
        .send(&relay::request(
            &session,
            "mine-2",
            json!({"type": "ask", "tag": "q1"}),
        ))
        .unwrap();
    next(&first, "response");
    drop(first);

    let second = scratch.client();
    second.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&second, "sessions")["sessions"][0]["id"], session);
    second.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&second, "snapshot");
    assert_eq!(snapshot["questions"][0]["id"], "q1");

    // An answer that doesn't fit is refused; one that does resolves it once.
    let wrong = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Value("x".into()));
    second.send(&wrong).unwrap();
    assert_eq!(
        next(&second, "error")["message"],
        "that answer does not fit the question"
    );
    let right = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Confirmed(true));
    second.send(&right).unwrap();
    assert_eq!(next(&second, "resolved")["id"], "q1");
    second.send(&right).unwrap();
    assert_eq!(
        next(&second, "error")["message"],
        "that question was already answered, or it expired"
    );

    // Closing it stops the agent: attached clients are told, and it leaves
    // the list. Either may come first: the server says each from its own
    // thread (the attachment's forwarder, the session's follower).
    second.send(&relay::close(&session)).unwrap();
    let (mut detached, mut unlisted) = (false, false);
    while !(detached && unlisted) {
        let message = plain::first_message(&second, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("closed, detached: {detached}, unlisted: {unlisted}"));
        match message["type"].as_str() {
            Some("detached") => {
                assert_eq!(message["session"], session);
                detached = true;
            }
            Some("sessions") => unlisted |= message["sessions"] == json!([]),
            _ => {}
        }
    }
}

#[test]
fn browsing_lists_a_folder_and_says_why_it_cant() {
    let scratch = Scratch::new("browse");
    let project = scratch.project().join("project");
    std::fs::create_dir_all(project.join("app/.git")).unwrap();
    std::fs::create_dir_all(project.join("notes")).unwrap();
    std::fs::write(project.join("readme.md"), "hi").unwrap();
    let client = scratch.client();
    client
        .send(&relay::browse("b1", project.to_str().unwrap()))
        .unwrap();
    let folder = next(&client, "folder");
    assert_eq!(folder["id"], "b1");
    let (path, mut entries) = relay::parse_folder(&folder).unwrap();
    assert_eq!(
        Path::new(&path),
        project.canonicalize().unwrap(),
        "the absolute path"
    );
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let seen: Vec<(&str, bool, bool)> = entries
        .iter()
        .map(|e| (e.name.as_str(), e.dir, e.repo))
        .collect();
    assert_eq!(
        seen,
        [
            ("app", true, true),
            ("notes", true, false),
            ("readme.md", false, false)
        ]
    );

    client
        .send(&relay::browse("b2", "/definitely/not/here/gentle"))
        .unwrap();
    let error = next(&client, "error");
    assert_eq!(error["id"], "b2");
}

/// A folder named with a trailing space is the one browsed, opened and run
/// in, not its namesake without the space; a blank folder is refused.
#[test]
fn a_folder_named_with_a_trailing_space_is_used_as_named() {
    let scratch = Scratch::new("spaced");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let spaced = project.join("app ");
    std::fs::create_dir_all(&spaced).unwrap();
    std::fs::write(spaced.join("spaced.txt"), "").unwrap();
    std::fs::create_dir_all(project.join("app")).unwrap();
    std::fs::write(project.join("app/plain.txt"), "").unwrap();
    let spaced_text = spaced.to_str().unwrap();
    let (client, _) = scratch.client_greeted();

    client.send(&relay::browse("b1", spaced_text)).unwrap();
    let (path, entries) = relay::parse_folder(&next(&client, "folder")).unwrap();
    assert_eq!(path, spaced_text);
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["spaced.txt"]);

    client
        .send(&exec("e1", &spaced, &["sh", "-c", "pwd"], json!({})))
        .unwrap();
    assert_eq!(exec_answer(&client)["stdout"], format!("{spaced_text}\n"));

    client.send(&relay::open("o1", spaced_text)).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0]["cwd"], spaced_text);
    assert_eq!(listed["sessions"][0]["title"], "app ");
    assert_eq!(next(&client, "opened")["id"], "o1");

    client.send(&relay::open("o2", "   ")).unwrap();
    assert_eq!(next(&client, "error")["id"], "o2");
}

#[test]
fn opening_a_folder_that_is_not_there_says_why() {
    let scratch = Scratch::new("missing");
    let client = scratch.client();
    client
        .send(&relay::open("o1", "/definitely/not/here/gentle"))
        .unwrap();
    let error = next(&client, "error");
    assert_eq!(error["id"], "o1");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .starts_with("/definitely/not/here/gentle:")
    );
}

/// A stand-in for the Pi package the sign-in helper drives
/// (`@earendil-works/pi-coding-agent`'s `dist/index.js`): one provider,
/// OpenAI, signed in with an API key it asks for after showing a sign-in
/// page, kept in `auth.json` in the agent dir the helper is given. Each
/// helper adds its pid to `helper.pids` there. Signing in to `quits`
/// prints a line longer than 1 MiB and exits.
const FAKE_PI: &str = r#"
import { appendFileSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
export const getAgentDir = () => process.env.PI_CODING_AGENT_DIR;
mkdirSync(getAgentDir(), { recursive: true });
appendFileSync(join(getAgentDir(), "helper.pids"), `${process.pid}\n`);
const auth = () => join(getAgentDir(), "auth.json");
export class SettingsManager {
  static create() { return { getOrCreateDeviceId: () => "device" }; }
}
export class ModelRuntime {
  static async create() { return new ModelRuntime(); }
  getProviders() { return [{ id: "openai", name: "OpenAI", auth: { apiKey: { login: true } } }]; }
  getProviderAuthStatus() { return existsSync(auth()) ? { configured: true, source: "stored" } : { configured: false }; }
  async login(provider, authType, callbacks) {
    if (provider === "quits") {
      const line = JSON.stringify({ type: "event", event: { type: "info", message: "x".repeat(1100000) } });
      process.stdout.write(`${line}\n`, () => process.exit(0));
      return new Promise(() => {});
    }
    callbacks.notify({ type: "auth_url", url: "https://example.test/sign-in" });
    const key = await callbacks.prompt({ type: "secret", message: "API key" });
    writeFileSync(auth(), JSON.stringify({ [provider]: { type: authType, key } }));
  }
  async logout() { rmSync(auth(), { force: true }); }
}
"#;

/// Whether process `pid` is gone (or a zombie no more), within ten seconds.
fn gone(pid: &str) -> bool {
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < until {
        if gone_now(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// The next answer about sign-in helper `id` (`login_message` and
/// `login_closed` for it, or an `error` naming it), others skipped.
fn login_reply(connection: &Connection, id: &str) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(20))
            .unwrap_or_else(|| panic!("no answer about {id} came"));
        if message["id"] == id {
            return message;
        }
    }
}

/// The next message sign-in helper `id` wrote.
fn helper_wrote(connection: &Connection, id: &str) -> Value {
    let reply = login_reply(connection, id);
    assert_eq!(reply["type"], "login_message", "{reply}");
    reply["message"].clone()
}

/// A client of a server whose machine has gentle-pi with the stand-in Pi
/// package ([`FAKE_PI`]), past `hello`, and that machine's agent dir
/// (its credentials file, its helpers' `helper.pids`).
fn sign_in_client(scratch: &Scratch) -> (Connection, PathBuf) {
    let home = scratch.0.join("home");
    let gentle_pi = scratch.0.join("gp");
    let pi = gentle_pi.join("node_modules/@earendil-works/pi-coding-agent");
    std::fs::create_dir_all(pi.join("dist")).unwrap();
    std::fs::create_dir_all(gentle_pi.join("bin")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(gentle_pi.join("package.json"), r#"{"name":"gentle-pi"}"#).unwrap();
    std::fs::write(gentle_pi.join("bin/gentle-shell.mjs"), "").unwrap();
    std::fs::write(
        pi.join("package.json"),
        r#"{"name":"@earendil-works/pi-coding-agent","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(pi.join("dist/index.js"), FAKE_PI).unwrap();

    // Without the Claude and Antigravity of who runs the tests.
    let path = std::env::var_os("PATH").unwrap();
    let others = std::env::split_paths(&path)
        .filter(|dir| !dir.join("claude").exists() && !dir.join("agy").exists());
    let path = std::env::join_paths(others).unwrap();
    let mut stdio = scratch.command("stdio");
    stdio
        .env("HOME", &home)
        .env("PATH", path)
        .env("SHELL", "/bin/sh")
        .env("GENTLE_SHELL_BIN", gentle_pi.join("bin/gentle-shell.mjs"));
    // Where this test runs (an agent's tab) names its own homes.
    for key in [
        "PI_CODING_AGENT_DIR",
        "GENTLE_SHELL_HOME",
        "GENTLE_SHELL_ARGS",
        "GENTLE_SHELL_CONFIG",
        "GENTLE_SHELL_USER_PI_HOME",
        "GENTLE_PI_CONFIG_HOME",
    ] {
        stdio.env_remove(key);
    }
    let child = stdio
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let client = Connection::plain(Stream::Child(child), "test".into()).unwrap();
    let hello = plain::greet(&client, Duration::from_secs(20))
        .unwrap()
        .unwrap();
    assert!(plain::runs_login(&hello), "{hello}");
    (client, home.join(".gentle-shell/agent"))
}

/// A client signs in on the server's machine through the server's own
/// sign-in helper, which writes that machine's `auth.json` (under the
/// server's homes): the sign-in page, the prompt and its answer, as the
/// app's Sign in does here. Closing the helper, or the client leaving,
/// stops it; one client has at most two open, one per id.
#[test]
fn a_client_signs_in_on_the_servers_machine_through_its_helper() {
    let scratch = Scratch::new("login");
    let (client, agent) = sign_in_client(&scratch);

    client.send(&relay::login_open("s1")).unwrap();
    assert_eq!(login_reply(&client, "s1"), relay::login_opened("s1"));
    assert_eq!(helper_wrote(&client, "s1"), json!({"type": "ready"}));
    let list = relay::login_input("s1", &pi_rpc::LoginRequest::List);
    client.send(&list).unwrap();
    let providers = helper_wrote(&client, "s1");
    assert_eq!(providers["providers"][0]["id"], "openai", "{providers}");
    assert_eq!(providers["providers"][0]["configured"], false);

    let login = pi_rpc::LoginRequest::Login {
        provider: "openai".into(),
        oauth: false,
    };
    client.send(&relay::login_input("s1", &login)).unwrap();
    assert_eq!(
        helper_wrote(&client, "s1"),
        json!({"type": "event", "event": {"type": "auth_url", "url": "https://example.test/sign-in"}})
    );
    let prompt = helper_wrote(&client, "s1");
    assert_eq!(prompt["type"], "prompt", "{prompt}");
    assert_eq!(prompt["prompt"]["type"], "secret");
    let answer = pi_rpc::LoginRequest::Answer {
        id: prompt["id"].as_u64().unwrap(),
        value: "sk-on-the-server".into(),
    };
    client.send(&relay::login_input("s1", &answer)).unwrap();
    assert_eq!(
        helper_wrote(&client, "s1"),
        json!({"type": "done", "provider": "openai"})
    );
    client.send(&list).unwrap();
    let providers = helper_wrote(&client, "s1");
    assert_eq!(providers["providers"][0]["configured"], true, "{providers}");
    assert_eq!(providers["providers"][0]["source"], "stored");
    // The server's machine's auth.json: its homes, under its HOME.
    let saved = std::fs::read_to_string(agent.join("auth.json")).unwrap();
    assert!(saved.contains("sk-on-the-server"), "{saved}");

    // One per id, at most two at once.
    client.send(&relay::login_open("s1")).unwrap();
    assert_eq!(
        login_reply(&client, "s1"),
        json!({"type": "error", "id": "s1", "message": "a sign-in helper by that id is open"})
    );
    client.send(&relay::login_open("s2")).unwrap();
    assert_eq!(login_reply(&client, "s2"), relay::login_opened("s2"));
    client.send(&relay::login_open("s3")).unwrap();
    assert_eq!(
        login_reply(&client, "s3"),
        json!({"type": "error", "id": "s3",
            "message": "at most 2 sign-in helpers may be open at once"})
    );

    // Closing it stops it, and says so.
    let pids = || std::fs::read_to_string(agent.join("helper.pids")).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while pids().lines().count() < 2 {
        assert!(std::time::Instant::now() < until, "s2 never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    let first = pids().lines().next().unwrap().to_string();
    client.send(&relay::login_close("s1")).unwrap();
    loop {
        let reply = login_reply(&client, "s1");
        if reply["type"] == "login_closed" {
            break;
        }
        assert_eq!(reply["type"], "login_message", "{reply}");
    }
    assert!(gone(&first), "helper {first} still runs after its close");
    client.send(&list).unwrap();
    assert_eq!(
        login_reply(&client, "s1"),
        json!({"type": "error", "id": "s1", "message": "there is no such sign-in helper"})
    );

    // The client leaving stops the one it left open.
    let second = pids().lines().nth(1).unwrap().to_string();
    assert!(!gone_now(&second), "s2 runs while its client is here");
    drop(client);
    assert!(
        gone(&second),
        "helper {second} still runs after its client left"
    );
}

/// What the server's sign-in refuses, it refuses without repeating it: an
/// answer too long or not text, a request of a type the helper doesn't
/// take. A valid answer lands in the machine's credentials. A helper that
/// ends on its own (after a line too long to relay) is closed once and
/// leaves no helper behind; a close frees its slot. Nothing it was given
/// reaches the server's log.
#[test]
fn a_servers_sign_in_refuses_without_repeating_and_closes_once() {
    let scratch = Scratch::new("login-edge");
    let (client, agent) = sign_in_client(&scratch);
    let input =
        |id: &str, request: Value| json!({"type": "login_input", "id": id, "request": request});
    let refused = |id: &str| {
        let reply = login_reply(&client, id);
        assert_eq!(reply["type"], "error", "{reply}");
        reply["message"].as_str().unwrap().to_string()
    };

    client.send(&relay::login_open("s1")).unwrap();
    assert_eq!(login_reply(&client, "s1"), relay::login_opened("s1"));
    assert_eq!(helper_wrote(&client, "s1"), json!({"type": "ready"}));

    let oversized = format!("sk-oversized-{}", "k".repeat(64 * 1024));
    let not_text = "sk-not-text-secret";
    let unknown = "sk-unknown-type-secret";
    let valid = "sk-valid-secret";
    let too_long = "an answer must be text of at most 65536 bytes";
    client
        .send(&input(
            "s1",
            json!({"type": "response", "id": 1, "value": oversized}),
        ))
        .unwrap();
    let why = refused("s1");
    assert_eq!(why, too_long);
    assert!(!why.contains("sk-oversized"), "{why}");
    client
        .send(&input(
            "s1",
            json!({"type": "response", "id": 1, "value": {"key": not_text}}),
        ))
        .unwrap();
    let why = refused("s1");
    assert_eq!(why, too_long);
    assert!(!why.contains(not_text), "{why}");
    client
        .send(&input("s1", json!({"type": "run", "code": unknown})))
        .unwrap();
    let why = refused("s1");
    assert_eq!(
        why,
        "request must be list, login, logout, install, response, cancel_prompt or cancel"
    );
    assert!(!why.contains(unknown), "{why}");

    let login = pi_rpc::LoginRequest::Login {
        provider: "openai".into(),
        oauth: false,
    };
    client.send(&relay::login_input("s1", &login)).unwrap();
    assert_eq!(helper_wrote(&client, "s1")["event"]["type"], "auth_url");
    let prompt = helper_wrote(&client, "s1");
    assert_eq!(prompt["type"], "prompt", "{prompt}");
    let answer = pi_rpc::LoginRequest::Answer {
        id: prompt["id"].as_u64().unwrap(),
        value: valid.into(),
    };
    client.send(&relay::login_input("s1", &answer)).unwrap();
    assert_eq!(
        helper_wrote(&client, "s1"),
        json!({"type": "done", "provider": "openai"})
    );
    let saved = std::fs::read_to_string(agent.join("auth.json")).unwrap();
    assert!(saved.contains(valid), "{saved}");

    // A close frees its slot; a second close of the same id has nothing
    // to close.
    client.send(&relay::login_open("s2")).unwrap();
    assert_eq!(login_reply(&client, "s2"), relay::login_opened("s2"));
    client.send(&relay::login_open("s3")).unwrap();
    assert_eq!(
        refused("s3"),
        "at most 2 sign-in helpers may be open at once"
    );
    client.send(&relay::login_close("s2")).unwrap();
    loop {
        let reply = login_reply(&client, "s2");
        if reply["type"] == "login_closed" {
            break;
        }
        assert_eq!(reply["type"], "login_message", "{reply}");
    }
    client.send(&relay::login_open("s3")).unwrap();
    assert_eq!(login_reply(&client, "s3"), relay::login_opened("s3"));
    client.send(&relay::login_close("s2")).unwrap();
    assert_eq!(refused("s2"), "there is no such sign-in helper");

    // s1's helper prints a line past the relay's limit and exits: the line
    // goes unrelayed and it is closed exactly once.
    let first = std::fs::read_to_string(agent.join("helper.pids"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    let quits = pi_rpc::LoginRequest::Login {
        provider: "quits".into(),
        oauth: false,
    };
    client.send(&relay::login_input("s1", &quits)).unwrap();
    assert_eq!(login_reply(&client, "s1"), relay::login_closed("s1"));
    // The next word about s1, after its close, is that there is none.
    client
        .send(&relay::login_input("s1", &pi_rpc::LoginRequest::List))
        .unwrap();
    assert_eq!(refused("s1"), "there is no such sign-in helper");
    assert!(gone(&first), "helper {first} still runs after it exited");

    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    for secret in ["sk-oversized", not_text, unknown, valid] {
        assert!(!log.contains(secret), "the log holds {secret}: {log}");
    }
}

/// Whether process `pid` is gone now.
fn gone_now(pid: &str) -> bool {
    !Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// `exec`, as a client sends it: `argv` in `cwd`, with `extra`'s fields
/// (`env`, `timeoutMs`) added.
fn exec(id: &str, cwd: &Path, argv: &[&str], extra: Value) -> Value {
    let mut message = json!({"type": "exec", "id": id, "cwd": cwd, "argv": argv});
    if let Value::Object(extra) = extra {
        for (field, value) in extra {
            message[field] = value;
        }
    }
    message
}

/// The next answer to an exec (`exec_result`, `exec_error` or `error`).
fn exec_answer(connection: &Connection) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(20))
            .unwrap_or_else(|| panic!("no exec answer came"));
        if matches!(
            message["type"].as_str(),
            Some("exec_result" | "exec_error" | "error")
        ) {
            return message;
        }
    }
}

#[test]
fn exec_runs_a_program_in_a_folder_and_answers_its_code_and_output() {
    let scratch = Scratch::new("exec");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    std::fs::write(project.join("readme.md"), "hi").unwrap();
    let (client, hello) = scratch.client_greeted();
    assert_eq!(hello["exec"], true, "{hello}");

    // Found on the login PATH, run in the folder, with the variables given.
    let script = "printf out; printf err >&2; printf \" %s \" \"$GREETING\"; pwd";
    client
        .send(&exec(
            "e1",
            &project,
            &["sh", "-c", script],
            json!({"env": {"GREETING": "hola"}}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_result", "id": "e1", "code": 0,
            "stdout": format!("out hola {}\n", project.display()), "stderr": "err",
            "truncated": false})
    );

    // A failing program's code; output that isn't UTF-8 comes lossy.
    client
        .send(&exec(
            "e2",
            &project,
            &["sh", "-c", "printf 'a\\377b'; exit 3"],
            json!({}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_result", "id": "e2", "code": 3,
            "stdout": "a\u{FFFD}b", "stderr": "", "truncated": false})
    );

    // A folder that isn't there, or isn't a folder, and a program that
    // isn't there: why, under the id.
    let missing = Path::new("/definitely/not/here/gentle");
    client
        .send(&exec("e3", missing, &["sh"], json!({})))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_error", "id": "e3",
            "error": "/definitely/not/here/gentle: No such file or directory (os error 2)"})
    );
    let file = project.join("readme.md");
    client.send(&exec("e4", &file, &["sh"], json!({}))).unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_error", "id": "e4",
            "error": format!("{} is not a folder", file.display())})
    );
    client
        .send(&exec(
            "e5",
            &project,
            &["gentle-no-such-program"],
            json!({}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_error", "id": "e5",
            "error": "program not found: gentle-no-such-program"})
    );

    // A malformed one is refused as any message is, and runs nothing.
    client
        .send(&exec(
            "e6",
            Path::new("project"),
            &["touch", "ran"],
            json!({}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "error", "id": "e6",
            "message": "cwd must be an absolute folder of 1 to 4096 bytes"})
    );
    assert!(!project.join("ran").exists());
}

#[test]
fn an_exec_past_its_time_is_stopped_with_what_it_started() {
    let scratch = Scratch::new("exectime");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    let started = std::time::Instant::now();
    client
        .send(&exec(
            "t1",
            &project,
            &["sh", "-c", "sleep 30 & echo $! > child.pid; wait"],
            json!({"timeoutMs": 500}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_error", "id": "t1",
            "error": "sh took longer than 500 ms and was stopped"})
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    // The process it started went with it.
    stopped_soon(&project.join("child.pid"));
}

/// Whether process `pid` runs: there, and not a zombie (one killed and
/// not reaped yet, which `kill -0` would still find).
fn running(pid: &str) -> bool {
    let state = Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&state.stdout);
    let state = state.trim();
    !state.is_empty() && !state.starts_with('Z')
}

/// The process whose pid `file` holds stops running within five seconds.
fn stopped_soon(file: &Path) {
    let pid = std::fs::read_to_string(file).unwrap();
    let pid = pid.trim();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while running(pid) {
        assert!(std::time::Instant::now() < deadline, "{pid} still runs");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The file `file` exists within ten seconds.
fn appears(file: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !file.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "no {}",
            file.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn an_exec_stops_with_what_it_started_when_its_client_leaves() {
    let scratch = Scratch::new("execgone");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&exec(
            "g1",
            &project,
            &[
                "sh",
                "-c",
                "sleep 30 & echo $! > child.pid; echo $$ > sh.pid; wait",
            ],
            json!({"timeoutMs": 60_000}),
        ))
        .unwrap();
    appears(&project.join("child.pid"));
    appears(&project.join("sh.pid"));
    drop(client);
    stopped_soon(&project.join("sh.pid"));
    stopped_soon(&project.join("child.pid"));
}

/// An exec whose client left is asked to stop (SIGTERM) before it is
/// killed, so one in the middle of a change (a `git commit` holding
/// `index.lock`) can clean up and exit.
#[test]
fn an_exec_whose_client_leaves_may_clean_up_before_it_stops() {
    let scratch = Scratch::new("execterm");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&exec(
            "c1",
            &project,
            &[
                "sh",
                "-c",
                "trap 'echo bye > cleaned; exit 0' TERM; echo $$ > sh.pid; \
                 while :; do sleep 0.1; done",
            ],
            json!({"timeoutMs": 60_000}),
        ))
        .unwrap();
    appears(&project.join("sh.pid"));
    drop(client);
    stopped_soon(&project.join("sh.pid"));
    assert_eq!(
        std::fs::read_to_string(project.join("cleaned")).unwrap(),
        "bye\n"
    );
}

/// One that ignores being asked is still stopped once a short grace ends.
#[test]
fn an_exec_that_ignores_being_asked_to_stop_is_killed() {
    let scratch = Scratch::new("execdeaf");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    let started = std::time::Instant::now();
    client
        .send(&exec(
            "k1",
            &project,
            &[
                "sh",
                "-c",
                "trap '' TERM; echo $$ > sh.pid; while :; do sleep 0.1; done",
            ],
            json!({"timeoutMs": 500}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_error", "id": "k1",
            "error": "sh took longer than 500 ms and was stopped"})
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    stopped_soon(&project.join("sh.pid"));
}

/// Output a process the program left running still holds open when it
/// ended isn't all of it: the answer says so.
#[test]
fn an_exec_whose_output_was_not_read_to_its_end_says_it_was_cut() {
    let scratch = Scratch::new("execdrain");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&exec(
            "d1",
            &project,
            &["sh", "-c", "echo hi; (sleep 2; echo late) &"],
            json!({}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&client),
        json!({"type": "exec_result", "id": "d1", "code": 0, "stdout": "hi\n",
            "stderr": "", "truncated": true})
    );
}

#[test]
fn exec_output_past_its_limit_is_cut_and_says_so() {
    let scratch = Scratch::new("execcap");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    let script = "head -c 9000000 /dev/zero | tr '\\0' a; printf done >&2";
    client
        .send(&exec("c1", &project, &["sh", "-c", script], json!({})))
        .unwrap();
    let answer = exec_answer(&client);
    assert_eq!(answer["type"], "exec_result", "{}", answer["type"]);
    assert_eq!(answer["id"], "c1");
    assert_eq!(answer["code"], 0);
    assert_eq!(answer["stderr"], "done");
    assert_eq!(answer["truncated"], true);
    let stdout = answer["stdout"].as_str().unwrap();
    assert_eq!(stdout.len(), 8 * 1024 * 1024);
    assert!(stdout.bytes().all(|byte| byte == b'a'));
}

#[test]
fn execs_run_side_by_side_while_the_connection_keeps_answering() {
    let scratch = Scratch::new("execpar");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    // The first waits for what the second does: run one after the other,
    // the first would never end.
    client
        .send(&exec(
            "w1",
            &project,
            &[
                "sh",
                "-c",
                "while [ ! -f go ]; do sleep 0.05; done; echo one",
            ],
            json!({"timeoutMs": 15000}),
        ))
        .unwrap();
    client.send(&json!({"type": "list"})).unwrap();
    let first = plain::first_message(&client, Duration::from_secs(10)).expect("an answer");
    assert_eq!(first, json!({"type": "sessions", "sessions": []}));
    client
        .send(&exec(
            "w2",
            &project,
            &["sh", "-c", "touch go; echo two"],
            json!({}),
        ))
        .unwrap();
    let mut answers = [exec_answer(&client), exec_answer(&client)];
    answers.sort_by_key(|answer| answer["id"].as_str().unwrap_or_default().to_string());
    assert_eq!(
        answers,
        [
            json!({"type": "exec_result", "id": "w1", "code": 0, "stdout": "one\n",
                "stderr": "", "truncated": false}),
            json!({"type": "exec_result", "id": "w2", "code": 0, "stdout": "two\n",
                "stderr": "", "truncated": false}),
        ]
    );
}

/// Large exec answers to a client that pauses reading wait their turn
/// instead of overflowing the connection's queue and closing it.
#[test]
fn large_exec_answers_to_a_slow_reader_keep_the_connection() {
    use std::io::{BufRead as _, BufReader, Write as _};
    let scratch = Scratch::new("execslow");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let mut child = scratch
        .command("stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let script =
        "head -c 8500000 /dev/zero | tr '\\0' a; head -c 8500000 /dev/zero | tr '\\0' b >&2";
    writeln!(input, "{}", plain::hello()).unwrap();
    for n in 0..8 {
        let message = exec(
            &format!("f{n}"),
            &project,
            &["sh", "-c", script],
            json!({"timeoutMs": 120_000}),
        );
        writeln!(input, "{message}").unwrap();
    }
    std::thread::sleep(Duration::from_secs(5));
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut answered = 0;
    while answered < 8 {
        let line = lines.next().expect("the connection closed").unwrap();
        if line.is_empty() {
            continue;
        }
        let message: Value = serde_json::from_str(&line).expect("a whole line");
        if message["type"] == "exec_result" {
            assert_eq!(message["truncated"], true);
            answered += 1;
        }
    }
    writeln!(input, "{}", json!({"type": "list"})).unwrap();
    let still_open = lines.any(|line| line.is_ok_and(|l| l.contains("\"sessions\"")));
    assert!(still_open, "the connection closed after the answers");
    let _ = child.kill();
    let _ = child.wait();
}

/// A stand-in for this machine's Engram on loopback: each request's target
/// and `Authorization` header are recorded, and it is answered by
/// [`engram_says`]. Its port, and what it heard.
fn stand_in_engram() -> (u16, std::sync::mpsc::Receiver<(String, Option<String>)>) {
    stand_in_engram_answering(|target| {
        let (status, body) = engram_says(target);
        http_answer(status, "", body)
    })
}

/// An HTTP answer with `status`, the extra `headers` (each ending in CRLF)
/// and a JSON `body`.
fn http_answer(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{headers}\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// [`stand_in_engram`], each request answered with what `answer` makes of
/// its target (the whole HTTP answer).
fn stand_in_engram_answering(
    answer: impl Fn(&str) -> String + Send + 'static,
) -> (u16, std::sync::mpsc::Receiver<(String, Option<String>)>) {
    use std::io::{BufRead as _, BufReader, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (heard, hearing) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
            let Some(Ok(first)) = lines.next() else {
                continue;
            };
            let target = first.split(' ').nth(1).unwrap_or_default().to_string();
            let mut auth = None;
            for line in lines.map_while(Result::ok).take_while(|l| !l.is_empty()) {
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("authorization")
                {
                    auth = Some(value.trim().to_string());
                }
            }
            let reply = answer(&target);
            let _ = heard.send((format!("{} {target}", &first[..3]), auth));
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    (port, hearing)
}

/// A loopback listener that records the first line of every connection it
/// gets and closes it: a proxy, or where a redirect points. Its port, and
/// what it heard.
fn listener_hearing() -> (u16, std::sync::mpsc::Receiver<String>) {
    use std::io::{BufRead as _, BufReader};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (heard, hearing) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let mut first = String::new();
            let _ = BufReader::new(stream).read_line(&mut first);
            let _ = heard.send(first);
        }
    });
    (port, hearing)
}

/// What the stand-in Engram answers for `target`.
fn engram_says(target: &str) -> (u16, &'static str) {
    match target {
        t if t.starts_with("/project/current") => (200, r#"{"project":"shop"}"#),
        t if t.starts_with("/observations/recent") => (200, r#"[{"id":1,"title":"one"}]"#),
        t if t.starts_with("/search") => (200, r#"[{"id":2,"title":"two"}]"#),
        "/observations/7" => (404, r#"{"error":"observation not found"}"#),
        "/projects" => (
            200,
            r#"{"count":1,"projects":[{"name":"shop","observation_count":3}]}"#,
        ),
        _ => (200, "not json"),
    }
}

/// The next answer to an Engram read (`engram_result` or `error`).
fn engram_answer(connection: &Connection) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(20))
            .unwrap_or_else(|| panic!("no engram answer came"));
        if matches!(message["type"].as_str(), Some("engram_result" | "error")) {
            return message;
        }
    }
}

/// Each of the five reads Memory makes reaches this machine's own Engram
/// as the app would ask it (`ENGRAM_URL`, `ENGRAM_HTTP_TOKEN`), answered
/// with Engram's status and JSON body; anything else is refused and never
/// reaches Engram.
#[test]
fn engram_reads_reach_this_machines_engram_and_nothing_else_does() {
    let scratch = Scratch::new("engram");
    let (port, heard) = stand_in_engram();
    let started = scratch
        .command("start")
        .env("ENGRAM_URL", format!("http://127.0.0.1:{port}/"))
        .env("ENGRAM_HTTP_TOKEN", "secret")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let (client, hello) = scratch.client_greeted();
    assert!(plain::runs_engram(&hello), "{hello}");

    let shop = json!([{"id": 1, "title": "one"}]);
    let found = json!([{"id": 2, "title": "two"}]);
    let reads = [
        (
            json!({"kind": "project", "cwd": "/home/me/my app"}),
            "/project/current?cwd=%2Fhome%2Fme%2Fmy%20app",
            json!({"status": 200, "body": {"project": "shop"}}),
        ),
        (
            json!({"kind": "recent", "project": "shop", "limit": 61}),
            "/observations/recent?project=shop&limit=61",
            json!({"status": 200, "body": shop}),
        ),
        (
            json!({"kind": "recent", "limit": 61}),
            "/observations/recent?all_projects=true&limit=61",
            json!({"status": 200, "body": shop}),
        ),
        (
            json!({"kind": "search", "q": "a&b", "project": "shop", "limit": 40}),
            "/search?q=a%26b&project=shop&limit=40",
            json!({"status": 200, "body": found}),
        ),
        (
            json!({"kind": "search", "q": "x", "limit": 40}),
            "/search?q=x&all_projects=true&limit=40",
            json!({"status": 200, "body": found}),
        ),
        (
            json!({"kind": "observation", "id": 7}),
            "/observations/7",
            json!({"status": 404, "body": {"error": "observation not found"}}),
        ),
        (
            json!({"kind": "projects"}),
            "/projects",
            json!({"status": 200, "body": {"count": 1,
                "projects": [{"name": "shop", "observation_count": 3}]}}),
        ),
        // An answer that isn't JSON comes without a body.
        (
            json!({"kind": "observation", "id": 8}),
            "/observations/8",
            json!({"status": 200}),
        ),
    ];
    for (n, (read, target, answer)) in reads.into_iter().enumerate() {
        let id = format!("m{n}");
        client
            .send(&json!({"type": "engram", "id": id, "read": read}))
            .unwrap();
        let mut expected = answer;
        expected["type"] = json!("engram_result");
        expected["id"] = json!(id);
        assert_eq!(engram_answer(&client), expected, "{read}");
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(5)).unwrap(),
            (format!("GET {target}"), Some("Bearer secret".to_string()))
        );
    }

    // Not one of the five: refused, and Engram never asked.
    for read in [
        json!({"kind": "save", "title": "x"}),
        json!({"kind": "delete", "id": 7}),
        json!("/observations/7"),
        json!({"kind": "recent"}),
        json!({"kind": "recent", "limit": 0}),
        json!({"kind": "search", "q": "", "limit": 40}),
        json!({"kind": "observation", "id": -1}),
        json!({"kind": "project", "cwd": ""}),
    ] {
        client
            .send(&json!({"type": "engram", "id": "bad", "read": read}))
            .unwrap();
        let answer = engram_answer(&client);
        assert_eq!(
            (&answer["type"], &answer["id"]),
            (&json!("error"), &json!("bad")),
            "{read}"
        );
    }
    assert!(heard.recv_timeout(Duration::from_millis(300)).is_err());
}

/// The proxy variables of the server's environment never take an Engram
/// read (and its token) anywhere but `ENGRAM_URL`.
#[test]
fn engram_reads_ignore_proxy_variables() {
    let scratch = Scratch::new("engramproxy");
    let (port, heard) = stand_in_engram();
    let (proxy, proxied) = listener_hearing();
    let mut start = scratch.command("start");
    start
        .env("ENGRAM_URL", format!("http://127.0.0.1:{port}"))
        .env("ENGRAM_HTTP_TOKEN", "secret");
    for key in [
        "ALL_PROXY",
        "all_proxy",
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
    ] {
        start.env(key, format!("http://127.0.0.1:{proxy}"));
    }
    for key in ["NO_PROXY", "no_proxy"] {
        start.env_remove(key);
    }
    let started = start.output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client
        .send(&json!({"type": "engram", "id": "m1",
            "read": {"kind": "recent", "project": "shop", "limit": 5}}))
        .unwrap();
    assert_eq!(
        engram_answer(&client),
        json!({"type": "engram_result", "id": "m1", "status": 200,
            "body": [{"id": 1, "title": "one"}]})
    );
    assert_eq!(
        heard.recv_timeout(Duration::from_secs(5)).unwrap(),
        (
            "GET /observations/recent?project=shop&limit=5".to_string(),
            Some("Bearer secret".to_string())
        )
    );
    assert!(
        proxied.recv_timeout(Duration::from_millis(300)).is_err(),
        "the proxy was asked"
    );
}

/// The Engram on this machine's port is read unless it is known to be
/// another user's (its `/health` names another `instance_id` than `engram
/// instance-id`, kept once it answers): of that one nothing is sent, and nothing but
/// `/health` is asked, without the token. `ENGRAM_URL` is read whoever's it
/// is.
#[test]
fn another_users_engram_is_not_read() {
    use std::os::unix::fs::PermissionsExt as _;
    const OWN: &str = "echo 0123456789abcdef0123456789abcdef";
    const SAME: &str = r#"{"instance_id":"0123456789abcdef0123456789abcdef"}"#;
    const OTHER: &str = r#"{"instance_id":"fedcba9876543210fedcba9876543210"}"#;
    let old = "echo 'unknown command: instance-id'; exit 1";
    // What `engram instance-id` does, what `/health` says, whether
    // `ENGRAM_URL` is set, whether it is another user's and whether
    // `/health` is asked.
    for (n, (own, health, url, theirs, checked)) in [
        (OWN, OTHER, false, true, true),
        (OWN, SAME, false, false, true),
        (OWN, r#"{"status":"ok"}"#, false, false, true),
        (old, OTHER, false, false, false),
        (OWN, OTHER, true, false, false),
    ]
    .into_iter()
    .enumerate()
    {
        let scratch = Scratch::new(&format!("engramid{n}"));
        let engram = scratch.0.join("engram");
        let script = format!("#!/bin/sh\necho \"$@\" >> \"$0.runs\"\n{own}\n");
        std::fs::write(&engram, script).unwrap();
        std::fs::set_permissions(&engram, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (port, heard) = stand_in_engram_answering(move |target| {
            let (status, body) = match target {
                "/health" => (200, health),
                target => engram_says(target),
            };
            http_answer(status, "", body)
        });
        let mut start = scratch.command("start");
        start
            .env("ENGRAM_BIN", &engram)
            .env("ENGRAM_PORT", port.to_string())
            .env("ENGRAM_HTTP_TOKEN", "secret")
            .env_remove("ENGRAM_URL");
        if url {
            start.env("ENGRAM_URL", format!("http://127.0.0.1:{port}"));
        }
        let started = start.output().unwrap();
        assert!(started.status.success(), "{started:?}");
        let client = scratch.client();
        for id in ["m1", "m2"] {
            client
                .send(&json!({"type": "engram", "id": id,
                    "read": {"kind": "recent", "limit": 5}}))
                .unwrap();
            let expected = if theirs {
                json!({"type": "error", "id": id,
                    "message": "the Engram answering on this machine belongs to another user \
                                of it; setting a different ENGRAM_PORT for one of the two \
                                solves it"})
            } else {
                json!({"type": "engram_result", "id": id, "status": 200,
                    "body": [{"id": 1, "title": "one"}]})
            };
            assert_eq!(engram_answer(&client), expected, "{own}, {health}, {url}");
        }
        let asked = ("GET /health".to_string(), None);
        let read = (
            "GET /observations/recent?all_projects=true&limit=5".to_string(),
            Some("Bearer secret".to_string()),
        );
        let mut each = Vec::new();
        each.extend(checked.then_some(asked));
        each.extend((!theirs).then_some(read));
        let heard: Vec<_> = heard.try_iter().collect();
        assert_eq!(heard, [each.clone(), each].concat(), "{own}, {health}");
        let runs = std::fs::read_to_string(scratch.0.join("engram.runs")).unwrap_or_default();
        // Kept once known; asked again while it isn't.
        let times = match (url, checked) {
            (true, _) => 0,
            (_, true) => 1,
            _ => 2,
        };
        assert_eq!(runs, "instance-id\n".repeat(times), "{own}");
    }
}

/// Whatever a read's values hold, they stay values of its one fixed path:
/// percent-encoded, they add no parameter and change no path; fields a
/// read doesn't have are ignored; a read that isn't valid is refused and
/// never reaches Engram.
#[test]
fn engram_read_values_never_choose_the_path() {
    let scratch = Scratch::new("engrampath");
    let (port, heard) = stand_in_engram();
    let started = scratch
        .command("start")
        // Padded as an environment file may leave it: trimmed, as the app does.
        .env("ENGRAM_URL", format!(" http://127.0.0.1:{port}/ "))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let long = "p".repeat(300);
    let reads = [
        (
            json!({"kind": "search", "q": "a&limit=1&all_projects=true#x",
                "project": "p&q=b", "limit": 40}),
            "/search?q=a%26limit%3D1%26all_projects%3Dtrue%23x&project=p%26q%3Db&limit=40"
                .to_string(),
        ),
        (
            json!({"kind": "project", "cwd": "/a?b=c/../d e+f%20"}),
            "/project/current?cwd=%2Fa%3Fb%3Dc%2F..%2Fd%20e%2Bf%2520".to_string(),
        ),
        // Fields of no read's: ignored, the path stays the read's own.
        (
            json!({"kind": "recent", "limit": 3, "path": "/observations/1",
                "method": "DELETE", "headers": {"X": "y"}}),
            "/observations/recent?all_projects=true&limit=3".to_string(),
        ),
        // An Engram project name as long as a folder's.
        (
            json!({"kind": "recent", "project": long, "limit": 3}),
            format!("/observations/recent?project={long}&limit=3"),
        ),
    ];
    for (n, (read, target)) in reads.into_iter().enumerate() {
        let id = format!("m{n}");
        client
            .send(&json!({"type": "engram", "id": id, "read": read}))
            .unwrap();
        let answer = engram_answer(&client);
        assert_eq!(
            (&answer["type"], &answer["id"]),
            (&json!("engram_result"), &json!(id)),
            "{answer}"
        );
        assert_eq!(
            heard.recv_timeout(Duration::from_secs(5)).unwrap(),
            (format!("GET {target}"), None)
        );
    }
    for read in [
        json!({"kind": "observation", "id": "7/../../delete"}),
        json!({"kind": "observation", "id": 1.5}),
        json!({"kind": "search", "q": "a\u{0}b", "limit": 40}),
        json!({"kind": "recent", "project": "p".repeat(4097), "limit": 3}),
        json!({"kind": "recent", "project": "", "limit": 3}),
        json!({"kind": "recent", "limit": 10_001}),
        json!({"kind": "project", "cwd": "c".repeat(4097)}),
        json!({"kind": "Recent", "limit": 3}),
        json!(null),
    ] {
        client
            .send(&json!({"type": "engram", "id": "bad", "read": read}))
            .unwrap();
        let answer = engram_answer(&client);
        assert_eq!(
            (&answer["type"], &answer["id"]),
            (&json!("error"), &json!("bad")),
            "{read}"
        );
    }
    assert!(heard.recv_timeout(Duration::from_millis(300)).is_err());
}

/// A redirect from Engram is not followed: its status goes back as
/// Engram's answer, and where it points hears nothing.
#[test]
fn an_engram_redirect_is_not_followed() {
    let scratch = Scratch::new("engram302");
    let (elsewhere, went) = listener_hearing();
    let (port, heard) = stand_in_engram_answering(move |_| {
        let location = format!("Location: http://127.0.0.1:{elsewhere}/observations/1\r\n");
        http_answer(302, &location, "{}")
    });
    let started = scratch
        .command("start")
        .env("ENGRAM_URL", format!("http://127.0.0.1:{port}"))
        .env("ENGRAM_HTTP_TOKEN", "secret")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client
        .send(&json!({"type": "engram", "id": "m1",
            "read": {"kind": "observation", "id": 7}}))
        .unwrap();
    assert_eq!(
        engram_answer(&client),
        json!({"type": "engram_result", "id": "m1", "status": 302, "body": {}})
    );
    assert!(heard.recv_timeout(Duration::from_secs(5)).is_ok());
    assert!(
        went.recv_timeout(Duration::from_millis(300)).is_err(),
        "the redirect was followed"
    );
}

/// An answer from Engram larger than one exec stream's
/// (`relay::EXEC_OUTPUT_LIMIT`, 8 MiB) isn't sent on: the read says so.
#[test]
fn an_engram_answer_past_its_cap_is_refused_naming_it() {
    let scratch = Scratch::new("engrambig");
    let (port, _heard) = stand_in_engram_answering(|_| {
        let body = format!("\"{}\"", "a".repeat(relay::EXEC_OUTPUT_LIMIT + 1));
        http_answer(200, "", &body)
    });
    let started = scratch
        .command("start")
        .env("ENGRAM_URL", format!("http://127.0.0.1:{port}"))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client
        .send(&json!({"type": "engram", "id": "m1",
            "read": {"kind": "recent", "limit": 5}}))
        .unwrap();
    assert_eq!(
        engram_answer(&client),
        json!({"type": "error", "id": "m1",
            "message": "Engram's answer is larger than 8 MiB"})
    );
}

/// Why an Engram read got no answer says what went wrong (Engram not
/// answering in time, an `ENGRAM_URL` that isn't an address, a secure
/// connection that failed), and the server's log keeps the cause.
#[test]
fn an_engram_read_says_why_engram_could_not_be_asked() {
    // Takes connections and never answers.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    // Plain HTTP where TLS is expected: it answers before it is asked.
    let plain = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let plain_port = plain.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read as _, Write as _};
        for stream in plain.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.write_all(http_answer(400, "", "{}").as_bytes());
            let _ = stream.read(&mut [0; 1024]);
        }
    });
    for (name, url, said) in [
        (
            "engramslow",
            format!("http://127.0.0.1:{silent_port}"),
            "Engram didn't answer in 8 s",
        ),
        (
            "engramurl",
            "http://not a host".to_string(),
            "ENGRAM_URL on this machine is not an address Engram can be reached at",
        ),
        (
            "engramtls",
            format!("https://127.0.0.1:{plain_port}"),
            "could not make a secure (TLS) connection to Engram on this machine",
        ),
    ] {
        let scratch = Scratch::new(name);
        let started = scratch
            .command("start")
            .env("ENGRAM_URL", url)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
        let client = scratch.client();
        client
            .send(&json!({"type": "engram", "id": "m1",
                "read": {"kind": "recent", "limit": 5}}))
            .unwrap();
        let answer = engram_answer(&client);
        let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
        assert_eq!(
            answer,
            json!({"type": "error", "id": "m1", "message": said}),
            "{name}: {log}"
        );
        assert!(log.contains("engram read failed: "), "{name}: {log}");
    }
    drop(silent);
}

/// A read while this machine's Engram isn't running says so.
#[test]
fn an_engram_read_says_when_engram_is_not_running_here() {
    let scratch = Scratch::new("engramoff");
    let started = scratch
        .command("start")
        .env("ENGRAM_URL", format!("http://127.0.0.1:{}", free_port()))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let read = json!({"type": "engram", "id": "m1",
        "read": {"kind": "recent", "limit": 5}});
    client.send(&read).unwrap();
    assert_eq!(
        engram_answer(&client),
        json!({"type": "error", "id": "m1",
            "message": "Engram is not running on this machine"})
    );
}

/// The next answer to a file read (`fs_list_result`, `fs_read_result` or
/// `error`).
fn fs_answer(connection: &Connection) -> Value {
    loop {
        let message = plain::first_message(connection, Duration::from_secs(20))
            .unwrap_or_else(|| panic!("no file answer came"));
        if matches!(
            message["type"].as_str(),
            Some("fs_list_result" | "fs_read_result" | "error")
        ) {
            return message;
        }
    }
}

/// A remote tab's Files reads this machine's folders as the app's tree
/// reads its own: one level, folders first, `.gitignore` (here and in
/// parent folders) honored unless ignored entries are asked for, which come
/// marked, and `.git` never; the same listing the app makes
/// (`relay::listing::list_dir`).
#[test]
fn a_folder_lists_as_the_apps_tree_lists_it() {
    let scratch = Scratch::new("fslist");
    let (client, hello) = scratch.client_greeted();
    assert!(plain::runs_files(&hello), "{hello}");
    let root = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    std::fs::write(root.join(".gitignore"), "target/\n*.log\n").unwrap();
    for dir in [".git", "target/debug", "src/nested"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in ["main.rs", "debug.log", "src/lib.rs", "src/trace.log"] {
        std::fs::write(root.join(file), "x").unwrap();
    }
    let list = |dir: &Path, show: bool| {
        let id = format!("l{show}");
        client
            .send(&relay::fs_list(&id, dir.to_str().unwrap(), show))
            .unwrap();
        let answer = fs_answer(&client);
        assert_eq!(answer["id"], id.as_str(), "{answer}");
        let listed = relay::parse_fs_list_answer(&answer).unwrap().unwrap();
        assert!(!listed.truncated);
        let entries = listed.entries;
        // The app's own listing of the same folder, entry for entry.
        let apps: Vec<relay::FsEntry> = relay::listing::list_dir(dir, show)
            .into_iter()
            .map(|e| relay::FsEntry {
                name: e.name,
                is_dir: e.is_dir,
                hidden: e.hidden,
                ignored: e.ignored,
            })
            .collect();
        assert_eq!(entries, apps);
        entries
            .into_iter()
            .map(|e| (e.name, e.is_dir, e.ignored))
            .collect::<Vec<_>>()
    };
    let shown = list(&root, false);
    for (name, is_dir, _) in [("src", true, false), ("main.rs", false, false)] {
        assert!(shown.contains(&(name.into(), is_dir, false)), "{shown:?}");
    }
    assert_eq!(shown.first(), Some(&("src".to_string(), true, false)));
    for gone in ["target", "debug.log", ".git"] {
        assert!(!shown.iter().any(|(name, ..)| name == gone), "{gone}");
    }
    let all = list(&root, true);
    assert!(all.contains(&("target".into(), true, true)), "{all:?}");
    assert!(all.contains(&("debug.log".into(), false, true)), "{all:?}");
    assert!(!all.iter().any(|(name, ..)| name == ".git"));
    // The root's `.gitignore` still applies listing a subfolder.
    assert_eq!(
        list(&root.join("src"), false),
        vec![
            ("nested".to_string(), true, false),
            ("lib.rs".to_string(), false, false)
        ]
    );
}

/// A file reads whole up to the limit asked, its first bytes past it (said
/// cut), or only its size and when it was written with `0`; a folder, a
/// relative or missing path, and a limit past `FS_READ_LIMIT` are refused,
/// and so is listing a file.
#[test]
fn a_file_reads_up_to_its_limit_and_nothing_else_does() {
    let scratch = Scratch::new("fsread");
    let client = scratch.client();
    let root = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let file = root.join("main.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    let modified = std::fs::metadata(&file)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let path = file.to_str().unwrap();
    let read = |limit: u64| {
        client.send(&relay::fs_read("r", path, limit)).unwrap();
        relay::parse_fs_read_answer(&fs_answer(&client))
            .unwrap()
            .unwrap()
    };
    let whole = read(relay::FS_READ_LIMIT);
    assert_eq!(
        whole,
        relay::FsFile {
            len: 13,
            modified: Some(modified),
            data: b"fn main() {}\n".to_vec(),
            truncated: false
        }
    );
    let cut = read(3);
    assert_eq!(
        (cut.len, cut.data, cut.truncated),
        (13, b"fn ".to_vec(), true)
    );
    let stamp = read(0);
    assert_eq!(
        (stamp.len, stamp.modified, stamp.data.len()),
        (13, Some(modified), 0)
    );

    let missing = root.join("missing.rs");
    for (n, wrong) in [
        relay::fs_read("w0", root.to_str().unwrap(), 10),
        relay::fs_read("w1", missing.to_str().unwrap(), 10),
        relay::fs_read("w2", "main.rs", 10),
        relay::fs_read("w3", path, relay::FS_READ_LIMIT + 1),
        relay::fs_list("w4", path, false),
        relay::fs_list("w5", missing.to_str().unwrap(), false),
    ]
    .into_iter()
    .enumerate()
    {
        client.send(&wrong).unwrap();
        let answer = fs_answer(&client);
        assert_eq!(
            (&answer["type"], &answer["id"]),
            (&json!("error"), &json!(format!("w{n}"))),
            "{wrong}: {answer}"
        );
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn main() {}\n");
}

/// A path that isn't a regular file (a FIFO, a character device) is
/// refused before it is opened, so a read never waits on it: the answer
/// comes at once, `error`, and the next read is answered too.
#[test]
fn what_isnt_a_regular_file_is_refused_without_waiting_on_it() {
    let scratch = Scratch::new("fsfifo");
    let client = scratch.client();
    let root = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let fifo = root.join("pipe");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    let file = root.join("main.rs");
    std::fs::write(&file, "fn main() {}\n").unwrap();
    for (n, path) in [fifo.as_path(), Path::new("/dev/null")]
        .into_iter()
        .enumerate()
    {
        let id = format!("x{n}");
        client
            .send(&relay::fs_read(&id, path.to_str().unwrap(), 10))
            .unwrap();
        let answer = fs_answer(&client);
        assert_eq!(
            (&answer["type"], &answer["id"]),
            (&json!("error"), &json!(id)),
            "{path:?}: {answer}"
        );
        assert!(
            answer["message"]
                .as_str()
                .is_some_and(|m| m.contains("not a regular file")),
            "{answer}"
        );
    }
    client
        .send(&relay::fs_read("ok", file.to_str().unwrap(), 10))
        .unwrap();
    let answer = fs_answer(&client);
    assert_eq!(answer["type"], "fs_read_result", "{answer}");
}

/// A folder that is there but can't be read answers why (permission
/// denied), never an empty listing that looks like an empty folder.
#[test]
fn an_unreadable_folder_says_why_instead_of_listing_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("fslocked");
    let client = scratch.client();
    let root = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let locked = root.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("secret.txt"), "x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Whoever reads every folder anyway (root) has nothing to refuse.
    let readable = std::fs::read_dir(&locked).is_ok();
    let answer = (!readable).then(|| {
        client
            .send(&relay::fs_list("l", locked.to_str().unwrap(), false))
            .unwrap();
        fs_answer(&client)
    });
    // Readable again, so the scratch folder goes whatever the answer was.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if let Some(answer) = answer {
        assert_eq!(
            (&answer["type"], &answer["id"]),
            (&json!("error"), &json!("l")),
            "{answer}"
        );
        assert!(
            answer["message"]
                .as_str()
                .is_some_and(|m| m.contains(locked.to_str().unwrap())),
            "{answer}"
        );
    }
}

/// A folder of more entries than `FOLDER_LIMIT` lists its first ones and
/// says it was cut; one within it says it wasn't.
#[test]
fn a_folder_past_the_limit_says_it_was_cut() {
    let scratch = Scratch::new("fsmany");
    let client = scratch.client();
    let root = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let many = root.join("many");
    std::fs::create_dir_all(&many).unwrap();
    for n in 0..=relay::FOLDER_LIMIT {
        std::fs::write(many.join(format!("f{n:05}")), "").unwrap();
    }
    for (id, dir, count, cut) in [
        ("many", &many, relay::FOLDER_LIMIT, true),
        ("root", &root, 1, false),
    ] {
        client
            .send(&relay::fs_list(id, dir.to_str().unwrap(), false))
            .unwrap();
        let answer = fs_answer(&client);
        assert_eq!(answer["id"], id, "{answer}");
        assert_eq!(answer["entries"].as_array().map(Vec::len), Some(count));
        assert_eq!(answer["truncated"], cut, "{id}");
    }
}

/// The largest read (`FS_READ_LIMIT`, 8 MiB) comes through whole, in one
/// answer, within the time a client waits for one.
#[test]
fn the_largest_read_arrives_whole_in_time() {
    use std::sync::Arc;
    let scratch = Scratch::new("fsbig");
    let client = Arc::new(scratch.client());
    let root = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let file = root.join("big.bin");
    let bytes: Vec<u8> = (0..relay::FS_READ_LIMIT as usize)
        .map(|n| (n % 251) as u8)
        .collect();
    std::fs::write(&file, &bytes).unwrap();
    let execs = Arc::new(pi_rpc::remote::Execs::default());
    let (incoming, reading) = (client.incoming(), execs.clone());
    let reader = std::thread::spawn(move || {
        while let Ok(message) = incoming.recv_blocking() {
            reading.deliver(&message);
        }
        reading.lost();
    });
    let started = std::time::Instant::now();
    let read = execs
        .read_file(&client, file.to_str().unwrap(), relay::FS_READ_LIMIT)
        .expect("read within the answer margin");
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!((read.len, read.truncated), (relay::FS_READ_LIMIT, false));
    assert!(read.data == bytes, "the bytes came back as they are");
    drop(execs);
    drop(client);
    drop(reader);
}

#[test]
fn stop_ends_the_server_and_its_sessions() {
    let scratch = Scratch::new("stop");
    let project = scratch.project().join("project");
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"].clone();
    client
        .send(&relay::attach(session.as_str().unwrap()))
        .unwrap();
    next(&client, "snapshot");

    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success());
    assert_eq!(String::from_utf8_lossy(&stopped.stdout).trim(), "stopped");
    let detached = next(&client, "detached");
    assert_eq!(detached["reason"], "the server stopped");
    let status = scratch.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("not running"));
}

/// The server run by the test itself, which can kill it; stopped with it.
struct Killable(std::process::Child);

impl Killable {
    /// Started, and not waited for.
    fn spawn(scratch: &Scratch, args: &[&str]) -> Self {
        scratch
            .command("run")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(Self)
            .unwrap()
    }

    /// Started, and answering: until then a client would start another one.
    fn run(scratch: &Scratch, args: &[&str]) -> Self {
        let mut server = Self::spawn(scratch, args);
        for _ in 0..400 {
            let status = scratch.command("status").output().unwrap();
            if status.stdout.starts_with(b"running;") {
                return server;
            }
            // One killed as it forked an agent leaves its lock to that child
            // until it execs: this one found it taken, and is started again.
            if server.0.try_wait().unwrap().is_some() {
                server = Self::spawn(scratch, args);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the server did not start");
    }

    /// SIGKILL: it saves and says nothing.
    fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Killable {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A new session in the scratch's folder `name`.
fn open_in(scratch: &Scratch, client: &Connection, name: &str) -> String {
    let folder = scratch.0.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    client
        .send(&relay::open(name, folder.to_str().unwrap()))
        .unwrap();
    next(client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string()
}

/// #703: a turn the server's end cut is said to every client that comes
/// back, until the session runs again; one at rest then has nothing cut.
fn a_cut_turn_is_told(name: &str, end: impl Fn(&Scratch, Killable)) {
    let scratch = Scratch::new(name);
    let server = Killable::run(&scratch, &[]);
    let client = scratch.client();
    let cut = open_in(&scratch, &client, "cut");
    let rest = open_in(&scratch, &client, "rest");
    for (session, command) in [(&cut, "run"), (&rest, "run"), (&rest, "settle")] {
        client.send(&relay::attach(session)).unwrap();
        let request = relay::request(session, "1", json!({"type": command}));
        client.send(&request).unwrap();
        next(&client, "response");
        client.send(&relay::detach(session)).unwrap();
        next(&client, "detached");
    }
    let listed = |client: &Connection, session: &str, state: &str| {
        client.send(&json!({"type": "list"})).unwrap();
        entry_where(client, session, |entry| entry["state"] == state)
    };
    listed(&client, &cut, "working");
    listed(&client, &rest, "idle");
    end(&scratch, server);
    drop(client);

    // Nobody looked before the second end: it is still told after it.
    let server = Killable::run(&scratch, &[]);
    server.kill();
    let port = free_port();
    let web = format!("--web={port}");
    let _server = Killable::run(&scratch, &[&web, "--web-local"]);
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;

    // The list, which Desktop's sidebar shows, and the tab's snapshot.
    let snapshot = |session: &str| {
        client.send(&relay::attach(session)).unwrap();
        let snapshot = next(&client, "snapshot");
        client.send(&relay::detach(session)).unwrap();
        next(&client, "detached");
        snapshot
    };
    let entry = listed(&client, &cut, "idle");
    assert_eq!(entry["interrupted"], true, "{entry}");
    assert_eq!(snapshot(&cut)["interrupted"], true);
    let entry = listed(&client, &rest, "idle");
    assert_eq!(entry["restored"], true, "{entry}");
    assert_eq!(entry.get("interrupted"), None, "{entry}");
    assert_eq!(snapshot(&rest).get("interrupted"), None);

    // The phone's list and conversation.
    let phone = (port, prefix.as_str());
    let mut events = Events::open(phone, "/api/events");
    let machines = events.next_of("machines");
    let sessions = machines[0]["sessions"].as_array().unwrap();
    let told = |id: &str| {
        let entry = sessions.iter().find(|entry| entry["id"] == id).unwrap();
        entry["interrupted"].clone()
    };
    assert_eq!((told(&cut), told(&rest)), (json!(true), Value::Null));
    let viewed = |session: &str| {
        let target = format!("/api/session?machine=this&session={session}");
        Events::open(phone, &target).next_of("snapshot")["interrupted"].clone()
    };
    assert_eq!((viewed(&cut), viewed(&rest)), (json!(true), Value::Null));

    // The headless commands: `list`, and `rpc` on stderr, its stdout Pi's.
    let printed: Value = serde_json::from_slice(&list(&scratch, true).stdout).unwrap();
    for entry in printed.as_array().unwrap() {
        let is = entry["id"] == cut.as_str();
        assert_eq!(entry["interrupted"] == true, is, "{printed}");
    }
    let table = String::from_utf8(list(&scratch, false).stdout).unwrap();
    assert_eq!(table.matches("interrupted").count(), 1, "{table}");
    for (session, says) in [(&cut, true), (&rest, false)] {
        let mut bridge = Bridge::start(&scratch, session);
        bridge.close_input();
        let (status, said) = bridge.wait();
        assert!(status.success(), "{status}: {said}");
        assert_eq!(said.contains("was interrupted"), says, "{said}");
    }

    // Nothing ran again by itself, and it still works: its next run ends it.
    client.send(&relay::attach(&cut)).unwrap();
    client
        .send(&relay::request(&cut, "2", json!({"type": "run"})))
        .unwrap();
    assert_eq!(next(&client, "response")["record"]["success"], true);
    client.send(&relay::detach(&cut)).unwrap();
    next(&client, "detached");
    let entry = listed(&client, &cut, "working");
    assert_eq!(entry.get("interrupted"), None, "{entry}");
    assert_eq!(snapshot(&cut).get("interrupted"), None);
}

#[test]
fn a_turn_cut_by_a_stop_is_told_to_every_client() {
    a_cut_turn_is_told("cut-stop", |scratch, _server| {
        let stopped = scratch.command("stop").output().unwrap();
        assert!(stopped.status.success(), "{stopped:?}");
    });
}

#[test]
fn a_turn_cut_by_a_killed_server_is_told_to_every_client() {
    a_cut_turn_is_told("cut-kill", |_, server| server.kill());
}

/// An agent that plays `steps` in the files of its folder: `before` when it
/// is told to, `reads` as the stopping server asks for its conversation, and
/// `exiting` once it is asked to exit. It leaves in `<file>-begun` and
/// `<file>-done` the steps it came to: a busy machine may end it before all.
const STEPS: &str = r#"
tell() {
  printf '{"type":"%s","%s":{"role":"custom","details":{"%s":{"%s":"%s","status":"%s"}}}}\n' "$@"
}
play() {
  steps="$(cat "$1" 2>/dev/null) "
  rm -f "$1"
  # Not `for step in $steps`: macOS's bash 3.2 plays the exit inside the
  # `IFS= read` below, where nothing splits.
  while [ -n "${steps% }" ]; do step=${steps%% *}; steps=${steps#* }; printf '%s ' "$step" >> "$1-begun"; case $step in
    start) printf '{"type":"agent_start"}\n' ;;
    settle) printf '{"type":"agent_settled","aborted":false}\n' ;;
    aborted) printf '{"type":"agent_settled","aborted":true}\n' ;;
    job) tell tool_execution_end result gentleJobs jobId j running ;;
    jobend) tell message_end message gentleJobs jobId j exited ;;
    jobcut) tell message_end message gentleJobs jobId j stopped ;;
    agent) tell tool_execution_end result gentleAgents taskId a running ;;
    agentend) tell message_end message gentleAgents taskId a completed ;;
    agentcut) tell message_end message gentleAgents taskId a cancelled ;;
    listcut) printf '{"type":"extension_ui_request","id":"e","method":"setWidget","widgetKey":"gentle-desktop-rpc","widgetLines":["{\\"schema\\":\\"gentle-shell.desktop-rpc/v1\\",\\"kind\\":\\"event\\",\\"seq\\":1,\\"event\\":\\"agents_update\\",\\"data\\":{\\"agents\\":[{\\"id\\":\\"a\\",\\"status\\":\\"cancelled\\"}]}}"]}\n' ;;
    other) printf other > file-name ;;
    exit) exit 0 ;;
  esac; printf '%s ' "$step" >> "$1-done"; done
}
trap 'play exiting; exit 0' TERM
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  data='{}'
  case "$line" in
    *'"type":"before"'*) play before ;;
    *'"type":"get_messages"'*) data='{"messages":[]}' ;;
    *'"type":"get_state"'*)
      if [ -f ../stopping ]; then play reads; fi
      data="{\"isStreaming\":false,\"sessionFile\":\"$PWD/$(cat file-name).jsonl\"}" ;;
  esac
  printf '{"type":"response","id":"%s","command":"x","success":true,"data":%s}\n' "$id" "$data"
done
exit 0
"#;

/// Whatever the order a turn or background work starts, ends or moves to
/// another conversation in while the server stops, it is saved as interrupted
/// when its agent's end cut it, or an earlier stop did in that conversation,
/// and only then. An agent ended before it played all its part at the exit is
/// held to the row of what it did play, and one too slow to answer the
/// stopping server's read to nothing that depends on it.
#[test]
fn a_stop_says_what_it_cut_whatever_the_order() {
    // Interrupted already; played before, during the reads and at the exit;
    // then whether it comes back interrupted, and in the other conversation.
    let cases = [
        (false, "", "", "", false, false),
        (false, "start settle", "", "", false, false),
        (false, "start", "", "", true, false),
        (false, "start", "", "aborted", true, false),
        (false, "start", "", "settle", false, false),
        (false, "start", "settle", "", false, false),
        (false, "start", "exit", "", true, false),
        (false, "other start", "", "", true, true),
        (false, "other start", "", "aborted", true, true),
        (false, "start", "settle other start", "", true, true),
        (false, "", "start", "", true, false),
        (false, "", "start settle", "", false, false),
        (false, "", "other start", "", true, true),
        (false, "", "", "start", true, false),
        (false, "", "", "start aborted", true, false),
        (false, "", "", "start settle", false, false),
        (false, "", "exit", "", false, false),
        (true, "", "", "", true, false),
        (true, "", "exit", "", true, false),
        (true, "", "other", "", false, true),
        (true, "", "other start", "", true, true),
        (true, "start settle", "", "", false, false),
        (true, "", "start settle", "", false, false),
        (true, "", "", "start", true, false),
        (true, "", "", "start settle", false, false),
        // Work in the background: a job and a subagent, without a turn…
        (false, "job", "", "", true, false),
        (false, "job jobend", "", "", false, false),
        (false, "job", "jobend", "", false, false),
        (false, "job", "", "jobend", false, false),
        (false, "job", "jobcut", "", false, false),
        (false, "job", "", "jobcut", true, false),
        (false, "agent", "", "", true, false),
        (false, "agent", "", "agentend", false, false),
        (false, "agent", "", "agentcut", true, false),
        (false, "agent", "", "listcut", true, false),
        (false, "job agent", "", "", true, false),
        (false, "job agent", "jobend", "", true, false),
        (false, "job agent", "", "jobend", true, false),
        (false, "job agent", "", "jobend agentend", false, false),
        (false, "job agent", "", "jobend agentcut", true, false),
        (true, "job", "", "", true, false),
        (true, "job", "", "jobend", true, false),
        // …and with one.
        (false, "start job", "", "", true, false),
        (false, "start job", "", "settle", true, false),
        (false, "start job", "", "settle jobend", false, false),
        (false, "start job", "", "jobend", true, false),
        (false, "start job", "", "jobend settle", false, false),
        (false, "start job", "", "jobend aborted", true, false),
        (false, "start job", "", "jobcut", true, false),
        (false, "start job", "", "jobcut settle", true, false),
        (false, "start job", "jobend settle", "", false, false),
    ];
    let scratch = Scratch::new("stop-order");
    let saved = scratch.0.join("state/sessions.json");
    // Opened through a link, whose real path is what an agent names its
    // conversation by: still the same one.
    let link = scratch.0.join("link");
    std::os::unix::fs::symlink(&scratch.0, &link).unwrap();
    std::fs::create_dir_all(scratch.0.join("state")).unwrap();
    let mut before = Vec::new();
    for (n, (old, plays, reads, exiting, ..)) in cases.iter().enumerate() {
        let folder = link.join(format!("s{n}"));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("conversation.jsonl");
        for (name, text) in [
            ("startup", STEPS),
            ("before", plays),
            ("reads", reads),
            ("exiting", exiting),
            ("file-name", "conversation"),
            ("conversation.jsonl", ""),
        ] {
            std::fs::write(folder.join(name), text).unwrap();
        }
        before.push(json!({"id": format!("s{n}"), "title": "t", "cwd": folder,
            "sessionFile": file, "interrupted": old}));
    }
    std::fs::write(&saved, Value::Array(before).to_string()).unwrap();
    let client = scratch.client();
    for (n, (_, plays, ..)) in cases.iter().enumerate() {
        let id = format!("s{n}");
        client.send(&relay::attach(&id)).unwrap();
        // It answers, so it is ready to play its part at the exit too.
        next(&client, "snapshot");
        if plays.is_empty() {
            continue;
        }
        let play = relay::request(&id, "1", json!({"type": "before"}));
        client.send(&play).unwrap();
        next(&client, "response");
        let rests = ["start settle", "job jobend"].contains(plays);
        let state = if rests { "idle" } else { "working" };
        client.send(&json!({"type": "list"})).unwrap();
        entry_where(&client, &id, |entry| {
            // Only a turn makes it more than brought back.
            entry["state"] == state && (entry["restored"] != true || !plays.contains("start"))
        });
    }
    std::fs::write(scratch.0.join("stopping"), "").unwrap();
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");

    let saved: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    let mut wrong = Vec::new();
    for (n, case) in cases.iter().enumerate() {
        let (old, plays, reads, ..) = *case;
        let slow = log.lines().any(|line| {
            line.starts_with(&format!("session s{n}: could not read"))
                && line.contains("did not answer within")
        });
        if slow && (!reads.is_empty() || plays.contains("other")) {
            continue;
        }
        // How far it came: between the two when it was ended in a step.
        let played = |mark: &str| {
            let file = scratch.0.join(format!("s{n}/exiting-{mark}"));
            std::fs::read_to_string(file).unwrap_or_default()
        };
        let may_be = [played("begun"), played("done")].map(|exiting| {
            let row = cases
                .iter()
                .find(|row| (row.0, row.1, row.2, row.3) == (old, plays, reads, exiting.trim()));
            let row = row.unwrap_or_else(|| panic!("no row for {case:?} up to {exiting:?}"));
            Some((row.4, row.5))
        });
        let entry = saved.as_array().unwrap().iter();
        let entry = entry.clone().find(|entry| entry["id"] == format!("s{n}"));
        let found = entry.map(|entry| {
            let file = entry["sessionFile"].as_str().unwrap();
            (entry["interrupted"] == true, file.ends_with("other.jsonl"))
        });
        if !may_be.contains(&found) {
            wrong.push(format!("{case:?}, which may be {may_be:?}: {found:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A server killed while it brings its sessions back has all of them saved
/// still, not only the ones it came to.
#[test]
fn a_server_killed_while_it_restores_loses_no_session() {
    let scratch = Scratch::new("kill-restore");
    let saved = scratch.0.join("state/sessions.json");
    std::fs::create_dir_all(scratch.0.join("state")).unwrap();
    let list: Vec<Value> = (0..40)
        .map(|n| json!({"id": format!("s{n}"), "title": "t", "cwd": scratch.0.join("project")}))
        .collect();
    std::fs::write(&saved, Value::Array(list).to_string()).unwrap();
    let server = Killable::spawn(&scratch, &[]);
    // It started some of them, and not all yet.
    let pids = scratch.0.join("state/agents.pids");
    while !pids.exists() {
        std::thread::sleep(Duration::from_millis(1));
    }
    server.kill();
    let left: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    assert_eq!(left.as_array().unwrap().len(), 40);
}

/// What a stop cut is of one conversation: `/new` and the like leave it, and
/// neither the list, nor whoever attaches, nor the next server says it of the
/// other. What isn't a turn, nor another conversation, leaves it said.
#[test]
fn an_interruption_stays_with_its_conversation() {
    let scratch = Scratch::new("cut-moved");
    let kinds = ["new_session", "switch_session", "fork", "clone"];
    let stay = ["refused", "cancelled", "reload", "sleep"];
    std::fs::create_dir_all(scratch.0.join("state")).unwrap();
    let list: Vec<Value> = kinds
        .iter()
        .chain(&stay)
        .map(|name| {
            let folder = scratch.0.join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let file = folder.join("conversation.jsonl");
            std::fs::write(&file, "").unwrap();
            json!({"id": name, "title": "t", "cwd": folder, "sessionFile": file,
                "interrupted": true})
        })
        .collect();
    let saved = scratch.0.join("state/sessions.json");
    std::fs::write(&saved, Value::Array(list).to_string()).unwrap();
    let server = Killable::run(&scratch, &[]);
    let client = scratch.client();
    let flagged = |entry: &Value| entry["interrupted"] == true;
    let snapshot = |session: &str| {
        let other = scratch.client();
        other.send(&relay::attach(session)).unwrap();
        next(&other, "snapshot")["interrupted"] == true
    };
    let asks = |session: &str, command: Value| {
        client.send(&relay::attach(session)).unwrap();
        next(&client, "snapshot");
        client.send(&relay::request(session, "1", command)).unwrap();
        next(&client, "response");
    };
    for kind in kinds {
        std::fs::write(scratch.0.join(kind).join("file-name"), "newer").unwrap();
        asks(kind, json!({"type": kind}));
        assert!(!snapshot(kind), "{kind}");
        client.send(&json!({"type": "list"})).unwrap();
        entry_where(&client, kind, |entry| !flagged(entry));
    }
    asks("refused", json!({"type": "new_session", "tag": "refuse"}));
    std::fs::write(scratch.0.join("cancelled/moved"), r#"{"cancelled":true}"#).unwrap();
    asks("cancelled", json!({"type": "new_session"}));
    let folder = scratch.0.join("reload");
    let file = folder.join("conversation.jsonl");
    let reload = relay::restart(
        "reload",
        folder.to_str().unwrap(),
        None,
        Some(file.to_str().unwrap()),
    );
    client.send(&reload).unwrap();
    client.send(&relay::hibernate("sleep")).unwrap();
    entry_where(&client, "sleep", |entry| entry["hibernated"] == true);
    for name in stay {
        client.send(&json!({"type": "list"})).unwrap();
        assert!(flagged(&entry_where(&client, name, |_| true)), "{name}");
        assert!(snapshot(name), "{name}");
    }
    server.kill();
    let saved: Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    for entry in saved.as_array().unwrap() {
        let id = entry["id"].as_str().unwrap();
        let newer = entry["sessionFile"]
            .as_str()
            .unwrap()
            .ends_with("newer.jsonl");
        let moved = kinds.contains(&id);
        assert_eq!((flagged(entry), newer), (!moved, moved), "{entry}");
    }
}

/// `/new` starts a conversation without a run: the stop asks which one each
/// session has, so that one comes back and not the one it left.
#[test]
fn a_stop_keeps_the_conversation_each_session_has_then() {
    let scratch = Scratch::new("stop-file");
    let client = scratch.client();
    open_in(&scratch, &client, "project");
    let saved = scratch.0.join("state/sessions.json");
    let names = |file: &str| {
        std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains(file)
    };
    for _ in 0..200 {
        if names("conversation.jsonl") {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    std::fs::write(scratch.0.join("project/file-name"), "newer").unwrap();
    assert!(scratch.command("stop").output().unwrap().status.success());
    assert!(names("newer.jsonl") && !names("conversation.jsonl"));
}

/// Agents that answer nothing are waited for together, not one after the
/// other, so `stop` says it stopped and the server is gone.
#[test]
fn stop_does_not_give_up_on_agents_that_do_not_answer() {
    let scratch = Scratch::new("stop-stall");
    let client = scratch.client();
    for name in ["a", "b", "c", "d"] {
        std::fs::create_dir_all(scratch.0.join(name)).unwrap();
        std::fs::write(scratch.0.join(name).join("stall-state"), "").unwrap();
        open_in(&scratch, &client, name);
    }
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    assert_eq!(stopped.stdout, b"stopped\n");
}

/// A busy machine may be late to ask an agent to exit: the server waits for
/// its end all the same, and leaves none running.
#[test]
fn a_stop_waits_for_an_agent_asked_late() {
    let scratch = Scratch::new("stop-late");
    let bin = scratch.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let kill = bin.join("kill");
    std::fs::write(
        &kill,
        "#!/bin/sh\nif [ \"$1\" = -TERM ]; then sleep 3; fi\nPATH=${PATH#*:}\nexec kill \"$@\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&kill, std::fs::Permissions::from_mode(0o755)).unwrap();
    // Neither the exit request nor its input closing ends it at once.
    let startup = "trap '' TERM\ntrap 'sleep 20' EXIT\n";
    std::fs::write(scratch.0.join("project/startup"), startup).unwrap();
    let mut command = scratch.command("stdio");
    let path = std::env::var("PATH").unwrap();
    command.env("PATH", format!("{}:{path}", bin.display()));
    let (client, _) = Scratch::greet(command);
    open_in(&scratch, &client, "project");
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    let pids = std::fs::read_to_string(scratch.0.join("state/agents.pids")).unwrap();
    for pid in pids.lines() {
        assert!(!running(pid), "agent {pid} outlived the server");
    }
}

/// The phone's stream of a session whose server stops says the session is
/// out of reach (`lost`), not over: the page follows it again once back.
#[test]
fn a_stopped_server_loses_the_phones_session_and_does_not_end_it() {
    let scratch = Scratch::new("web-lost");
    let (client, port, prefix) = phone_host(&scratch, &[], |_| {});
    let session = open_in(&scratch, &client, "project");
    let target = format!("/api/session?machine=this&session={session}");
    let mut events = Events::open((port, &prefix), &target);
    events.next_of("snapshot");
    assert!(scratch.command("stop").output().unwrap().status.success());
    assert_eq!(
        events.next_of("ended"),
        json!({"reason": "the server stopped", "lost": true})
    );
}

/// `pi_rpc::remote::ssh::connect` as the app runs it, with a stand-in
/// `ssh` found first on the search PATH: it logs its arguments and runs the
/// remote command in `sh`, as sshd would in the login shell, on the PATH
/// given. The command must find the server there, or say it isn't
/// installed; a refused login must say so.
#[test]
fn the_app_reaches_the_server_through_ssh_and_says_why_when_it_cant() {
    let scratch = Scratch::new("ssh");
    let bin = scratch.0.join("bin");
    let empty = scratch.0.join("empty");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&empty).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let fake_ssh = |body: &str| {
        let ssh = empty.join("ssh");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{log}'\n{body}\n",
            log = scratch.0.join("ssh.log").display()
        );
        std::fs::write(&ssh, script).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    pi_rpc::set_extra_path(vec![empty.clone()]);
    let remote = |path: &Path| {
        format!(
            "for last; do :; done\n\
             export HOME='{home}' PATH='{path}':/usr/bin:/bin \
             GENTLE_SHELL_SERVER_DIR='{state}' GENTLE_SHELL_BIN='{agent}'\n\
             exec sh -c \"$last\"",
            home = scratch.0.display(),
            path = path.display(),
            state = scratch.0.join("state").display(),
            agent = scratch.0.join("gentle-shell").display(),
        )
    };

    fake_ssh(&remote(&bin));
    let (connection, hello) = pi_rpc::remote::ssh::connect("me@box", Some(2222)).unwrap();
    assert!(plain::closes_with_undo(&hello), "{hello}");
    assert_eq!(connection.peer_key(), "ssh://me@box");
    connection.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&connection, "sessions")["sessions"], json!([]));
    let args = std::fs::read_to_string(scratch.0.join("ssh.log")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert!(args.contains(&"BatchMode=yes"));
    let dashes = args.iter().position(|arg| *arg == "--").unwrap();
    assert_eq!(&args[dashes - 2..dashes], ["-p", "2222"]);
    assert_eq!(args[dashes + 1], "me@box");
    drop(connection);

    fake_ssh(&remote(&empty));
    let missing = pi_rpc::remote::ssh::connect("box", None).err().unwrap();
    assert!(
        missing.to_string().contains("is not installed on box"),
        "{missing:#}"
    );

    fake_ssh("echo 'me@box: Permission denied (publickey).' >&2; exit 255");
    let denied = pi_rpc::remote::ssh::connect("me@box", None).err().unwrap();
    assert!(
        denied.to_string().contains("without a prompt"),
        "{denied:#}"
    );
}

/// A stand-in `tailscale` CLI in `scratch` that puts this machine's
/// tailnet address on loopback, answering `status` with `status.json` and
/// `whois` with `whois.json` ([`tailnet_status`], [`tailnet_caller`]).
fn stand_in_tailscale(scratch: &Scratch) -> PathBuf {
    let tailscale = scratch.0.join("tailscale");
    std::fs::write(
        &tailscale,
        format!(
            "#!/bin/sh\ncase \"$1\" in status) cat '{dir}/status.json' ;; whois) cat '{dir}/whois.json' ;; esac\n",
            dir = scratch.0.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&tailscale, std::fs::Permissions::from_mode(0o755)).unwrap();
    tailscale
}

/// This machine, as the stand-in `tailscale status` says: owned by user 7
/// unless `tags`, at 127.0.0.1, named box.tail1234.ts.net.
fn tailnet_status(scratch: &Scratch, tags: Value) {
    let status = json!({
        "BackendState": "Running",
        "Self": {"UserID": 7, "Tags": tags, "TailscaleIPs": ["127.0.0.1"],
            "DNSName": "box.tail1234.ts.net."},
        "User": {"7": {"ID": 7, "LoginName": "me@example.com"}}
    });
    std::fs::write(scratch.0.join("status.json"), status.to_string()).unwrap();
}

/// Who calls, as the stand-in `tailscale whois` says: `user` on laptop.
fn tailnet_caller(scratch: &Scratch, user: i64) {
    let whois = json!({
        "Node": {"ComputedName": "laptop"},
        "UserProfile": {"ID": user, "LoginName": format!("user{user}@example.com")}
    });
    std::fs::write(scratch.0.join("whois.json"), whois.to_string()).unwrap();
}

/// Dial the tailnet listener on loopback `port` and say `hello`.
fn dial_tailnet(port: u16) -> std::io::Result<(Connection, anyhow::Result<Option<Value>>)> {
    let socket = std::net::TcpStream::connect(("127.0.0.1", port))?;
    let connection = Connection::plain(Stream::Tcp(socket), "test".into()).unwrap();
    let greeted = plain::greet(&connection, Duration::from_secs(10));
    Ok((connection, greeted))
}

/// The tailnet listener with a stand-in `tailscale` CLI that puts this
/// machine's tailnet address on loopback and names each caller from
/// `whois.json`: the owner gets in, another user is refused with why, and
/// a tagged machine won't listen unless told whom to let in.
#[test]
fn the_tailnet_listener_lets_in_the_machine_owner_only() {
    let scratch = Scratch::new("tailnet");
    let tailscale = stand_in_tailscale(&scratch);
    let status = |tags: Value| tailnet_status(&scratch, tags);
    let whois = |user: i64| tailnet_caller(&scratch, user);
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let start = |extra: &[&str]| {
        scratch
            .command("start")
            .arg(format!("--tailnet={port}"))
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap()
    };
    let dial = || dial_tailnet(port).unwrap();

    status(json!(["tag:server"]));
    let refused = start(&[]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("stopped at once"));
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    assert!(log.contains("tagged in Tailscale"), "{log}");

    status(json!(null));
    assert!(start(&[]).status.success());
    // This machine's clients are told where the tailnet reaches it: the
    // address alone, for a QR code another device of the owner scans.
    let local = scratch.client();
    local.send(&relay::host(None)).unwrap();
    assert_eq!(
        relay::parse_hosting(&next(&local, "hosting"))
            .unwrap()
            .tailnet
            .and_then(|tailnet| tailnet.address),
        Some(format!("tailscale://box.tail1234.ts.net:{port}"))
    );
    whois(7);
    let (owner, greeted) = dial();
    assert!(greeted.unwrap().is_some());
    owner.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&owner, "sessions")["sessions"], json!([]));
    // How an agent starts is for this machine's own programs to choose.
    let launch = relay::Launch {
        env: vec![("GENTLE_UI_MODE".into(), "full".into())],
        ..relay::Launch::default()
    };
    owner
        .send(&relay::open_with(
            "o1",
            scratch.project().to_str().unwrap(),
            &launch,
            None,
        ))
        .unwrap();
    assert_eq!(
        next(&owner, "error")["message"],
        "only a client on this machine may choose how an agent starts"
    );

    whois(8);
    let (_, greeted) = dial();
    assert_eq!(
        greeted.unwrap_err().to_string(),
        "the server refused: user8@example.com is not this machine's owner in Tailscale"
    );
}

/// A client over the tailnet (the phone's host, for this machine) starts a
/// session again as it was, resuming its own conversation, and chooses
/// neither another conversation nor how the agent starts.
#[test]
fn a_tailnet_client_restarts_a_session_only_with_its_own_conversation() {
    let scratch = Scratch::new("tailre");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let cwd = project.to_str().unwrap();
    owner.send(&relay::open("o1", cwd)).unwrap();
    let session = next(&owner, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    owner.send(&relay::attach(&session)).unwrap();
    next(&owner, "snapshot");

    let own = project.join("conversation.jsonl");
    let own = own.to_str().unwrap();
    let launch = relay::Launch::default();
    for refused in [
        relay::restart(&session, cwd, None, Some("/elsewhere/other.jsonl")),
        relay::restart(&session, cwd, Some(&launch), Some(own)),
    ] {
        owner.send(&refused).unwrap();
        assert_eq!(
            next(&owner, "error")["message"],
            "only a client on this machine may choose how an agent starts"
        );
    }
    assert_eq!(agent_pids(&scratch).len(), 1);

    owner
        .send(&relay::restart(&session, cwd, None, Some(own)))
        .unwrap();
    assert_eq!(
        next(&owner, "detached")["reason"],
        "the session's agent restarted"
    );
    owner.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&owner, "snapshot")["messages"][0]["content"],
        format!("resumed {own}")
    );
}

/// A server listening on the tailnet, and a session in its project opened by
/// the machine's owner over it, its conversation file saved: its client, the
/// session and the project folder.
fn tailnet_session(scratch: &Scratch) -> (Connection, String, PathBuf) {
    let tailscale = stand_in_tailscale(scratch);
    tailnet_status(scratch, json!(null));
    tailnet_caller(scratch, 7);
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    let (session, project) = open_attached(scratch, &owner);
    waiting_for_its_file(scratch);
    (owner, session, project)
}

/// A session `client` opened in the scratch project and follows, and the
/// project folder.
fn open_attached(scratch: &Scratch, client: &Connection) -> (String, PathBuf) {
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(client, "snapshot");
    (session, project)
}

/// An awake agent that won't say its conversation is not restarted from
/// elsewhere on the file it had before, which may no longer be its own.
#[test]
fn a_tailnet_restart_is_refused_when_the_agent_does_not_say_its_conversation() {
    let scratch = Scratch::new("tailstale");
    let (owner, session, project) = tailnet_session(&scratch);
    owner
        .send(&relay::request(&session, "n", json!({"type": "no-state"})))
        .unwrap();
    next(&owner, "response");
    quiet();
    let own = project.join("conversation.jsonl");
    owner
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            own.to_str(),
        ))
        .unwrap();
    assert_eq!(
        next(&owner, "error")["message"],
        "could not read the session's conversation; it was not restarted"
    );
    assert_eq!(agent_pids(&scratch).len(), 1);
    assert_eq!(running_agents(&scratch), 1);
}

/// Nor does a client elsewhere continue its conversation in another folder.
#[test]
fn a_tailnet_restart_is_refused_in_another_folder() {
    let scratch = Scratch::new("tailcwd");
    let (owner, session, project) = tailnet_session(&scratch);
    let own = project.join("conversation.jsonl");
    let elsewhere = std::fs::canonicalize(&scratch.0).unwrap();
    owner
        .send(&relay::restart(
            &session,
            elsewhere.to_str().unwrap(),
            None,
            own.to_str(),
        ))
        .unwrap();
    assert_eq!(
        next(&owner, "error")["message"],
        "only a client on this machine may choose how an agent starts"
    );
    assert_eq!(agent_pids(&scratch).len(), 1);
    assert_eq!(running_agents(&scratch), 1);
}

/// `restart` with `ifIdle`, from a client on the machine too (the phone's
/// hub): a folder and a conversation the session doesn't have together are
/// refused.
#[test]
fn an_if_idle_restart_takes_only_the_folder_and_conversation_the_session_has() {
    let scratch = Scratch::new("ifown");
    let client = scratch.client();
    let (session, project) = open_attached(&scratch, &client);
    let own = project.join("conversation.jsonl");
    let elsewhere = std::fs::canonicalize(&scratch.0).unwrap();
    let restart = |cwd: &Path, file: &Path| {
        let message = json!({"type": "restart", "session": session, "cwd": cwd.to_str(),
            "resume": file.to_str(), "ifIdle": true});
        client.send(&message).unwrap();
    };
    for (cwd, file) in [
        (elsewhere.as_path(), own.as_path()),
        (project.as_path(), Path::new("/elsewhere/other.jsonl")),
    ] {
        restart(cwd, file);
        assert_eq!(
            next(&client, "error")["message"],
            "the session's folder or conversation changed; it was not restarted"
        );
    }
    assert_eq!(agent_pids(&scratch).len(), 1);
    restart(&project, &own);
    next(&client, "detached");
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        format!("resumed {}", own.display())
    );
}

/// The server itself refuses `restart` with `ifIdle` while the agent works or
/// a question is open, before it detaches or stops anything. A `restart`
/// without it (the desktop's) goes ahead as always.
#[test]
fn an_if_idle_restart_leaves_a_working_or_waiting_session_alone() {
    let scratch = Scratch::new("ifidle");
    let client = scratch.client();
    let (session, project) = open_attached(&scratch, &client);
    let own = project.join("conversation.jsonl");
    let phone = scratch.client();
    let refused = |why: &str| {
        let message = json!({"type": "restart", "session": session, "cwd": project.to_str(),
            "resume": own.to_str(), "ifIdle": true});
        phone.send(&message).unwrap();
        assert_eq!(next(&phone, "error")["message"], why);
        // Still followed, by the same agent.
        client
            .send(&relay::request(&session, "s", json!({"type": "get_state"})))
            .unwrap();
        loop {
            let message = plain::first_message(&client, Duration::from_secs(10)).unwrap();
            assert_ne!(message["type"], "detached");
            if message["type"] == "response" && message["id"] == "s" {
                break;
            }
        }
        assert_eq!(agent_pids(&scratch).len(), 1);
        assert_eq!(running_agents(&scratch), 1);
    };
    let command = |command: Value| {
        client
            .send(&relay::request(&session, "c", command))
            .unwrap();
        next(&client, "response");
    };
    command(json!({"type": "run"}));
    refused("that session is running a turn");
    command(json!({"type": "settle"}));
    command(json!({"type": "ask", "tag": "q1"}));
    refused("that session is waiting for an answer");

    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            own.to_str(),
        ))
        .unwrap();
    assert_eq!(
        next(&client, "detached"),
        relay::detached(&session, "the session's agent restarted")
    );
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    assert_eq!(agent_pids(&scratch).len(), 2);
}

/// A server with phone access on, as the host of `machines`: a client on it
/// and where its page is served.
fn phone_host(
    scratch: &Scratch,
    machines: &[Value],
    prepare: impl FnOnce(&mut Command),
) -> (Connection, u16, String) {
    let port = free_port();
    let mut command = scratch.command("start");
    command.arg(format!("--web={port}")).arg("--web-local");
    prepare(&mut command);
    let started = command.output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(machines)).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    (client, port, web.prefix)
}

/// Wait until the phone's list has an idle session on the machine at `index`.
fn listed_idle(port: (u16, &str), index: usize) {
    let mut events = Events::open(port, "/api/events");
    while events.next_of("machines")[index]["sessions"][0]["state"] != "idle" {}
}

/// Phone access signs in to nothing and installs nothing: that is asked of the
/// server, and a phone's commands only reach the agent of a session.
#[test]
fn phone_access_has_no_way_to_sign_in_or_install() {
    let scratch = Scratch::new("webnologin");
    let (client, port, prefix) = phone_host(&scratch, &[], |_| ());
    let port = (port, prefix.as_str());
    let (session, _) = open_attached(&scratch, &client);
    listed_idle(port, 0);
    let install = pi_rpc::LoginRequest::Install {
        provider: "claude-code".into(),
    };
    let login = pi_rpc::LoginRequest::Login {
        provider: "claude-code".into(),
        oauth: true,
    };
    for message in [
        relay::login_open("s"),
        relay::login_input("s", &login),
        relay::login_input("s", &install),
        install.to_json(),
    ] {
        let kind = message["type"].as_str().unwrap();
        let asked = http(port, "POST", &format!("/api/{kind}"), None, Some(&message));
        assert_eq!(asked.0, 404, "{asked:?}");
        let body = json!({"machine": "this", "session": session, "command": message});
        let said = http(port, "POST", "/api/command", None, Some(&body)).1;
        for word in ["login_opened", "login_message", "sign-in helper"] {
            assert!(!said.to_string().contains(word), "{said}");
        }
    }
    let started = agents_started(&scratch);
    let signs_in = started.iter().any(|args| args.contains("agent-rpc"));
    assert!(!signs_in, "{started:?}");
}

/// Another client's prompt the list doesn't show as work yet: the phone's
/// `/reload` is refused by the session's server, and its agent stays.
#[test]
fn phone_access_does_not_restart_a_session_another_client_just_gave_work() {
    let scratch = Scratch::new("webrace");
    let (client, port, prefix) = phone_host(&scratch, &[], |_| ());
    let port = (port, prefix.as_str());
    let (session, _) = open_attached(&scratch, &client);
    listed_idle(port, 0);
    let prompt = json!({"type": "prompt", "message": "held-turn"});
    client.send(&relay::request(&session, "p", prompt)).unwrap();
    next(&client, "response");
    let body = json!({"machine": "this", "session": session});
    assert_eq!(
        http(port, "POST", "/api/restart", None, Some(&body)),
        (200, json!({"error": "that session is running a turn"}))
    );
    assert_eq!(agent_pids(&scratch).len(), 1);
    assert_eq!(running_agents(&scratch), 1);
}

/// The phone's list says what a session asks, the oldest question first, and
/// moves on to the next one; an answer that names one already closed is
/// refused and closes nothing.
#[test]
fn phone_access_lists_the_open_question_and_refuses_an_answer_to_a_closed_one() {
    let scratch = Scratch::new("webcenter");
    let (client, port, prefix) = phone_host(&scratch, &[], |_| ());
    let port = (port, prefix.as_str());
    let (session, _) = open_attached(&scratch, &client);
    let mut events = Events::open(port, "/api/events");
    let mut asking = |id: Option<&str>| loop {
        let machine = events.next_of("machines")[0].clone();
        let listed = &machine["sessions"][0];
        let asked = listed["question"]["id"].as_str();
        if listed["id"] == session.as_str() && asked == id {
            break machine;
        }
    };
    let idle = asking(None);
    assert_eq!(
        idle["center"],
        json!({"place": 0, "name": idle["name"], "cards": [session], "folded": []})
    );

    for id in ["q1", "q2"] {
        let ask = json!({"type": "ask", "tag": id});
        client.send(&relay::request(&session, id, ask)).unwrap();
        next(&client, "response");
    }
    let machine = asking(Some("q1"));
    let mut listed = machine["sessions"][0].clone();
    let asked = listed["question"]["asked"].take();
    assert!(asked.as_u64().is_some_and(|at| at > 1_700_000_000_000));
    assert_eq!(
        listed["question"],
        json!({"id": "q1", "method": "confirm", "title": "Go?", "message": "Sure?",
            "asked": null, "here": true})
    );
    assert_eq!(
        listed["center"],
        json!({"state": "needs_you", "project": "project", "number": 1})
    );
    assert_eq!(machine["center"]["cards"], json!([session]));

    let answer = |id: &str| {
        let body = json!({"machine": "this", "session": session, "id": id, "confirmed": true});
        http(port, "POST", "/api/answer", None, Some(&body))
    };
    assert_eq!(answer("q1"), (200, json!({"ok": true})));
    // Still waiting, on the next one.
    assert_eq!(asking(Some("q2"))["sessions"][0]["state"], "waiting");
    let closed = json!({"error": "that question was already answered, or it expired"});
    assert_eq!(answer("q1"), (200, closed));
    // Refused, it left the open one open.
    assert_eq!(answer("q2"), (200, json!({"ok": true})));
    assert_eq!(asking(None)["sessions"][0]["state"], "idle");
}

/// Whatever a session asks is answered from the phone's list: a list that
/// takes several says what is marked, and what the list has no room for comes
/// whole when asked. Its agent gets each answer word for word.
#[test]
fn phone_access_gives_any_question_whole_and_its_agent_gets_the_answer() {
    let mut told = Told::new("webwhole");
    let ask = |id: &str, method: &str, more: Value| {
        let mut ask = json!({"type": "extension_ui_request", "id": id, "method": method});
        ask.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        ask
    };
    let long = "Before a review runs, read this. ".repeat(100);
    let (yes, own) = ("Run it", "Type something.");
    let rows = ["[x] Text", "[ ] Files", "Done", own];
    for (id, method, asks, reads, answer) in [
        (
            "several",
            "select",
            json!({"title": "Keep?", "options": rows}),
            Value::Null,
            json!({"value": "[ ] Files"}),
        ),
        (
            "consent",
            "select",
            json!({"title": long, "options": [yes, "Not now"]}),
            json!({"title": long, "options": [yes, "Not now"]}),
            json!({"value": yes}),
        ),
        (
            "command",
            "confirm",
            json!({"title": "Go?", "message": long}),
            json!({"title": "Go?", "message": long}),
            json!({"confirmed": true}),
        ),
        (
            "text",
            "editor",
            json!({"title": "Edit", "prefill": "one\ntwo"}),
            json!({"title": "Edit", "prefill": "one\ntwo"}),
            json!({"value": "one"}),
        ),
    ] {
        told.emit(&[ask(id, method, asks)]);
        let listed = told.listed(|session| session["question"]["id"] == id);
        assert_eq!(listed["question"]["here"], reads.is_null(), "{id}");
        let mut whole = reads;
        if whole.is_null() {
            assert_eq!(
                listed["question"]["marks"],
                json!([{"on": true, "label": "Text"}, {"on": false, "label": "Files"}, null, null])
            );
            assert_eq!(listed["question"]["own"], own);
        } else {
            whole["id"] = json!(id);
            whole["method"] = json!(method);
            whole["here"] = json!(true);
        }
        assert_eq!(told.details()["dialog"], whole, "{id}");
        let mut body = json!({"machine": "this", "session": told.session, "id": id});
        body.as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        let port = (told.port, told.prefix.as_str());
        assert_eq!(
            http(port, "POST", "/api/answer", None, Some(&body)),
            (200, json!({"ok": true}))
        );
        told.listed(|session| session["question"].is_null());
        // Once it took another command, it read the answer before it.
        told.does(json!({"type": "warn"}));
        let got = std::fs::read_to_string(told.scratch.project().join("project/answers"));
        let got: Value = serde_json::from_str(got.unwrap().lines().last().unwrap()).unwrap();
        let mut sent = json!({"type": "extension_ui_response", "id": id});
        sent.as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        assert_eq!(got, sent);
    }
}

/// A question is answered while its agent has yet to send the conversation,
/// as a long one takes: the phone hears that it arrived then, not after it.
#[test]
fn phone_access_delivers_an_answer_without_waiting_for_the_conversation() {
    let scratch = Scratch::new("webfast");
    let (client, port, prefix) = phone_host(&scratch, &[], |_| ());
    let port = (port, prefix.as_str());
    let (session, _) = open_attached(&scratch, &client);
    let mut events = Events::open(port, "/api/events");
    let ask = json!({"type": "ask", "tag": "q1"});
    client.send(&relay::request(&session, "a", ask)).unwrap();
    next(&client, "response");
    while events.next_of("machines")[0]["sessions"][0]["question"]["id"] != "q1" {}
    std::fs::write(scratch.project().join("project/stall-messages"), "").unwrap();
    let body = json!({"machine": "this", "session": session, "id": "q1", "confirmed": true});
    assert_eq!(
        http(port, "POST", "/api/answer", None, Some(&body)),
        (200, json!({"ok": true}))
    );
    assert_eq!(next(&client, "resolved")["id"], "q1");
}

/// A client that only follows the list answers the question it names, once and
/// no other, and is told; everything else still needs the session attached.
#[test]
fn a_listed_question_is_answered_without_attaching() {
    let scratch = Scratch::new("ansfar");
    let owner = scratch.client();
    let (session, _) = open_attached(&scratch, &owner);
    for id in ["q1", "q2"] {
        let ask = json!({"type": "ask", "tag": id});
        owner.send(&relay::request(&session, id, ask)).unwrap();
        next(&owner, "response");
    }
    let client = scratch.client();
    let yes = |id: &str| relay::answer_to(&session, id, &pi_rpc::UiAnswer::Confirmed(true));
    let refused = |message: &Value| {
        client.send(message).unwrap();
        next(&client, "error")["message"].clone()
    };
    let wrong = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Value("x".into()));
    assert_eq!(refused(&wrong), "that answer does not fit the question");
    client.send(&yes("q1")).unwrap();
    assert_eq!(next(&client, "resolved")["id"], "q1");
    assert_eq!(next(&owner, "resolved")["id"], "q1");
    let over = "that question was already answered, or it expired";
    assert_eq!(refused(&yes("q1")), over);
    client.send(&json!({"type": "list"})).unwrap();
    let listed = listed_where(&client, |listed| {
        listed["sessions"][0]["question"]["id"] == "q2"
    });
    assert_eq!(listed["sessions"][0]["state"], "waiting");
    let prompt = json!({"type": "prompt", "message": "hi"});
    assert_eq!(
        refused(&relay::request(&session, "p", prompt)),
        "this client is not attached to that session"
    );
    client.send(&yes("q2")).unwrap();
    assert_eq!(next(&client, "resolved")["id"], "q2");
    // Asleep, an answer to nothing wakes nobody.
    quiet();
    hibernated(&owner, &session);
    assert_eq!(refused(&yes("q2")), over);
    assert_eq!(agent_pids(&scratch).len(), 1);
}

/// A session on the phone whose agent says what `emit` is given.
struct Told {
    scratch: Scratch,
    client: Connection,
    port: u16,
    prefix: String,
    session: String,
    events: Events,
}

impl Told {
    fn new(name: &str) -> Self {
        Self::with(Scratch::new(name))
    }

    fn with(scratch: Scratch) -> Self {
        let (client, port, prefix) = phone_host(&scratch, &[], |_| ());
        let (session, _) = open_attached(&scratch, &client);
        let events = Events::open((port, prefix.as_str()), "/api/events");
        Self {
            scratch,
            client,
            port,
            prefix,
            session,
            events,
        }
    }

    fn does(&self, command: Value) {
        self.client
            .send(&relay::request(&self.session, "d", command))
            .unwrap();
        next(&self.client, "response");
    }

    fn emit(&self, records: &[Value]) {
        let lines: String = records.iter().map(|record| format!("{record}\n")).collect();
        std::fs::write(self.scratch.project().join("project/emit"), lines).unwrap();
        self.does(json!({"type": "emit"}));
    }

    /// The session in the first list that `is` so.
    fn listed(&mut self, is: impl Fn(&Value) -> bool) -> Value {
        loop {
            let session = self.events.next_of("machines")[0]["sessions"][0].clone();
            if session["id"] == self.session.as_str() && is(&session) {
                return session;
            }
        }
    }

    fn details(&self) -> Value {
        let path = format!("/api/session-details?machine=this&session={}", self.session);
        let (status, mut details) =
            http((self.port, self.prefix.as_str()), "GET", &path, None, None);
        assert_eq!(status, 200, "{details}");
        // It always says that this server tells a session's card.
        let card = details.as_object_mut().unwrap().remove("card");
        assert_eq!(card, Some(json!(true)));
        details
    }
}

/// Its agent went to another conversation on its own: once its file says so,
/// the list no longer shows the subagents of the one it left.
#[test]
fn phone_access_unlists_the_subagents_of_a_conversation_its_file_left() {
    let mut told = Told::new("webfile");
    let named = told.scratch.project().join("project/file-name");
    std::fs::write(&named, "other").unwrap();
    told.does(json!({"type": "settle"}));
    knows_conversation(&told.scratch, "other.jsonl");
    told.emit(&[
        json!({"type": "agent_start"}),
        subagents_say(json!([subagent("w1", "worker", "completed", 1, json!({}))])),
    ]);
    // Its file is read once the list already said it settled.
    told.does(json!({"type": "slow-state"}));
    told.does(json!({"type": "settle"}));
    told.listed(|session| session["state"] == "idle" && session["subagents"].is_object());
    told.listed(|session| session["subagents"].is_null());
    assert_eq!(told.details(), json!({}));
}

fn todo_result(tasks: Value) -> Value {
    json!({"type": "tool_execution_end", "toolCallId": "t", "toolName": "todo", "isError": false,
        "result": {"content": [], "details": {"gentleTodo": {"tasks": tasks}}}})
}

/// The list says how far a running session's to-do is and the task it does
/// now, cut, and never once it stopped; all of it comes only when asked, at
/// rest too, as its card on the desktop has it.
#[test]
fn phone_access_lists_a_running_sessions_todo_and_gives_the_whole_of_it_when_asked() {
    let mut told = Told::new("webtodo");
    let long = "x".repeat(1000);
    let tasks = json!([
        {"id": 1, "title": "Find it", "status": "done"},
        {"id": 2, "title": long, "status": "in_progress", "note": "cutting the network"},
        {"id": 3, "title": "Agree", "status": "blocked", "note": "waits for Remote"},
        {"id": 4, "title": "Not now", "status": "dropped"},
        {"id": 5, "title": "Guide", "status": "pending"},
    ]);
    // Before any run nobody works on it: the list doesn't say it.
    told.emit(&[todo_result(tasks.clone())]);
    assert_eq!(told.details()["todo"][0]["title"], "Find it");
    told.emit(&[json!({"type": "agent_start"})]);
    let listed = told.listed(|session| session["state"] == "working");
    let now = format!("{}…", "x".repeat(100));
    assert_eq!(
        listed["todo"],
        json!({"done": 1, "doing": 1, "blocked": 1, "total": 4, "rev": 1, "now": now})
    );
    let title = format!("{}…", "x".repeat(300));
    assert_eq!(
        told.details(),
        json!({"todo": [
            {"title": "Find it", "status": "done"},
            {"title": title, "status": "in_progress", "note": "cutting the network"},
            {"title": "Agree", "status": "blocked", "note": "waits for Remote"},
            {"title": "Guide", "status": "pending"},
        ]})
    );
    // Live.
    told.emit(&[todo_result(json!([{"title": "Find it", "status": "done"}]))]);
    let done = json!({"done": 1, "doing": 0, "blocked": 0, "total": 1, "rev": 2});
    told.listed(|session| session["todo"] == done);
    told.does(json!({"type": "settle"}));
    let idle = told.listed(|session| session["state"] == "idle");
    assert_eq!(idle.get("todo"), None);
    assert_eq!(
        told.details(),
        json!({"todo": [{"title": "Find it", "status": "done"}]})
    );
    // Another conversation has its own.
    told.does(json!({"type": "new_session"}));
    told.does(json!({"type": "run"}));
    let new = told.listed(|session| session["state"] == "working");
    assert_eq!(new.get("todo"), None);
}

/// An agent closes a question it has no use for, as when its call was
/// cancelled: the session waits only for the others.
#[test]
fn a_question_its_agent_closes_is_not_waited_for() {
    let mut told = Told::new("webclosed");
    told.emit(&[json!({"type": "agent_start"})]);
    told.does(json!({"type": "ask", "tag": "q1"}));
    told.does(json!({"type": "ask", "tag": "q2"}));
    told.listed(|session| session["state"] == "waiting");
    let close = |id: &str| json!({"type": "extension_ui_response", "id": id, "cancelled": true});
    told.emit(&[
        close("q1"),
        json!({"type": "session_info_changed", "name": "One"}),
    ]);
    let one = told.listed(|session| session["title"] == "One");
    assert_eq!(one["state"], "waiting");
    // The close alone tells it.
    told.emit(&[close("q2")]);
    told.listed(|session| session["state"] == "working");
}

/// What was said in a conversation is kept until its agent confirms that it
/// went to another: asked and refused, or cancelled, it is still there. Once
/// it did, nothing said before that shows under the new one.
#[test]
fn phone_access_forgets_what_a_session_said_only_once_it_changed_conversation() {
    let mut told = Told::new("webmoved");
    let project = told.scratch.project().join("project");
    let ask = json!({"type": "tool_execution_start", "toolCallId": "c", "toolName": "ask_user_choice",
        "args": {"question": "Go?", "options": [], "context": {"risk": "Old links"}}});
    let plan = |title: &str| todo_result(json!([{"title": title, "status": "in_progress"}]));
    let all = [json!({"type": "agent_start"}), plan("Find it"), ask];
    let switch = |told: &Told| {
        let body = json!({"machine": "this", "session": told.session, "method": "switch_session",
            "params": {"scope": "project", "id": "5e21"}});
        let port = (told.port, told.prefix.as_str());
        http(port, "POST", "/api/desktop", None, Some(&body)).1
    };
    told.emit(&all);
    told.does(json!({"type": "ask", "tag": "q1"}));
    told.listed(|session| session["state"] == "waiting");
    let before = told.details();
    assert_eq!(before["question"]["context"], json!({"risk": "Old links"}));
    for kind in ["new_session", "switch_session", "fork", "clone"] {
        told.does(json!({"type": kind, "tag": "refuse"}));
        assert_eq!(told.details(), before, "{kind} was refused");
        std::fs::write(project.join("moved"), r#"{"cancelled":true}"#).unwrap();
        told.does(json!({"type": kind}));
        assert_eq!(told.details(), before, "{kind} was cancelled");
        std::fs::remove_file(project.join("moved")).unwrap();
    }
    // Words that only look like a command are a message.
    told.does(json!({"type": "prompt", "message": "/new is not a command here"}));
    assert_eq!(told.details(), before);

    // It changes, and what the old one says up to then goes with it.
    let tail = format!(
        "{}\n{}\n",
        plan("Late"),
        json!({"type": "agent_settled", "aborted": true})
    );
    for kind in ["new_session", "switch_session", "fork", "clone"] {
        told.emit(&all);
        told.listed(|session| session["todo"]["now"] == "Find it");
        std::fs::write(project.join("tail"), &tail).unwrap();
        told.does(json!({"type": kind}));
        std::fs::remove_file(project.join("tail")).unwrap();
        told.emit(&[json!({"type": "agent_start"})]);
        assert_eq!(told.details(), json!({}), "{kind} changed it");
        told.emit(&[plan("New")]);
        told.listed(|session| session["todo"]["now"] == "New");
        told.does(json!({"type": "settle"}));
        told.listed(|session| session["state"] == "idle");
        let new = json!([{"title": "New", "status": "in_progress"}]);
        assert_eq!(told.details(), json!({"todo": new}), "only its own");
    }

    // The same through `/resume`, which waits for an idle session.
    told.emit(&[
        json!({"type": "agent_start"}),
        json!({"type": "message_end", "message": {"role": "assistant", "content": [],
            "stopReason": "error", "errorMessage": "529"}}),
        json!({"type": "agent_settled", "aborted": false}),
    ]);
    told.listed(|session| session["failed"] == "529");
    for answer in [
        r#"\"ok\":false,\"error\":{\"code\":\"not_found\",\"message\":\"no\"}"#,
        r#"\"ok\":true,\"data\":{\"id\":\"5e21\",\"changed\":false,\"cancelled\":true}"#,
    ] {
        std::fs::write(project.join("switched"), answer).unwrap();
        switch(&told);
        told.does(json!({"type": "name"}));
        told.does(json!({"type": "warn"}));
        let mut events = Events::open((told.port, told.prefix.as_str()), "/api/events");
        let listed = events.next_of("machines")[0]["sessions"][0].clone();
        assert_eq!(listed["failed"], "529", "{answer}");
    }
    std::fs::remove_file(project.join("switched")).unwrap();
    assert_eq!(switch(&told)["ok"], true);
    told.listed(|session| session["failed"].is_null() && session["state"] == "idle");
}

/// A change of conversation it confirmed before its first file was known says
/// nothing of a later one: that one leaves the to-do behind.
#[test]
fn phone_access_forgets_a_to_do_when_its_file_changes_after_the_first_one_was_unknown() {
    let scratch = Scratch::new("webfirst");
    let project = scratch.project().join("project");
    std::fs::write(project.join("no-file"), "").unwrap();
    let mut told = Told::with(scratch);
    let settle = || json!({"type": "agent_settled", "aborted": false});
    std::fs::write(project.join("file-name"), "first").unwrap();
    let path = state_dir(&told.scratch).join("sessions.json");
    // Until its file is read after a run, which nothing else shows.
    let saved = |file: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&path).is_ok_and(|saved| saved.contains(file)) {
            assert!(
                std::time::Instant::now() < deadline,
                "{file} was never read"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    told.does(json!({"type": "new_session"}));
    std::fs::remove_file(project.join("no-file")).unwrap();
    told.emit(&[json!({"type": "agent_start"}), settle()]);
    saved("first.jsonl");
    told.emit(&[
        json!({"type": "agent_start"}),
        todo_result(json!([{"title": "Old", "status": "in_progress"}])),
    ]);
    told.listed(|session| session["todo"]["now"] == "Old");
    std::fs::write(project.join("file-name"), "second").unwrap();
    told.emit(&[settle()]);
    told.listed(|session| session["state"] == "idle");
    saved("second.jsonl");
    told.emit(&[json!({"type": "agent_start"})]);
    let session = told.listed(|session| session["state"] == "working");
    assert_eq!(session.get("todo"), None);
    assert_eq!(told.details(), json!({}));
}

/// A change of conversation it said, to the one it had, is over once its file
/// is read: when it goes to another one later, on its own, nothing the user
/// allowed meanwhile goes there.
#[test]
fn a_conversation_its_agent_moves_to_later_has_nothing_allowed() {
    let mut told = Told::new("webstale");
    let project = told.scratch.project().join("project");
    let path = state_dir(&told.scratch).join("sessions.json");
    let saved = |text: &str| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let saved = std::fs::read_to_string(&path).unwrap_or_default();
            if saved.contains(text) {
                return saved;
            }
            assert!(std::time::Instant::now() < deadline, "no {text}: {saved}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let run = [
        json!({"type": "agent_start"}),
        json!({"type": "agent_settled", "aborted": false}),
    ];
    told.emit(&run);
    saved("conversation.jsonl");
    told.does(json!({"type": "switch_session"}));
    // The name comes with the file, and shows that it was read.
    std::fs::write(
        project.join("agent-busy"),
        "sessionName\":\"Read\",\"named\n",
    )
    .unwrap();
    told.emit(&run);
    told.listed(|session| session["title"] == "Read");
    std::fs::remove_file(project.join("agent-busy")).unwrap();

    let line = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event", "seq": 1,
        "event": "permission_mode_changed", "data": {"mode": "yolo", "source": "external"}});
    told.emit(&[
        json!({"type": "extension_ui_request", "id": "m", "method": "setWidget",
        "widgetKey": "gentle-desktop-rpc", "widgetLines": [line.to_string()]}),
    ]);
    saved("yolo");
    std::fs::write(project.join("file-name"), "second").unwrap();
    told.emit(&run);
    let saved = saved("second.jsonl");
    assert!(!saved.contains("yolo"), "{saved}");
}

/// The widget Gentle Shell tells its subagents with, and the Desktop event
/// that lists them, restored ones included.
fn subagents_say(tasks: Value) -> Value {
    let line = json!({"schema": "gentle-agents.activity/v1", "tasks": tasks}).to_string();
    json!({"type": "extension_ui_request", "id": "a", "method": "setWidget",
        "widgetKey": "gentle-agents", "widgetLines": [line]})
}

fn subagents_update(agents: &[(&str, &str, &str)]) -> Value {
    let agents: Vec<Value> = agents
        .iter()
        .map(|(id, agent, status)| {
            json!({"id": id, "agent": agent, "status": status, "model": null, "lastStep": status,
                "usage": {"input": 1, "output": 1, "total": 2, "cost": 0.0}})
        })
        .collect();
    let line = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event", "seq": 1,
        "event": "agents_update", "data": {"agents": agents}});
    json!({"type": "extension_ui_request", "id": "u", "method": "setWidget",
        "widgetKey": "gentle-desktop-rpc", "widgetLines": [line.to_string()]})
}

fn subagent(id: &str, agent: &str, status: &str, at: u64, more: Value) -> Value {
    let mut task = json!({"summary": {"id": id, "agent": agent, "label": format!("Task {id}"),
        "prompt": "Start of it…", "status": status, "createdAt": at}, "thread": {"items": []}});
    for (part, fields) in more.as_object().unwrap() {
        for (name, value) in fields.as_object().unwrap() {
            task[part][name] = value.clone();
        }
    }
    task
}

/// Up to three subagents go in the list, the ones that work, ask or failed
/// first, numbered as launched; each one's own words only when it is asked
/// for, and nothing of them at work once their session isn't.
#[test]
fn phone_access_lists_a_sessions_subagents_and_says_what_one_is_about_when_asked() {
    let mut told = Told::new("websubs");
    let long = "x".repeat(5000);
    let tool = |name: &str, args: Value, running: bool, failed: bool| {
        json!({"kind": "tool", "name": name, "args": args.to_string(),
            "running": running, "isError": failed, "output": "secret output"})
    };
    let steps: Vec<Value> = (0..9)
        .map(|n| {
            tool(
                "read",
                json!({"path": format!("src/{n}.rs")}),
                n == 8,
                n == 7,
            )
        })
        .chain([
            json!({"kind": "thinking", "text": "hidden thought"}),
            json!({"kind": "text", "text": "Halfway there."}),
            tool(
                "subagent_parent_message",
                json!({"message": "Which wait?"}),
                true,
                false,
            ),
        ])
        .collect();
    let worker = "gentle-ai-worker";
    let tasks = |second: &str| {
        json!([
            subagent(
                "w2",
                worker,
                second,
                20,
                json!({"thread": {"items": steps}})
            ),
            subagent(
                "f",
                "gentle-ai-explore",
                "failed",
                40,
                json!({"summary": {"error": long}})
            ),
            subagent(
                "w1",
                worker,
                "completed",
                10,
                json!({"thread": {"items": [
                {"kind": "text", "text": "All rewritten."}]}})
            ),
            subagent(
                "v",
                "verify",
                "completed",
                30,
                json!({"summary": {"label": long}})
            ),
        ])
    };
    told.emit(&[
        json!({"type": "agent_start"}),
        json!({"type": "tool_execution_start", "toolCallId": "r", "toolName": "subagent_run",
            "args": {"agent": worker, "prompt": "Write the tests, all of them."}}),
        json!({"type": "tool_execution_end", "toolCallId": "r", "toolName": "subagent_run",
            "result": {"details": {"gentleAgents": {"taskId": "w2", "agent": worker}}}}),
        subagents_say(tasks("running")),
    ]);
    // A list from just before the turn counts as work leaves out the one at work.
    let listed =
        told.listed(|session| session["state"] == "working" && session["subagents"].is_object());
    let entry = |id: &str, name: &str, agent: &str, task: &str, state: &str| json!({"id": id, "name": name, "agent": agent, "task": task, "state": state});
    let first = entry(
        "w1",
        "Worker 1",
        "gentle-ai-worker 1",
        "Task w1",
        "finished",
    );
    let second = entry("w2", "Worker 2", "gentle-ai-worker 2", "Task w2", "running");
    let explore = entry("f", "Explore", "gentle-ai-explore", "Task f", "failed");
    let label = format!("{}…", "x".repeat(80));
    let verify = entry("v", "Verify", "verify", &label, "finished");
    assert_eq!(
        listed["subagents"],
        json!({"shown": [explore, verify, second], "more": 1, "rev": 1}),
        "the last launched first"
    );
    let whole = told.details()["subagents"].clone();
    assert_eq!(whole.as_array().unwrap().len(), 4);
    assert_eq!(whole[2]["name"], "Verify", "as launched");
    assert_eq!(whole[2]["task"], label);

    let about = |told: &Told, id: &str| {
        let path = format!(
            "/api/session-details?machine=this&session={}&subagent={id}",
            told.session
        );
        http((told.port, told.prefix.as_str()), "GET", &path, None, None).1
    };
    let step = |n: u8, state: &str| json!({"text": format!("Read src/{n}.rs"), "state": state});
    let mut asks = second.clone();
    asks["needs"] = json!("answer");
    asks["question"] = json!("Which wait?");
    asks["asked"] = json!("Write the tests, all of them.");
    asks["said"] = json!("Halfway there.");
    asks["cut"] = json!(true);
    asks["steps"] = json!([
        step(3, "done"),
        step(4, "done"),
        step(5, "done"),
        step(6, "done"),
        step(7, "failed"),
        step(8, "running")
    ]);
    assert_eq!(about(&told, "w2"), json!({"subagent": asks}));
    let mut done = first;
    done["needs"] = json!("nothing");
    done["asked"] = json!("Start of it…");
    done["said"] = json!("All rewritten.");
    done["steps"] = json!([]);
    assert_eq!(about(&told, "w1"), json!({"subagent": done}));
    let failure = about(&told, "f")["subagent"]["failure"].clone();
    assert_eq!(failure, format!("{}…", "x".repeat(500)));
    assert_eq!(about(&told, "nobody"), json!({}));

    // At rest: the ones that ended are still what they are, none works.
    told.does(json!({"type": "settle"}));
    let idle = told.listed(|session| session["state"] == "idle");
    let shown = idle["subagents"]["shown"].as_array().unwrap();
    assert!(shown.iter().all(|one| one["state"] != "running"), "{idle}");
    assert_eq!(about(&told, "w2"), json!({}));
    // One goes away once it is told; its number stays with the rest.
    told.emit(&[
        json!({"type": "agent_start"}),
        subagents_say(tasks("cancelled")),
    ]);
    let listed = told.listed(|session| session["subagents"]["rev"] == 2);
    assert_eq!(listed["subagents"]["shown"][2]["state"], "stopped");
    // Another conversation has its own.
    told.does(json!({"type": "new_session"}));
    told.emit(&[json!({"type": "agent_start"})]);
    told.listed(|session| session.get("subagents").is_none());
    told.emit(&[subagents_say(json!([subagent(
        "n",
        worker,
        "queued",
        1,
        json!({})
    )]))]);
    let listed = told.listed(|session| session["subagents"].is_object());
    assert_eq!(listed["subagents"]["shown"][0]["name"], "Worker");
    assert_eq!(listed["subagents"]["shown"][0]["state"], "waiting");
    assert_eq!(about(&told, "n")["subagent"]["needs"], "turn");
}

/// Reloading the extensions cancels the ones at work after its last word of
/// them, and starts with an empty list: they were stopped, and don't work for
/// ever. The widget leaves out ended ones too, which are still what they were.
#[test]
fn phone_access_says_a_subagent_its_widget_dropped_at_work_was_stopped() {
    let mut told = Told::new("websubsgone");
    let both = json!([
        subagent("w", "worker", "running", 1, json!({})),
        subagent("d", "docs", "completed", 2, json!({}))
    ]);
    let states = |session: &Value| {
        let shown = session["subagents"]["shown"].as_array().cloned();
        let shown = shown.unwrap_or_default();
        shown
            .iter()
            .map(|one| one["state"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    told.emit(&[
        json!({"type": "agent_start"}),
        subagents_update(&[("w", "worker", "running"), ("d", "docs", "completed")]),
        subagents_say(both),
    ]);
    told.listed(|session| states(session) == ["finished", "running"]);
    // One the event told first isn't in the widget yet: it works.
    told.emit(&[
        subagents_update(&[
            ("w", "worker", "running"),
            ("d", "docs", "completed"),
            ("n", "docs", "running"),
        ]),
        subagents_say(json!([])),
        json!({"type": "session_info_changed", "name": "Reloaded"}),
    ]);
    let session = told.listed(|session| session["title"] == "Reloaded");
    assert_eq!(states(&session), ["running", "finished", "stopped"]);
}

/// The end one told with the event stays when the widget drops it at work:
/// it was done, whatever the widget said last, and what it got is kept.
#[test]
fn phone_access_keeps_how_a_subagent_ended_when_its_widget_drops_it() {
    let mut told = Told::new("websubsended");
    let said = json!({"thread": {"items": [{"kind": "text", "text": "All green"}]}});
    let all = |state: [&'static str; 2]| {
        subagents_update(&[("f", "worker", state[0]), ("x", "docs", state[1])])
    };
    told.emit(&[
        json!({"type": "agent_start"}),
        all(["running"; 2]),
        subagents_say(json!([
            subagent("f", "worker", "running", 1, said.clone()),
            subagent("x", "docs", "running", 2, said)
        ])),
        all(["completed", "failed"]),
        subagents_say(json!([])),
        json!({"type": "session_info_changed", "name": "Reloaded"}),
    ]);
    let session = told.listed(|session| session["title"] == "Reloaded");
    let shown = &session["subagents"]["shown"];
    let mut states = [&shown[0], &shown[1]].map(|one| format!("{} {}", one["id"], one["state"]));
    states.sort();
    assert_eq!(states, [r#""f" "finished""#, r#""x" "failed""#]);
    let path = format!(
        "/api/session-details?machine=this&session={}&subagent=f",
        told.session
    );
    let (_, one) = http((told.port, told.prefix.as_str()), "GET", &path, None, None);
    assert_eq!(one["subagent"]["state"], "finished");
    assert_eq!(one["subagent"]["said"], "All green");
}

/// Each message a session, its subagents and the user really send each other
/// is told once, when it goes, to the phones there then: never in the list,
/// nor to one that comes later.
#[test]
fn phone_access_tells_each_message_once_as_it_goes() {
    let mut told = Told::new("webletters");
    let (session, sid) = (told.session.clone(), told.session.as_str());
    let tool = |kind: &str, call: &str, name: &str, more: Value| {
        let mut event = json!({"type": format!("tool_execution_{kind}"), "toolCallId": call,
            "toolName": name});
        event
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        event
    };
    let got = |text: &str, about: Value| {
        json!({"type": "message_end", "message": {"role": "custom",
            "customType": "gentle-agents.result", "content": text,
            "details": {"gentleAgents": about}}})
    };
    let done = got(
        "Subagent (t_1) worker finished.\n\nAll green",
        json!({"taskId": "t_1", "status": "completed"}),
    );
    told.emit(&[
        json!({"type": "agent_start"}),
        tool(
            "start",
            "c1",
            "subagent_run",
            json!({"args": {"agent": "worker", "task": "x".repeat(900)}}),
        ),
        subagents_update(&[("t_1", "worker", "running")]),
        tool(
            "start",
            "c2",
            "subagent_send_message",
            json!({"args": {"task_id": "t_1", "message": "Only the API"}}),
        ),
        tool(
            "end",
            "c2",
            "subagent_send_message",
            json!({"isError": false, "result": {"content": [], "details": {}}}),
        ),
        tool(
            "start",
            "c3",
            "subagent_send_message",
            json!({"args": {"task_id": "t_1", "message": "Refused"}}),
        ),
        tool(
            "end",
            "c3",
            "subagent_send_message",
            json!({"isError": true, "result": {"content": [], "details": {}}}),
        ),
        done.clone(),
        done,
    ]);
    let me = json!({"machine": "this", "session": sid});
    let worker = json!({"machine": "this", "session": sid, "agent": "t_1", "name": "Worker"});
    let mut heard = Vec::new();
    while heard.len() < 3 {
        let (name, data) = told.events.next();
        assert!(
            name == "messages" || !data.to_string().contains("\"messages\""),
            "{data}"
        );
        if name == "messages" {
            heard.extend(data.as_array().unwrap().clone());
        }
    }
    let task = format!("{}…", "x".repeat(160));
    assert_eq!(
        heard,
        [
            json!({"from": me, "to": worker, "said": "task", "text": task}),
            json!({"from": me, "to": worker, "said": "message", "text": "Only the API"}),
            json!({"from": worker, "to": me, "said": "result", "text": "All green"}),
        ]
    );

    // One that changes nothing else goes alone, without the machines again.
    let reply = |text: &str| {
        [
            tool(
                "start",
                "c4",
                "subagent_reply",
                json!({"args": {"task_id": "t_1", "message": text}}),
            ),
            tool(
                "end",
                "c4",
                "subagent_reply",
                json!({"isError": false, "result": {"content": [], "details": {}}}),
            ),
        ]
    };
    told.emit(&reply("First"));
    let first = told.events.next_of("messages");
    assert_eq!(
        first[0]["text"], "First",
        "the result told twice counts once"
    );
    std::thread::sleep(Duration::from_millis(50));
    told.emit(&reply("Second"));
    let (name, alone) = told.events.next();
    assert_eq!(
        (name.as_str(), &alone[0]["said"]),
        ("messages", &json!("reply"))
    );
    assert_eq!(alone[0]["text"], "Second");

    // What the user writes, once its agent took it. One who comes later hears
    // only what goes from then on.
    told.does(json!({"type": "prompt", "message": "Go on"}));
    let yours = |text: &str| {
        json!([{"from": {"you": true}, "to": {"machine": "this", "session": session},
            "said": "message", "text": text}])
    };
    assert_eq!(told.events.next_of("messages"), yours("Go on"));
    let mut late = Events::open((told.port, told.prefix.as_str()), "/api/events");
    late.next_of("machines");
    told.does(json!({"type": "prompt", "message": "And then"}));
    assert_eq!(late.next_of("messages"), yours("And then"));
    assert_eq!(told.events.next_of("messages"), yours("And then"));
}

/// The ones restored with the conversation count too, as on the desktop, and
/// of one only the list tells, what it did isn't known. Asleep, the list tells
/// none, and the ones that ended come when asked for.
#[test]
fn phone_access_numbers_restored_subagents_and_lists_none_of_a_session_asleep() {
    let mut told = Told::new("websubsold");
    told.emit(&[
        json!({"type": "agent_start"}),
        subagents_update(&[("old", "worker", "completed"), ("new", "worker", "running")]),
        subagents_say(json!([subagent("new", "worker", "running", 5, json!({}))])),
    ]);
    let listed = told.listed(|session| session["subagents"]["shown"][0]["task"] == "Task new");
    let names: Vec<&Value> = listed["subagents"]["shown"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| &one["name"])
        .collect();
    assert_eq!(names, ["Worker 2", "Worker 1"]);
    let path = format!(
        "/api/session-details?machine=this&session={}&subagent=old",
        told.session
    );
    let (_, old) = http((told.port, told.prefix.as_str()), "GET", &path, None, None);
    assert_eq!(
        old,
        json!({"subagent": {"id": "old", "name": "Worker 1", "agent": "worker 1",
            "state": "finished", "needs": "nothing", "tokens": 2, "cost": 0.0}})
    );
    told.emit(&[
        subagents_update(&[
            ("old", "worker", "completed"),
            ("new", "worker", "completed"),
        ]),
        json!({"type": "agent_settled", "aborted": false}),
    ]);
    told.listed(|session| session["state"] == "idle" && session["subagents"].is_object());
    quiet();
    let asleep = hibernated(&told.client, &told.session);
    assert_eq!(asleep.get("subagents"), None);
    let ended = told.details()["subagents"].clone();
    let states: Vec<&Value> = ended
        .as_array()
        .unwrap()
        .iter()
        .map(|one| &one["state"])
        .collect();
    assert_eq!(states, ["finished", "finished"]);
    let (_, still) = http((told.port, told.prefix.as_str()), "GET", &path, None, None);
    assert_eq!(still, old);
}

/// What a sleeping session last planned is nobody's work now, so the list
/// doesn't say it, and asking for it starts no agent.
#[test]
fn phone_access_asks_for_details_without_waking_a_session() {
    let mut told = Told::new("webdetails");
    told.emit(&[
        json!({"type": "agent_start"}),
        todo_result(json!([{"title": "Find it", "status": "in_progress"}])),
        json!({"type": "agent_settled", "aborted": false}),
    ]);
    told.listed(|session| session["state"] == "idle");
    quiet();
    let asleep = hibernated(&told.client, &told.session);
    assert_eq!(asleep.get("todo"), None);
    let started = agent_pids(&told.scratch).len();
    assert_eq!(
        told.details(),
        json!({"todo": [{"title": "Find it", "status": "in_progress"}]})
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(agent_pids(&told.scratch).len(), started);
    let nobody = "/api/session-details?machine=this&session=nobody";
    assert_eq!(
        http((told.port, told.prefix.as_str()), "GET", nobody, None, None),
        (200, json!({"error": "there is no such session"}))
    );
}

/// A turn as an agent writes it: asked, a tool that ended, one that failed,
/// one under way, and what it said between them.
fn a_turn() -> [Value; 5] {
    let call = |id: &str, name: &str, args: Value| json!({"type": "toolCall", "id": id, "name": name, "arguments": args});
    [
        json!({"role": "user", "timestamp": 10, "content": [{"type": "text",
            "text": "Fix the build\n\nAttached files:\n- /up/log.txt"}]}),
        json!({"role": "assistant", "timestamp": 11, "model": "big-1", "content": [
            {"type": "text", "text": "Looking at **it**."},
            call("c1", "read", json!({"path": "src/a.rs"})),
            call("c2", "bash", json!({"command": "make"}))],
            "usage": {"input": 100, "output": 20, "cacheRead": 3000, "cacheWrite": 0}}),
        json!({"role": "toolResult", "toolCallId": "c1", "toolName": "read", "content": [], "timestamp": 12}),
        json!({"role": "toolResult", "toolCallId": "c2", "toolName": "bash", "content": [],
            "isError": true, "timestamp": 13}),
        json!({"role": "assistant", "timestamp": 14, "model": "big-1", "content": [
            {"type": "thinking", "thinking": "hidden thought"},
            {"type": "text", "text": "One line is missing."},
            call("c3", "edit", json!({"path": "src/a.rs"}))],
            "usage": {"input": 100, "output": 50, "cacheRead": 4000, "cacheWrite": 0}}),
    ]
}

fn a_turns_steps(last: Option<&str>) -> Value {
    let mut steps = vec![
        json!({"text": "Read src/a.rs", "state": "done"}),
        json!({"text": "Bash make", "state": "failed"}),
    ];
    steps.extend(last.map(|state| json!({"text": "Edit src/a.rs", "state": state})));
    steps.into()
}

/// The conversation file `name` of `scratch`'s project with `entries` in it.
fn write_conversation(scratch: &Scratch, name: &str, entries: &[Value]) {
    let mut text = format!("{}\n", json!({"type": "session", "version": 3, "id": "s"}));
    let mut parent = Value::Null;
    for (n, entry) in entries.iter().enumerate() {
        let mut entry = entry.clone();
        if entry.get("type").is_none() {
            entry = json!({"type": "message", "message": entry});
        }
        entry["id"] = json!(format!("e{n}"));
        entry["parentId"] = parent;
        parent = entry["id"].clone();
        text.push_str(&format!("{entry}\n"));
    }
    std::fs::write(scratch.project().join("project").join(name), text).unwrap();
}

/// The card of a session has what it was asked, what it does and did, what it
/// said, and its model and context, while it works, at rest and asleep; what
/// it left halfway isn't told as under way once it stopped.
#[test]
fn phone_access_says_what_a_session_was_asked_did_and_said() {
    let mut told = Told::new("webcard");
    let turn = a_turn().map(|message| json!({"type": "message_end", "message": message}));
    told.emit(&[
        json!({"type": "agent_start"}),
        json!({"type": "thinking_level_changed", "level": "high"}),
    ]);
    told.emit(&turn);
    told.listed(|session| session["state"] == "working");
    let mut card = json!({"asked": "Fix the build", "said": "One line is missing.",
        "steps": a_turns_steps(Some("running")), "model": "big-1", "effort": "high",
        "context": {"tokens": 4150}});
    assert_eq!(told.details(), card);
    // What wakes it isn't anybody's words, and a compaction starts over.
    told.emit(&[
        json!({"type": "message_end", "message": {"role": "user", "content": "[System-generated Gentle Agents notification, not written by the user] Subagent output was delivered to this session above. Review it and continue."}}),
        json!({"type": "compaction_end"}),
        json!({"type": "agent_settled", "aborted": false}),
    ]);
    told.listed(|session| session["state"] == "idle");
    card["steps"] = a_turns_steps(None);
    card.as_object_mut().unwrap().remove("context");
    assert_eq!(told.details(), card);
    quiet();
    hibernated(&told.client, &told.session);
    let started = agent_pids(&told.scratch).len();
    assert_eq!(told.details(), card);
    assert_eq!(agent_pids(&told.scratch).len(), started);
}

/// Wait until the server knows that a session's conversation is in `file`.
fn knows_conversation(scratch: &Scratch, file: &str) {
    let path = state_dir(scratch).join("sessions.json");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&path).is_ok_and(|saved| saved.contains(file)) {
        assert!(
            std::time::Instant::now() < deadline,
            "{file} was never read"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What was said before the server heard it comes from the conversation file,
/// awake and asleep, and never from the file of the one it left.
#[test]
fn phone_access_reads_the_card_of_a_session_from_its_file() {
    let scratch = Scratch::new("webcardfile");
    let mut entries = a_turn().to_vec();
    entries.push(
        json!({"type": "compaction", "timestamp": 15, "summary": "All", "firstKeptEntryId": "e0"}),
    );
    entries.push(json!({"role": "toolResult", "toolCallId": "t", "toolName": "todo", "content": [],
        "details": {"gentleTodo": {"tasks": [{"title": "Find it", "status": "in_progress"}]}}, "timestamp": 16}));
    write_conversation(&scratch, "conversation.jsonl", &entries);
    let mut told = Told::with(scratch);
    knows_conversation(&told.scratch, "conversation.jsonl");
    // How much was used before a compaction says nothing of now.
    let card = json!({"asked": "Fix the build", "said": "One line is missing.",
        "steps": a_turns_steps(None), "model": "big-1",
        "todo": [{"title": "Find it", "status": "in_progress"}]});
    assert_eq!(told.details(), card);
    quiet();
    hibernated(&told.client, &told.session);
    let started = agent_pids(&told.scratch).len();
    assert_eq!(told.details(), card);
    assert_eq!(agent_pids(&told.scratch).len(), started);

    // It wakes and goes to another one, which says nothing yet.
    std::fs::write(told.scratch.project().join("project/file-name"), "second").unwrap();
    told.emit(&[
        json!({"type": "agent_start"}),
        json!({"type": "agent_settled", "aborted": false}),
    ]);
    told.listed(|session| session["state"] == "idle");
    knows_conversation(&told.scratch, "second.jsonl");
    assert_eq!(told.details(), json!({}));
}

/// The same card of a session on another machine, whatever else its server
/// says; one that doesn't tell it yet leaves it out.
#[test]
fn phone_access_says_the_card_of_a_session_on_a_connected_machine() {
    let card = json!({"asked": "Fix the build", "said": "One line is missing.",
        "steps": a_turns_steps(None), "model": "big-1", "effort": "high",
        "context": {"tokens": 4150, "window": 200_000},
        "todo": [{"title": "Find it", "status": "done"}]});
    let mut says = card.clone();
    says["secret"] = json!("x");
    says["steps"]
        .as_array_mut()
        .unwrap()
        .push(json!({"text": "Odd", "state": "odd"}));
    for (name, is, data, wanted) in [
        (
            "webcardfar",
            r#""state":"idle""#,
            says.clone(),
            card.clone(),
        ),
        (
            "webcardnap",
            r#""state":"idle","hibernated":true"#,
            says,
            card,
        ),
        ("webcardold", r#""state":"idle""#, json!({}), json!({})),
    ] {
        let scratch = Scratch::new(name);
        let does = format!(
            r#"*'"get_session_details"'*) printf '{{"type":"response","session":"s1","id":"%s","record":{{"type":"response","success":true,"data":%s}}}}\n' "$id" '{data}' ;;"#
        );
        let (_client, port, prefix) = host_over_ssh(&scratch, r#""closeUndo":true"#, is, &does);
        let port = (port, prefix.as_str());
        listed_idle(port, 1);
        let path = "/api/session-details?machine=ssh%3A%2F%2Fme%40old&session=s1";
        assert_eq!(http(port, "GET", path, None, None), (200, wanted), "{name}");
    }
}

/// What one runs on, spent and took comes when it is asked for, only what is
/// known, and what it did stays known once Gentle Shell drops it to save room.
#[test]
fn phone_access_says_what_a_subagent_spent_and_keeps_what_it_did() {
    let mut told = Told::new("websubsfigures");
    let worked = |status: &str, thread: Value, more: Value| {
        let mut one = subagent("w", "worker", status, 5, json!({"thread": thread}));
        one["summary"]
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        one
    };
    let update = |status: &str, cost: f64| {
        let line = json!({"schema": "gentle-shell.desktop-rpc/v1", "kind": "event", "seq": 1,
            "event": "agents_update", "data": {"agents": [{"id": "w", "agent": "worker",
                "status": status, "model": "lab/big-1", "thinking": "high", "lastStep": status,
                "turns": 3, "toolCalls": 7, "usage": {"total": 34_000, "cost": cost}}]}});
        json!({"type": "extension_ui_request", "id": "u", "method": "setWidget",
            "widgetKey": "gentle-desktop-rpc", "widgetLines": [line.to_string()]})
    };
    let tool = |path: &str, running: bool| {
        json!({"kind": "tool", "name": "read",
        "args": json!({"path": path}).to_string(), "running": running, "isError": false})
    };
    let about = |told: &Told| {
        let path = format!(
            "/api/session-details?machine=this&session={}&subagent=w",
            told.session
        );
        http((told.port, told.prefix.as_str()), "GET", &path, None, None).1["subagent"].clone()
    };
    told.emit(&[
        json!({"type": "agent_start"}),
        update("running", 0.0),
        subagents_say(json!([worked(
            "running",
            json!({"items": [tool("a.rs", false), tool("b.rs", true)]}),
            json!({"startedAt": 1000})
        )])),
    ]);
    told.listed(|session| session["subagents"]["shown"][0]["state"] == "running");
    let works = about(&told);
    assert_eq!(works["model"], "lab/big-1 · high");
    assert_eq!(
        (&works["tokens"], &works["turns"], &works["toolCalls"]),
        (&json!(34_000), &json!(3), &json!(7))
    );
    assert_eq!(works.get("cost"), None, "not known while it works");
    assert!(
        works["elapsed"].as_u64().is_some_and(|ms| ms > 1_000_000),
        "{works}"
    );
    told.emit(&[
        update("completed", 0.27),
        subagents_say(json!([worked(
            "completed",
            json!({"items": []}),
            json!({"startedAt": 1000, "endedAt": 26_000, "toolCalls": 7})
        )])),
    ]);
    told.listed(|session| session["subagents"]["shown"][0]["state"] == "finished");
    let done = about(&told);
    assert_eq!(
        (&done["cost"], &done["elapsed"]),
        (&json!(0.27), &json!(25_000))
    );
    assert_eq!(
        done["steps"],
        json!([{"text": "Read a.rs", "state": "done"}])
    );
    // It used tools nobody here heard of: that isn't nothing.
    told.does(json!({"type": "new_session"}));
    told.emit(&[
        json!({"type": "agent_start"}),
        subagents_say(json!([worked(
            "completed",
            json!({"items": []}),
            json!({"toolCalls": 7})
        )])),
    ]);
    told.listed(|session| session["subagents"].is_object());
    let unknown = about(&told);
    assert_eq!(
        (
            unknown.get("steps"),
            unknown.get("model"),
            unknown.get("tokens")
        ),
        (None, None, None)
    );
    assert_eq!(unknown["toolCalls"], 7);
}

/// A turn that ended in an error failed, with why, cut, until one ends well;
/// one the user stopped didn't, even while it was to be tried again.
#[test]
fn phone_access_says_a_turn_failed_until_one_ends_well() {
    let mut told = Told::new("webfailed");
    let turn = |stop: &str, error: &str, aborted: bool| {
        [
            json!({"type": "agent_start"}),
            json!({"type": "message_end", "message": {"role": "assistant", "content": [],
                "stopReason": stop, "errorMessage": error}}),
            json!({"type": "agent_settled", "aborted": aborted}),
        ]
    };
    let long = "9".repeat(1000);
    told.emit(&turn("error", &long, false));
    let failed = told.listed(|session| session["failed"].is_string());
    assert_eq!(failed["failed"], format!("{}…", "9".repeat(200)));
    assert_eq!(failed["center"]["state"], "failed");
    assert_eq!(failed["state"], "idle", "the notifications as ever");
    told.emit(&turn("stop", "", false));
    let good = told.listed(|session| session["failed"].is_null() && session["state"] == "idle");
    assert_eq!(good["center"]["state"], "idle");
    for (stop, aborted) in [("aborted", true), ("error", true)] {
        told.emit(&turn("error", "529 overloaded", false));
        told.listed(|session| session["failed"] == "529 overloaded");
        told.emit(&turn(stop, "529 overloaded", aborted));
        told.listed(|session| session["failed"].is_null() && session["state"] == "idle");
    }
}

/// What the agent said about the question a dialog shows comes when asked,
/// matched by its title, and never the answer tokens; not in the list.
#[test]
fn phone_access_gives_an_open_questions_context_when_asked() {
    let mut told = Told::new("webcontext");
    let asks = |call: &str, tool: &str, args: Value| {
        json!({"type": "tool_execution_start",
        "toolCallId": call, "toolName": tool, "args": args})
    };
    let dialog = |id: &str, title: &str| {
        json!({"type": "extension_ui_request", "id": id,
        "method": "select", "title": title, "options": ["QR", "SSH"]})
    };
    let questions = json!({"questions": [
        {"question": "Which step?", "header": "Docs", "options": [
            {"label": "QR", "description": "Fast"}, {"label": "SSH", "description": "d".repeat(1000)}],
         "context": {"happening": "Two versions", "risk": "r".repeat(1000), "done": " ", "other": "no"}},
        {"question": "Which system?", "header": "Test", "options": [{"label": "Mac", "description": "m"}]},
    ]});
    told.emit(&[
        json!({"type": "agent_start"}),
        asks("c1", "ask_user_question", questions),
        dialog("q1", "Docs: Which step?"),
    ]);
    let listed = told.listed(|session| session["question"]["id"] == "q1");
    assert!(!listed.to_string().contains("Two versions"), "{listed}");
    assert_eq!(
        told.details(),
        json!({"question": {"id": "q1", "number": 1, "of": 2,
            "descriptions": {"QR": "Fast", "SSH": format!("{}…", "d".repeat(300))},
            "context": {"happening": "Two versions", "risk": format!("{}…", "r".repeat(500))}}})
    );
    let done = |call: &str| {
        json!({"type": "tool_execution_end", "toolCallId": call,
        "result": {"content": [], "details": {}}})
    };
    let choice = json!({"question": "Same?", "options": [{"label": "QR", "description": "Fast", "value": "token-1"}]});
    let answer = |told: &Told, id: &str| {
        let body = json!({"machine": "this", "session": told.session, "id": id, "value": "QR"});
        let port = (told.port, told.prefix.as_str());
        assert_eq!(
            http(port, "POST", "/api/answer", None, Some(&body)),
            (200, json!({"ok": true}))
        );
    };
    answer(&told, "q1");
    told.emit(&[
        done("c1"),
        asks("c2", "ask_user_choice", choice.clone()),
        dialog("q2", "Same?"),
    ]);
    told.listed(|session| session["question"]["id"] == "q2");
    assert_eq!(
        told.details(),
        json!({"question": {"id": "q2", "number": 1, "of": 1, "descriptions": {"QR": "Fast"}}})
    );
    // Two with that title: neither is surely this one. Nor is an ended call's.
    told.emit(&[asks("c3", "ask_user_choice", choice)]);
    assert_eq!(told.details(), json!({}));
    answer(&told, "q2");
    told.emit(&[done("c2"), done("c3"), dialog("q3", "Same?")]);
    told.listed(|session| session["question"]["id"] == "q3");
    assert_eq!(told.details(), json!({}));
}

/// The login shell couldn't be read when the server first needed its PATH
/// (a busy machine), and `gentle-shell` is found without that PATH, as a
/// self-contained install is: a session started once the shell answers, from
/// the phone or the app, finds the Node only the login shell knows (#1424).
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only login retry")]
fn a_session_finds_node_once_the_login_shell_answers() {
    use std::os::unix::fs::PermissionsExt as _;
    let scratch = Scratch::new("webnode");
    let bin = scratch.0.join("mise");
    std::fs::create_dir_all(&bin).unwrap();
    let (node, shell) = (bin.join("node"), scratch.0.join("login-shell"));
    let busy = scratch.0.join("busy");
    std::fs::write(&busy, "").unwrap();
    std::fs::write(&node, "#!/bin/sh\n").unwrap();
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\n[ ! -e '{}' ] || exit 1\n\
             printf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}'\n",
            busy.display(),
            bin.display()
        ),
    )
    .unwrap();
    for script in [&node, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    // The agent's one message is the `node` it finds.
    std::fs::write(
        scratch.project().join("project/startup"),
        "message=$(command -v node || echo none)\n",
    )
    .unwrap();
    let (client, port, prefix) = phone_host(&scratch, &[], |start| {
        start
            .env("SHELL", &shell)
            .env("GENTLE_SHELL_SERVER_TEST_LOGIN_RETRY_SECS", "0");
    });
    // The page offers to start one only on a connected machine; until the hub
    // reaches its own server, that is refused as not reachable.
    let mut events = Events::open((port, prefix.as_str()), "/api/events");
    while events.next_of("machines")[0]["status"] != "connected" {}
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let project = project.to_str().unwrap();
    let from_phone = || {
        let body = json!({"machine": "this", "cwd": project});
        let (status, answer) = http(
            (port, prefix.as_str()),
            "POST",
            "/api/open",
            None,
            Some(&body),
        );
        assert_eq!(status, 200, "{answer}");
        answer["session"].as_str().expect("a session").to_string()
    };
    let node_of = |session: &str| {
        client.send(&relay::attach(session)).unwrap();
        next(&client, "snapshot")["messages"][0]["content"].clone()
    };
    let found = json!(node.to_str().unwrap());
    assert_ne!(node_of(&from_phone()), found, "the shell isn't read yet");

    std::fs::remove_file(&busy).unwrap();
    assert_eq!(node_of(&from_phone()), found, "from the phone");
    client
        .send(&relay::open_with(
            "app",
            project,
            &relay::Launch::default(),
            None,
        ))
        .unwrap();
    let session = next(&client, "opened")["session"].clone();
    assert_eq!(
        node_of(session.as_str().unwrap()),
        found,
        "from the app, the same"
    );
}

/// The new agent can't start: the phone is told why, not that it restarted.
/// Whoever followed the session gets the `detached` it always got.
#[test]
fn phone_access_says_when_the_restarted_agent_does_not_start() {
    let scratch = Scratch::new("webgone");
    let (client, port, prefix) = phone_host(&scratch, &[], |_| ());
    let port = (port, prefix.as_str());
    let (session, _) = open_attached(&scratch, &client);
    listed_idle(port, 0);
    std::fs::rename(scratch.0.join("gentle-shell"), scratch.0.join("moved")).unwrap();
    let body = json!({"machine": "this", "session": session});
    let (status, answer) = http(port, "POST", "/api/restart", None, Some(&body));
    assert_eq!(status, 200, "{answer}");
    let why = answer["error"].as_str().unwrap_or_default();
    assert!(
        why.starts_with("could not start the agent again: "),
        "{answer}"
    );
    let detached = next(&client, "detached");
    assert_eq!(detached["session"], session.as_str());
    assert_eq!(detached["reason"], "the session's agent restarted");
}

/// The phone's `/reload` of the one session, idle, of a machine reached over
/// ssh whose server's `hello` adds `says` and which runs `restarts`, a shell
/// command, when asked to restart it (its request in `$line`, its id in `$id`).
fn restart_over_ssh(scratch: &Scratch, says: &str, restarts: &str) -> (u16, Value) {
    let does = format!(r#"*'"type":"restart"'*) {restarts} ;;"#);
    let (_client, port, prefix) = host_over_ssh(scratch, says, r#""state":"idle""#, &does);
    let port = (port, prefix.as_str());
    listed_idle(port, 1);
    let body = json!({"machine": "ssh://me@old", "session": "s1"});
    http(port, "POST", "/api/restart", None, Some(&body))
}

/// A phone's host whose other machine, reached over ssh, has a server whose
/// `hello` adds `says`, lists the session `s1` with `is`, and `does` what a
/// shell `case` says of each other message.
fn host_over_ssh(scratch: &Scratch, says: &str, is: &str, does: &str) -> (Connection, u16, String) {
    let bin = scratch.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            r#"#!/bin/sh
while read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"hello"'*) printf '%s\n' '{{"type":"hello","version":1,{says}}}' ;;
    *'"type":"list"'*) printf '%s\n' '{{"type":"sessions","sessions":[{{"id":"s1","title":"Old","cwd":"/work",{is}}}]}}' ;;
    *'"type":"attach"'*) attached=yes; printf '%s\n' '{{"type":"snapshot","session":"s1","messages":[],"state":{{"sessionFile":"/s.jsonl"}},"questions":[]}}' ;;
    *'"type":"browse"'*) printf '{{"type":"folder","id":"%s","path":"/","entries":[]}}\n' "$id" ;;
    {does}
  esac
done
"#
        ),
    )
    .unwrap();
    // The login shell the server reads its search PATH from.
    let shell = bin.join("login-shell");
    let path = format!("{}:/usr/bin:/bin", bin.display());
    std::fs::write(
        &shell,
        format!("#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{path}'\n"),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for script in [&ssh, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let old = json!({"name": "old", "host": "me@old", "port": 22, "fingerprint": "ssh://me@old"});
    phone_host(scratch, &[old], |start| {
        start.env("PATH", &path).env("SHELL", &shell);
    })
}

/// A machine whose server lists the question but takes its answer only from
/// a client attached to the session, as before, still gets it.
#[test]
fn phone_access_answers_on_an_older_server_by_attaching() {
    let scratch = Scratch::new("webansold");
    let question = r#""state":"waiting","question":{"id":"q1","method":"confirm","title":"Go?"}"#;
    // Each connection has a process of its own: only the one that attached
    // may answer.
    let does = r#"*'"type":"answer"'*)
      if [ -n "$attached" ]; then printf '{"type":"resolved","session":"s1","id":"q1"}\n'
      else printf '{"type":"error","session":"s1","id":"q1","message":"this client is not attached to that session"}\n'; fi ;;"#;
    let (_client, port, prefix) = host_over_ssh(&scratch, r#""closeUndo":true"#, question, does);
    let port = (port, prefix.as_str());
    let mut events = Events::open(port, "/api/events");
    while events.next_of("machines")[1]["sessions"][0]["question"]["id"] != "q1" {}
    let body = json!({"machine": "ssh://me@old", "session": "s1", "id": "q1", "confirmed": true});
    assert_eq!(
        http(port, "POST", "/api/answer", None, Some(&body)),
        (200, json!({"ok": true}))
    );
}

/// Two sessions of a machine may ask under the same id: answered at once, each
/// phone hears of its own.
#[test]
fn phone_access_keeps_apart_the_answers_to_questions_of_the_same_id() {
    let scratch = Scratch::new("webansboth");
    let question = r#""state":"waiting","question":{"id":"q1","method":"confirm","title":"Go?"}"#;
    let both = format!(r#"{question}}},{{"id":"s2","title":"Other","cwd":"/work",{question}"#);
    // It says nothing until it has both.
    let does = r#"*'"type":"answer"'*)
      n=$((n+1))
      if [ $n = 2 ]; then
        printf '{"type":"resolved","session":"s1","id":"q1"}\n'
        printf '{"type":"error","session":"s2","id":"q1","message":"it expired"}\n'
      fi ;;"#;
    let (_client, port, prefix) = host_over_ssh(&scratch, r#""answerListed":true"#, &both, does);
    let port = (port, prefix.as_str());
    let mut events = Events::open(port, "/api/events");
    while events.next_of("machines")[1]["sessions"][1]["question"]["id"] != "q1" {}
    let answer = |session: &str| {
        let body =
            json!({"machine": "ssh://me@old", "session": session, "id": "q1", "confirmed": true});
        http(port, "POST", "/api/answer", None, Some(&body))
    };
    let (one, other) = std::thread::scope(|scope| {
        let one = scope.spawn(|| answer("s1"));
        let other = scope.spawn(|| answer("s2"));
        (one.join().unwrap(), other.join().unwrap())
    });
    assert_eq!(one, (200, json!({"ok": true})));
    assert_eq!(other, (200, json!({"error": "it expired"})));
}

/// A choice of model that waits for the session's work is told so once the
/// time to answer passes. A connection that is lost says nothing of it.
#[test]
fn phone_access_says_a_model_waits_only_when_the_time_passes() {
    let working = r#""state":"working","nextModel":"claude-code/opus""#;
    for (name, does, answer) in [
        (
            "weblost",
            r#"*'"type":"set_model"'*) exit ;;"#,
            (502, json!({"error": "the machine did not answer"})),
        ),
        (
            "webwaits",
            "",
            (
                200,
                json!({"type": "response", "command": "set_model", "success": true,
                    "data": {"waits": true}}),
            ),
        ),
    ] {
        let scratch = Scratch::new(name);
        let (_client, port, prefix) = host_over_ssh(&scratch, r#""closeUndo":true"#, working, does);
        let port = (port, prefix.as_str());
        let mut events = Events::open(port, "/api/events");
        while events.next_of("machines")[1]["sessions"][0]["nextModel"] != "claude-code/opus" {}
        let body = json!({"machine": "ssh://me@old", "session": "s1", "command":
            {"type": "set_model", "provider": "claude-code", "modelId": "opus"}});
        let said = http(port, "POST", "/api/command", None, Some(&body));
        assert_eq!(said, answer, "{name}");
    }
}

/// Another client closes the session just before its restart: that `detached`
/// is not the restart's, whose refusal is what the phone is told.
#[test]
fn phone_access_does_not_take_a_close_for_the_restart() {
    let scratch = Scratch::new("webclosed");
    assert_eq!(
        restart_over_ssh(
            &scratch,
            r#""restartIfIdle":true"#,
            r#"printf '{"type":"detached","session":"s1","reason":"closed"}\n{"type":"error","message":"there is no such session","session":"s1","id":"%s"}\n' "$id""#,
        ),
        (200, json!({"error": "there is no such session"}))
    );
}

/// More of the session's events than the phone keeps can hide why the new
/// agent did not start: that is not told as a success.
#[test]
fn phone_access_does_not_confirm_a_restart_whose_outcome_it_missed() {
    let scratch = Scratch::new("webmissed");
    assert_eq!(
        restart_over_ssh(
            &scratch,
            r#""restartIfIdle":true"#,
            r#"i=0; while [ $i -lt 300 ]; do printf '{"type":"event","session":"s1","record":{"type":"tick"}}\n'; i=$((i+1)); done
      printf '{"type":"detached","session":"s1","reason":"restarted","error":"no agent"}\n'"#,
        ),
        (
            502,
            json!({"error": "the machine did not confirm the restart; check the session before trying again"})
        )
    );
}

/// A machine whose server doesn't say it knows `ifIdle` would restart a
/// working session: it is never asked, and the phone is told to update it.
#[test]
fn phone_access_never_asks_an_older_server_to_restart() {
    let scratch = Scratch::new("webold");
    let log = scratch.0.join("restarts.log");
    assert_eq!(
        restart_over_ssh(
            &scratch,
            r#""closeUndo":true"#,
            &format!("echo \"$line\" >> '{}'", log.display()),
        ),
        (
            501,
            json!({"error": "that machine's server is too old to restart a session only while it is idle; update it"})
        )
    );
    assert!(!log.exists(), "it was asked to restart");
}

/// The next `hosting`, read.
fn hosting_of(connection: &Connection) -> relay::Hosting {
    relay::parse_hosting(&next(connection, "hosting")).unwrap()
}

/// Reachable from the tailnet, switched from this machine: on and off at
/// once, by the same owner-only policy as `--tailnet`, and kept across a
/// restart, on the port it listened on.
#[test]
fn the_tailnet_switch_listens_and_stops_at_once_and_is_kept_across_a_restart() {
    let scratch = Scratch::new("tswitch");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch
            .command("start")
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    let address = format!("tailscale://box.tail1234.ts.net:{port}");
    // Listening there, reached at that address.
    let listening = Some(relay::TailnetStatus {
        address: Some(address.clone()),
        error: None,
    });

    // Started with --tailnet: the switch says on.
    start(&[format!("--tailnet={port}")]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, listening);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());

    // Only this machine's own programs switch it.
    owner.send(&relay::tailnet(Some(false))).unwrap();
    assert!(
        next(&owner, "error")["message"]
            .as_str()
            .unwrap()
            .contains("only a client on this machine"),
    );

    // Off: nothing listens, and who came in that way is let go, promptly.
    let asked = std::time::Instant::now();
    local.send(&relay::tailnet(Some(false))).unwrap();
    assert_eq!(hosting_of(&local).tailnet, None);
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert!(
        dial_tailnet(port).is_err(),
        "the tailnet port still answers"
    );
    let gone = owner.incoming();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while gone.recv_blocking().is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "the tailnet client stayed"
        );
    }

    // On again, at once.
    local.send(&relay::tailnet(Some(true))).unwrap();
    assert_eq!(hosting_of(&local).tailnet, listening);
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());

    // A restart without --tailnet listens again, on the same port.
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(local);
    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, listening);
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());

    // Switched off, a restart stays off.
    local.send(&relay::tailnet(Some(false))).unwrap();
    hosting_of(&local);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(local);
    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, None);
    assert!(dial_tailnet(port).is_err());

    // A tagged machine refuses, saying why, as --tailnet does.
    tailnet_status(&scratch, json!(["tag:server"]));
    local.send(&relay::tailnet(Some(true))).unwrap();
    let tagged = hosting_of(&local).tailnet.expect("switched on");
    assert_eq!(tagged.address, None);
    let why = tagged.error.unwrap_or_default();
    assert!(why.contains("tagged in Tailscale"), "{why}");
    assert!(dial_tailnet(port).is_err());
}

/// `--tailnet=PORT` keeps its port: switched on later from this machine,
/// after a restart without it, the server listens there again.
#[test]
fn the_tailnet_port_given_at_start_is_the_one_switched_on_later() {
    let scratch = Scratch::new("tport");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch
            .command("start")
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    start(&[format!("--tailnet={port}")]);
    assert!(scratch.command("stop").output().unwrap().status.success());

    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    assert_eq!(hosting_of(&local).tailnet, None);
    local.send(&relay::tailnet(Some(true))).unwrap();
    let address = hosting_of(&local)
        .tailnet
        .and_then(|tailnet| tailnet.address);
    assert_eq!(
        address,
        Some(format!("tailscale://box.tail1234.ts.net:{port}"))
    );
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());
}

/// Switched on, but Tailscale isn't running yet when the server starts:
/// it says why, keeps trying in the background, and listens once
/// Tailscale runs, telling this machine's clients.
#[test]
fn a_switched_on_tailnet_listens_once_tailscale_runs_after_the_server_started() {
    let scratch = Scratch::new("tretry");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    tailnet_caller(&scratch, 7);
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch
            .command("start")
            .args(extra)
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    // Switched on, on this port.
    start(&[format!("--tailnet={port}")]);
    let local = scratch.client();
    local.send(&relay::tailnet(Some(true))).unwrap();
    hosting_of(&local);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(local);

    // Tailscale isn't up yet when the server starts.
    let stopped = json!({"BackendState": "Stopped", "Self": {}});
    std::fs::write(scratch.0.join("status.json"), stopped.to_string()).unwrap();
    start(&[]);
    let local = scratch.client();
    local.send(&relay::tailnet(None)).unwrap();
    let waiting = hosting_of(&local).tailnet.expect("switched on");
    assert_eq!(waiting.address, None);
    let why = waiting.error.unwrap_or_default();
    assert!(why.contains("tailscale up"), "{why}");
    assert!(dial_tailnet(port).is_err());

    // Tailscale comes up: the server listens without being asked again.
    tailnet_status(&scratch, json!(null));
    let address = format!("tailscale://box.tail1234.ts.net:{port}");
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let tailnet = hosting_of(&local).tailnet.expect("switched on");
        if tailnet.address.as_deref() == Some(address.as_str()) {
            assert_eq!(tailnet.error, None);
            break;
        }
        assert!(std::time::Instant::now() < deadline, "never listened");
    }
    assert!(dial_tailnet(port).unwrap().1.unwrap().is_some());
}

/// The machine list is written only by this machine's own programs or by
/// its owner over the tailnet: someone let in only by
/// `--tailnet-allow-identified` reads it but can't change it.
#[test]
fn only_the_owner_writes_the_machine_list_from_the_tailnet() {
    let scratch = Scratch::new("towner");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .arg("--tailnet-allow-identified")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let local = scratch.client();
    let studio = machine("studio", "ssh://me@studio");
    local
        .send(&relay::make_host(std::slice::from_ref(&studio)))
        .unwrap();
    assert!(machines_of(&local).host);

    tailnet_caller(&scratch, 8);
    let (stranger, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    stranger.send(&relay::machines()).unwrap();
    assert_eq!(
        machines_of(&stranger).machines,
        std::slice::from_ref(&studio)
    );
    for (message, what) in [
        (relay::make_host(&[]), "make this machine the host"),
        (relay::put_machines(&[]), "change the machine list"),
        (
            relay::step_down("ssh://me@vps"),
            "change which machine is the host",
        ),
        (relay::notify(), "change its notifications"),
        (relay::set_ntfy(None), "change its notifications"),
        (
            relay::notify_test(relay::NotifyChannel::Ntfy),
            "change its notifications",
        ),
    ] {
        stranger.send(&message).unwrap();
        assert_eq!(
            next(&stranger, "error")["message"],
            format!("only this machine's owner may {what}")
        );
    }
    local.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&local).machines, [studio]);

    // Its owner may.
    tailnet_caller(&scratch, 7);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    owner.send(&relay::put_machines(&[])).unwrap();
    assert!(machines_of(&owner).machines.is_empty());
    owner.send(&relay::notify()).unwrap();
    assert!(relay::parse_notify_status(&next(&owner, "notify")).is_some());
}

/// `exec` runs for the machine's owner over the tailnet, and someone let in
/// only by `--tailnet-allow-identified` is refused and runs nothing.
#[test]
fn exec_is_for_this_machines_owner_only_over_the_tailnet() {
    let scratch = Scratch::new("texec");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--tailnet={port}"))
        .arg("--tailnet-allow-identified")
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");

    tailnet_caller(&scratch, 8);
    let (stranger, greeted) = dial_tailnet(port).unwrap();
    assert!(greeted.unwrap().is_some());
    stranger
        .send(&exec("r1", &project, &["touch", "ran"], json!({})))
        .unwrap();
    assert_eq!(
        exec_answer(&stranger),
        json!({"type": "exec_error", "id": "r1",
            "error": "only this machine's owner may run commands on it"})
    );
    assert!(!project.join("ran").exists());
    // A terminal is a program run here: refused the same way.
    stranger
        .send(&json!({"type": "terminal_open", "id": "t1", "cwd": project, "rows": 24, "cols": 80}))
        .unwrap();
    assert_eq!(
        next(&stranger, "error"),
        json!({"type": "error", "id": "t1",
            "message": "only this machine's owner may run commands on it"})
    );
    stranger
        .send(&json!({"type": "terminal_list", "id": "t2"}))
        .unwrap();
    assert_eq!(
        next(&stranger, "error")["message"],
        "only this machine's owner may run commands on it"
    );

    tailnet_caller(&scratch, 7);
    let (owner, greeted) = dial_tailnet(port).unwrap();
    let greeted = greeted.unwrap().unwrap();
    assert_eq!(greeted["exec"], true);
    assert!(plain::supports_terminal_sessions(&greeted));
    owner
        .send(&exec("r2", &project, &["sh", "-c", "echo mine"], json!({})))
        .unwrap();
    assert_eq!(
        exec_answer(&owner),
        json!({"type": "exec_result", "id": "r2", "code": 0, "stdout": "mine\n",
            "stderr": "", "truncated": false})
    );
    // Nothing the stranger asked for opened.
    owner
        .send(&json!({"type": "terminal_list", "id": "t3"}))
        .unwrap();
    assert_eq!(
        next(&owner, "terminals"),
        json!({"type": "terminals", "id": "t3", "terminals": []})
    );
}

/// ntfy is kept owner-only, its token never comes back, and a test that
/// doesn't go says why.
#[test]
fn ntfy_is_set_kept_owner_only_and_a_test_says_why_it_did_not_go() {
    let scratch = Scratch::new("ntfy");
    let local = scratch.client();
    local.send(&relay::notify()).unwrap();
    assert_eq!(
        relay::parse_notify_status(&next(&local, "notify")),
        Some(relay::NotifyStatus::default())
    );

    // Nothing listens there: the test fails, and says so.
    let url = format!("https://127.0.0.1:{}/gentle-x1", free_port());
    let ntfy = relay::NtfySetting {
        url: url.clone(),
        token: Some(Some("tk_secret".into())),
    };
    local.send(&relay::set_ntfy(Some(&ntfy))).unwrap();
    let told = next(&local, "notify");
    assert!(!told.to_string().contains("tk_secret"), "{told}");
    assert_eq!(
        relay::parse_notify_status(&told),
        Some(relay::NotifyStatus {
            ntfy: Some(relay::NtfyStatus {
                url,
                token_set: true
            }),
            push_phones: 0,
        })
    );
    let kept = scratch.0.join("state/notify.json");
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    local
        .send(&relay::notify_test(relay::NotifyChannel::Ntfy))
        .unwrap();
    let (channel, outcome) = relay::parse_notify_tested(&next(&local, "notify_tested")).unwrap();
    assert_eq!(channel, relay::NotifyChannel::Ntfy);
    let why = outcome.unwrap_err();
    assert!(why.starts_with("could not reach ntfy"), "{why}");

    // No phone subscribed: a Web Push test says so.
    local
        .send(&relay::notify_test(relay::NotifyChannel::Push))
        .unwrap();
    let (_, outcome) = relay::parse_notify_tested(&next(&local, "notify_tested")).unwrap();
    assert!(outcome.unwrap_err().starts_with("no phone is subscribed"));

    // Off.
    local.send(&relay::set_ntfy(None)).unwrap();
    assert_eq!(
        relay::parse_notify_status(&next(&local, "notify")),
        Some(relay::NotifyStatus::default())
    );
}

fn machine(name: &str, fingerprint: &str) -> Value {
    json!({"name": name, "host": name, "port": 22, "fingerprint": fingerprint})
}

/// The next `machines`, read.
fn machines_of(connection: &Connection) -> relay::MachineList {
    relay::parse_machine_list(&next(connection, "machines")).unwrap()
}

/// Make host: the server keeps the machine list, owner only, across a
/// restart, and every client hears it; once another machine is the host it
/// says where the host moved.
#[test]
fn the_host_keeps_the_machine_list_and_says_where_the_host_moved() {
    let scratch = Scratch::new("hostrole");
    let (first, hello) = scratch.client_greeted();
    assert_eq!(plain::server_os(&hello), Some(std::env::consts::OS));
    assert!(!plain::is_host(&hello));
    first.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&first), relay::MachineList::default());
    let studio = machine("studio", "ssh://me@studio");
    first
        .send(&relay::put_machines(std::slice::from_ref(&studio)))
        .unwrap();
    assert_eq!(
        next(&first, "error")["message"],
        "this machine isn't the host"
    );

    // Made host: it keeps the list, and every client hears it.
    let other = scratch.client();
    first
        .send(&relay::make_host(std::slice::from_ref(&studio)))
        .unwrap();
    let host = relay::MachineList {
        host: true,
        moved: None,
        machines: vec![studio.clone()],
    };
    assert_eq!(machines_of(&first), host);
    assert_eq!(machines_of(&other), host);
    let file = scratch.0.join("state/machines.json");
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // Read and replaced on the host.
    let vps = machine("vps", "tailscale://vps:47471");
    first
        .send(&relay::put_machines(&[studio.clone(), vps.clone()]))
        .unwrap();
    assert_eq!(machines_of(&other).machines, [studio.clone(), vps.clone()]);
    other.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&other).machines, [studio.clone(), vps.clone()]);

    // Kept across a restart, and said in hello.
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop((first, other));
    let (client, hello) = scratch.client_greeted();
    assert!(plain::is_host(&hello));
    client.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&client).machines, [studio.clone(), vps.clone()]);

    // Stepped down: it forgets the list and says where the host moved.
    client
        .send(&relay::step_down("tailscale://vps:47471"))
        .unwrap();
    let moved = relay::MachineList {
        host: false,
        moved: Some("tailscale://vps:47471".into()),
        machines: Vec::new(),
    };
    assert_eq!(machines_of(&client), moved);
    let (late, hello) = scratch.client_greeted();
    assert!(!plain::is_host(&hello));
    assert_eq!(hello["hostMoved"], "tailscale://vps:47471");
    late.send(&relay::machines()).unwrap();
    assert_eq!(machines_of(&late), moved);
    late.send(&relay::put_machines(&[])).unwrap();
    assert_eq!(
        next(&late, "error")["message"],
        "this machine isn't the host; the host is tailscale://vps:47471"
    );

    // Made host again, it is the host and moved nowhere.
    late.send(&relay::make_host(&[vps])).unwrap();
    let again = machines_of(&late);
    assert!(again.host);
    assert_eq!(again.moved, None);
}

/// The next `sessions` whose first entry is in `state`.
fn listed_as(connection: &Connection, state: &str) -> Value {
    loop {
        let listed = next(connection, "sessions");
        if listed["sessions"][0]["state"] == state {
            return listed["sessions"][0].clone();
        }
    }
}

/// The first state the list gives that is not `state`.
fn listed_after(connection: &Connection, state: &str) -> String {
    loop {
        let listed = next(connection, "sessions");
        match listed["sessions"][0]["state"].as_str() {
            Some(now) if now != state => return now.to_string(),
            _ => {}
        }
    }
}

#[test]
fn the_list_says_what_each_agent_does_and_keeps_one_that_failed() {
    let scratch = Scratch::new("state");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let started = listed_as(&client, "idle");
    assert!(started["since"].as_u64().is_some());
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    let send =
        |id: &str, command: Value| client.send(&relay::request(&session, id, command)).unwrap();

    send("1", json!({"type": "run"}));
    let working = listed_as(&client, "working");
    send("2", json!({"type": "ask", "tag": "q1"}));
    let waiting = listed_as(&client, "waiting");
    assert!(waiting["since"].as_u64() >= working["since"].as_u64());
    // Answered, the run goes on.
    let answer = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Confirmed(true));
    client.send(&answer).unwrap();
    listed_as(&client, "working");
    send("3", json!({"type": "settle"}));
    listed_as(&client, "idle");

    // An agent that fails stays listed, with why, and can't be attached.
    send("4", json!({"type": "crash"}));
    let failed = listed_as(&client, "error");
    assert_eq!(failed["id"], session.as_str());
    assert_eq!(failed["error"], "the agent exited with code 3");
    let second = scratch.client();
    second.send(&relay::attach(&session)).unwrap();
    let refused = next(&second, "error");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .starts_with("that session's agent stopped"),
        "{refused}"
    );
    // Closing it only unlists it.
    second.send(&relay::close(&session)).unwrap();
    loop {
        let listed = next(&second, "sessions");
        if listed["sessions"].as_array().unwrap().is_empty() {
            break;
        }
    }
}

#[test]
fn a_stopped_agent_explains_its_exit_and_stderr_to_an_owner() {
    let scratch = Scratch::new("stop-details");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(
            &session,
            "1",
            json!({"type": "crash-with-stderr"}),
        ))
        .unwrap();

    // The attached client is detached with the exit code and the last stderr
    // lines; the reason text is unchanged.
    let (mut failed, mut detached) = (None, None);
    while failed.is_none() || detached.is_none() {
        let message = plain::first_message(&client, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("crash not seen: {failed:?}, {detached:?}"));
        match message["type"].as_str() {
            Some("sessions") if message["sessions"][0]["state"] == "error" => {
                failed = Some(message["sessions"][0].clone());
            }
            Some("detached") if message["session"] == session.as_str() => {
                detached = Some(message);
            }
            _ => {}
        }
    }
    assert_eq!(failed.unwrap()["error"], "the agent exited with code 3");
    let detached = detached.unwrap();
    assert_eq!(detached["reason"], "the session's agent stopped");
    assert_eq!(detached["exitCode"], 3);
    assert_eq!(
        detached["stderr"],
        json!(["first stderr line", "second stderr line"])
    );

    // An owner at the local endpoint is refused the attach with the same
    // details and the existing message text.
    let owner = scratch.client();
    owner.send(&relay::attach(&session)).unwrap();
    let refused = next(&owner, "error");
    assert_eq!(
        refused["message"],
        "that session's agent stopped: the agent exited with code 3"
    );
    assert_eq!(refused["exitCode"], 3);
    assert_eq!(
        refused["stderr"],
        json!(["first stderr line", "second stderr line"])
    );
}

#[test]
fn a_restarted_or_woken_agent_does_not_leak_its_previous_stderr() {
    // Restarted after a noisy crash: the new run starts with no old lines.
    let scratch = Scratch::new("stop-restart");
    let cwd = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", cwd.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(
            &session,
            "1",
            json!({"type": "crash-with-stderr"}),
        ))
        .unwrap();
    listed_as(&client, "error");
    client
        .send(&relay::restart(&session, cwd.to_str().unwrap(), None, None))
        .unwrap();
    listed_as(&client, "idle");
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(&session, "2", json!({"type": "crash"})))
        .unwrap();
    listed_as(&client, "error");
    let owner = scratch.client();
    owner.send(&relay::attach(&session)).unwrap();
    let refused = next(&owner, "error");
    assert_eq!(refused["exitCode"], 3);
    assert!(refused.get("stderr").is_none(), "{refused}");

    // Woken after writing stderr: the new run does not inherit those lines.
    let scratch = Scratch::new("stop-wake");
    let cwd = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o2", cwd.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(&session, "3", json!({"type": "warn"})))
        .unwrap();
    next(&client, "response");
    quiet();
    hibernated(&client, &session);
    client
        .send(&relay::request(&session, "4", json!({"type": "other"})))
        .unwrap();
    next(&client, "response");
    client
        .send(&relay::request(&session, "5", json!({"type": "crash"})))
        .unwrap();
    listed_as(&client, "error");
    let owner = scratch.client();
    owner.send(&relay::attach(&session)).unwrap();
    let refused = next(&owner, "error");
    assert_eq!(refused["exitCode"], 3);
    assert!(refused.get("stderr").is_none(), "{refused}");
}

/// The next `sessions`, its first entry once it matches `holds`.
fn listed_where(connection: &Connection, holds: impl Fn(&Value) -> bool) -> Value {
    loop {
        let listed = next(connection, "sessions");
        if holds(&listed) {
            return listed;
        }
    }
}

#[test]
fn a_session_closed_with_undo_runs_hidden_until_attached_again_or_its_time_ends() {
    let scratch = Scratch::new("undo");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let saved = scratch.0.join("state").join("sessions.json");

    // Closed with an undo window: its agent keeps running, listed as
    // closed (out of every sidebar), and no longer saved for a restart.
    // A long window: the attach below lands within it however slow the
    // machine.
    client.send(&relay::close_undoable(&session, 60)).unwrap();
    let hidden = listed_where(&client, |l| l["sessions"][0]["closed"] == true);
    assert_eq!(hidden["sessions"][0]["id"], session.as_str());
    assert_eq!(hidden["sessions"][0]["state"], "idle");
    assert!(
        !std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains(&session)
    );

    // Attached again within the window: the same agent, the close undone.
    // The list and the snapshot come from threads of their own.
    client.send(&relay::attach(&session)).unwrap();
    let (mut snapshot, mut listed) = (None, None);
    while snapshot.is_none() || listed.is_none() {
        let message = plain::first_message(&client, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("attached: {snapshot:?}, listed: {listed:?}"));
        match message["type"].as_str() {
            Some("snapshot") => snapshot = Some(message),
            Some("sessions") if message["sessions"][0].get("closed").is_none() => {
                listed = Some(message);
            }
            _ => {}
        }
    }
    assert_eq!(snapshot.unwrap()["messages"][0]["content"], "hello");
    assert_eq!(listed.unwrap()["sessions"][0]["id"], session.as_str());
    assert!(std::fs::read_to_string(&saved).unwrap().contains(&session));

    // Closed again and left alone: once the window ends its agent stops.
    client.send(&relay::detach(&session)).unwrap();
    next(&client, "detached");
    client.send(&relay::close_undoable(&session, 1)).unwrap();
    listed_where(&client, |l| l["sessions"][0]["closed"] == true);
    listed_where(&client, |l| l["sessions"] == json!([]));
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "there is no such session"
    );

    // A window longer than the server keeps closed sessions is refused.
    client
        .send(&relay::open("o2", project.to_str().unwrap()))
        .unwrap();
    let other = next(&client, "opened")["session"].clone();
    client
        .send(&json!({"type": "close", "session": other, "undo": 601}))
        .unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "undo must be a whole number of seconds from 1 to 600"
    );
}

#[test]
fn an_attach_or_a_restart_within_the_undo_window_keeps_the_agent_past_its_end() {
    let scratch = Scratch::new("kept");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let cwd = project.to_str().unwrap();
    let client = scratch.client();
    let open = |id: &str| {
        client.send(&relay::open(id, cwd)).unwrap();
        next(&client, "opened")["session"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (attached, restarted) = (open("o1"), open("o2"));
    // Each undo goes right behind its close: the server reads them one
    // after the other, well within the window, whatever the test's pace.
    client.send(&relay::close_undoable(&attached, 2)).unwrap();
    client.send(&relay::attach(&attached)).unwrap();
    client.send(&relay::close_undoable(&restarted, 2)).unwrap();
    client
        .send(&relay::restart(&restarted, cwd, None, None))
        .unwrap();
    next(&client, "snapshot");
    // Past the first window's end: neither agent was stopped by it.
    std::thread::sleep(Duration::from_millis(2_500));
    // The lists announced so far, out of the way.
    while client.incoming().try_recv().is_ok() {}
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 2, "{listed}");
    assert!(
        sessions.iter().all(|s| s.get("closed").is_none()),
        "{listed}"
    );
    // Both saved again for the server's next run.
    let saved = std::fs::read_to_string(scratch.0.join("state").join("sessions.json")).unwrap();
    assert!(
        saved.contains(&attached) && saved.contains(&restarted),
        "{saved}"
    );
    client.send(&relay::attach(&restarted)).unwrap();
    next(&client, "snapshot");
    for (id, session) in [("a", &attached), ("r", &restarted)] {
        client
            .send(&relay::request(session, id, json!({"type": "get_state"})))
            .unwrap();
        let response = next(&client, "response");
        assert_eq!(response["id"], id);
        assert_eq!(response["record"]["success"], true);
    }
}

/// A close with undo from one client while another follows the session
/// only lets go of the closing client: the agent keeps running, listed,
/// for the other, past the window.
#[test]
fn a_close_with_undo_while_another_client_follows_only_detaches_the_closing_one() {
    let scratch = Scratch::new("shared");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let (closing, other) = (scratch.client(), scratch.client());
    closing
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&closing, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    for client in [&closing, &other] {
        client.send(&relay::attach(&session)).unwrap();
        next(client, "snapshot");
    }

    closing.send(&relay::close_undoable(&session, 1)).unwrap();
    // Past the window: the agent still runs, listed and not closed.
    std::thread::sleep(Duration::from_millis(1_500));
    while other.incoming().try_recv().is_ok() {}
    other.send(&json!({"type": "list"})).unwrap();
    let listed = next(&other, "sessions");
    assert_eq!(listed["sessions"][0]["id"], session.as_str(), "{listed}");
    assert!(listed["sessions"][0].get("closed").is_none(), "{listed}");
    other
        .send(&relay::request(&session, "s", json!({"type": "get_state"})))
        .unwrap();
    assert_eq!(next(&other, "response")["record"]["success"], true);
    // The closing client was let go of.
    assert_eq!(next(&closing, "detached")["session"], session.as_str());
}

#[test]
fn a_restarted_server_brings_its_sessions_back_with_their_ids_and_conversations() {
    let scratch = Scratch::new("restore");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let gone = scratch.project().join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    let client = scratch.client();
    let open = |id: &str, folder: &Path| {
        client
            .send(&relay::open(id, folder.to_str().unwrap()))
            .unwrap();
        next(&client, "opened")["session"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let session = open("o1", &project);
    open("o2", &gone);
    assert_eq!(session.len(), 16, "{session}");
    // Its conversation file is saved once the agent names it.
    let saved = scratch.0.join("state").join("sessions.json");
    let conversation = project.join("conversation.jsonl");
    for _ in 0..200 {
        let text = std::fs::read_to_string(&saved).unwrap_or_default();
        if text.matches("conversation.jsonl").count() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);
    std::fs::remove_dir_all(&gone).unwrap();

    // Started again: the same id, its conversation resumed, said to be
    // restored until it runs; the one whose folder is gone is dropped.
    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    let entries = listed["sessions"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{listed}");
    assert_eq!(entries[0]["id"], session.as_str());
    assert_eq!(entries[0]["title"], "project");
    assert_eq!(entries[0]["restored"], true);
    client.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&client, "snapshot");
    assert_eq!(
        snapshot["messages"][0]["content"],
        format!("resumed {}", conversation.display())
    );
    client
        .send(&relay::request(&session, "1", json!({"type": "run"})))
        .unwrap();
    let working = listed_as(&client, "working");
    assert_eq!(working.get("restored"), None);

    // A new session never gets an id used before.
    client
        .send(&relay::open("o3", project.to_str().unwrap()))
        .unwrap();
    let fresh = next(&client, "opened")["session"].clone();
    assert_ne!(fresh, session.as_str());
}

#[test]
fn a_local_client_chooses_how_an_agent_starts_and_restarts_it_under_the_same_id() {
    let scratch = Scratch::new("launch");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    let prompt = scratch.0.join("instructions.md");
    let launch = relay::Launch {
        env: vec![("GENTLE_UI_MODE".into(), "chosen".into())],
        system_prompt: Some(prompt.to_string_lossy().into_owned()),
        ..relay::Launch::default()
    };
    client
        .send(&relay::open_with(
            "o1",
            project.to_str().unwrap(),
            &launch,
            None,
        ))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    // The server's own gentle-shell, with the tab's variable and the app's
    // instructions.
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        format!("chosen prompt={}", prompt.display())
    );

    // A server has no window: Agent UI events reach the agent.
    let event = json!({"type": "prompt", "message": "/gentle-ui:event {}"});
    client.send(&relay::request(&session, "e1", event)).unwrap();
    assert_eq!(next(&client, "response")["record"]["success"], true);

    // Started again, the same way, resuming its conversation: the client is
    // told, attaches again and gets the new agent.
    let conversation = project.join("conversation.jsonl");
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            conversation.to_str(),
        ))
        .unwrap();
    assert_eq!(
        next(&client, "detached")["reason"],
        "the session's agent restarted"
    );
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        format!("resumed {}", conversation.display())
    );
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["sessions"][0]["id"], session.as_str());
    assert_eq!(listed["sessions"][0]["state"], "idle");
    // The launch is saved, for a restart of the server.
    let saved = std::fs::read_to_string(scratch.0.join("state").join("sessions.json")).unwrap();
    assert!(saved.contains("GENTLE_UI_MODE"), "{saved}");
}

#[test]
fn an_agent_ui_outcome_reaches_only_the_client_whose_event_it_answers() {
    let scratch = Scratch::new("uievent");
    let project = scratch.project().join("project");
    let sender = scratch.client();
    sender
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&sender, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    sender.send(&relay::attach(&session)).unwrap();
    next(&sender, "snapshot");
    let other = scratch.client();
    other.send(&relay::attach(&session)).unwrap();
    next(&other, "snapshot");

    let event =
        json!({"type": "prompt", "message": "/gentle-ui:event {\"id\":\"s\",\"version\":1}"});
    sender.send(&relay::request(&session, "e1", event)).unwrap();
    let outcome = next(&sender, "event");
    assert_eq!(outcome["record"]["widgetKey"], "gentle-ui.outcome");
    let line: Value =
        serde_json::from_str(outcome["record"]["widgetLines"][0].as_str().unwrap()).unwrap();
    assert_eq!(line, json!({"id": "s", "ok": true}));

    // The other client gets its own answer, and never the outcome before.
    other
        .send(&relay::request(&session, "p1", json!({"type": "ping"})))
        .unwrap();
    loop {
        let message = plain::first_message(&other, Duration::from_secs(10)).expect("no answer");
        assert_ne!(message["type"], "event", "{message}");
        if message["type"] == "response" {
            break;
        }
    }
}

#[test]
fn a_bridge_ends_when_its_client_goes_while_attached_to_a_quiet_agent() {
    let scratch = Scratch::new("bridge");
    let project = scratch.project().join("project");
    let first = scratch.client();
    first
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&first, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();

    // A Desktop that crashed: its bridge's input ends while it follows an
    // agent that says nothing more.
    let mut bridge = scratch
        .command("stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::{BufRead as _, Write as _};
        let mut input = bridge.stdin.take().unwrap();
        let mut output = std::io::BufReader::new(bridge.stdout.take().unwrap());
        writeln!(input, "{}", plain::hello()).unwrap();
        writeln!(input, "{}", relay::attach(&session)).unwrap();
        let mut line = String::new();
        while !line.contains("\"snapshot\"") {
            line.clear();
            assert!(output.read_line(&mut line).unwrap() > 0, "no snapshot");
        }
        drop(input);
        // Read on, so the bridge never waits on a full pipe.
        std::thread::spawn(move || while output.read_line(&mut line).is_ok_and(|n| n > 0) {});
    }
    let mut ended = None;
    for _ in 0..100 {
        ended = bridge.try_wait().unwrap();
        if ended.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if ended.is_none() {
        let _ = bridge.kill();
    }
    assert!(ended.is_some(), "the bridge outlived its client");
}

/// A loopback port nothing listens on, from 20000-29999 (no system hands
/// those out for port 0), so a parallel test can't take it first; each
/// call starts further on, so two tests of this run get different ones.
fn free_port() -> u16 {
    static CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let start = ((std::process::id() + call * 101) % 10_000) as u16;
    (0..10_000)
        .map(|step| 20_000 + (start + step * 7) % 10_000)
        .find(|port| !in_use(*port) && std::net::TcpStream::connect(("127.0.0.1", *port)).is_err())
        .expect("a free port")
}

/// Whether Linux has `port` taken. A container can listen on it and still
/// refuse a connection from loopback. Only reads: a listener opened to try the
/// port could live on in a child that another test is forking.
fn in_use(port: u16) -> bool {
    let end = format!(":{port:04X}");
    ["/proc/net/tcp", "/proc/net/tcp6"].iter().any(|table| {
        std::fs::read_to_string(table).is_ok_and(|table| {
            let mut local = table
                .lines()
                .filter_map(|line| line.split_whitespace().nth(1));
            local.any(|address| address.ends_with(&end))
        })
    })
}

/// Pair `identity` with `link` on its own thread: the code the device shows
/// comes on the first receiver, the outcome on the second.
fn pairing_in_background(
    link: &pi_rpc::remote::PairingLink,
    name: &str,
    identity: &pi_rpc::remote::Identity,
) -> (
    std::sync::mpsc::Receiver<String>,
    std::sync::mpsc::Receiver<anyhow::Result<(Connection, Value)>>,
) {
    let (shown, code) = std::sync::mpsc::channel();
    let (done, outcome) = std::sync::mpsc::channel();
    let (link, name, identity) = (link.clone(), name.to_string(), identity.clone());
    std::thread::spawn(move || {
        let paired = pi_rpc::remote::pair(&link, &name, &identity, move |code| {
            let _ = shown.send(code.to_string());
        });
        let _ = done.send(paired);
    });
    (code, outcome)
}

/// The device asking to pair, as the next `hosting` naming one says.
fn asked(client: &Connection) -> pi_rpc::remote::PairingRequest {
    loop {
        if let Some(request) = relay::parse_hosting(&next(client, "hosting"))
            .unwrap()
            .request
        {
            return request;
        }
    }
}

/// Revoking a paired device stops the program it runs here, with what that
/// started: its connection closes, as when it leaves.
#[test]
fn a_revoked_devices_exec_is_stopped_with_what_it_started() {
    use pi_rpc::remote::{Identity, PairingLink};

    let scratch = Scratch::new("execrevoke");
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    next(&client, "hosting");
    client.send(&relay::pair("p1", "localhost")).unwrap();
    let link = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("phone")).unwrap();
    let (_shown, phone) = pairing_in_background(&link, "Phone", &identity);
    let request = asked(&client);
    client.send(&relay::confirm(&request.key)).unwrap();
    let (phone, _) = phone
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    phone
        .send(&exec(
            "r1",
            &project,
            &[
                "sh",
                "-c",
                "sleep 30 & echo $! > child.pid; echo $$ > sh.pid; wait",
            ],
            json!({"timeoutMs": 60_000}),
        ))
        .unwrap();
    appears(&project.join("child.pid"));
    appears(&project.join("sh.pid"));
    client.send(&relay::revoke(&identity.public_key())).unwrap();
    stopped_soon(&project.join("sh.pid"));
    stopped_soon(&project.join("child.pid"));
    drop(phone);
}

#[test]
fn a_device_pairs_with_the_server_and_only_this_machine_manages_pairing() {
    use pi_rpc::remote::{Identity, PairingLink};

    let scratch = Scratch::new("pairing");
    let client = scratch.client();
    let setting = relay::HostSetting {
        enabled: true,
        address: "127.0.0.1".parse().unwrap(),
        port: free_port(),
    };
    client.send(&relay::host(Some(&setting))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.error, None);
    assert_eq!(hosting.listening.map(|a| a.port()), Some(setting.port));

    client.send(&relay::pair("p1", "localhost")).unwrap();
    let pairing = next(&client, "pairing");
    assert_eq!(pairing["id"], "p1");
    let link = PairingLink::parse(pairing["link"].as_str().unwrap()).unwrap();
    let identity = Identity::load_or_create(&scratch.0.join("phone")).unwrap();
    let (shown, phone) = pairing_in_background(&link, "Phone", &identity);

    // This machine is asked about the device, with the code the device
    // shows, and confirms it.
    let request = asked(&client);
    let code = shown.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        request,
        pi_rpc::remote::PairingRequest {
            name: "Phone".into(),
            key: identity.public_key(),
            code,
        }
    );
    client
        .send(&relay::confirm(&identity.public_key()))
        .unwrap();
    let (phone, hello) = phone
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    // Its hello says what the server does, as every other client's does;
    // not the machine list's role, which a paired device may not read.
    let paired_hello = json!({"type": "hello", "version": 1,
        "server": env!("CARGO_PKG_VERSION"), "closeUndo": true, "exec": true,
        "answerListed": true, "engram": true, "files": true, "login": true, "theme": true,
        "holdsAsleep": true, "agents": true,
        "terminalSessions": true, "intercom": true, "os": std::env::consts::OS});
    assert_eq!(hello, paired_hello);
    assert!(plain::runs_exec(&hello));
    assert!(plain::runs_login(&hello));
    assert!(plain::runs_engram(&hello));
    assert!(plain::runs_files(&hello));
    assert!(plain::supports_terminal_sessions(&hello));
    assert!(plain::closes_with_undo(&hello));
    // Told the new device, and no longer asked about it, in either order.
    let (mut devices, mut answered) = (Vec::new(), false);
    while devices.is_empty() || !answered {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("news");
        match message["type"].as_str() {
            Some("devices") => devices = relay::parse_devices(&message),
            Some("hosting") => answered = relay::parse_hosting(&message).unwrap().request.is_none(),
            _ => {}
        }
    }
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].name, "Phone");
    assert_eq!(devices[0].key, identity.public_key());

    // The device drives sessions like any client, but can't pair others,
    // change the host, or stop the server.
    phone.send(&json!({"type": "list"})).unwrap();
    next(&phone, "sessions");
    // Paired by the owner, it runs commands as the owner does.
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    phone
        .send(&exec(
            "x1",
            &project,
            &["sh", "-c", "echo paired"],
            json!({}),
        ))
        .unwrap();
    assert_eq!(
        exec_answer(&phone),
        json!({"type": "exec_result", "id": "x1", "code": 0, "stdout": "paired\n",
            "stderr": "", "truncated": false})
    );
    // And opens a terminal there, in the folder it names.
    phone
        .send(&json!({"type": "terminal_open", "id": "t1", "cwd": project, "rows": 24, "cols": 80}))
        .unwrap();
    let terminal = next(&phone, "terminal_opened")["terminal"]
        .as_str()
        .unwrap()
        .to_string();
    phone
        .send(&json!({"type": "terminal_list", "id": "t2"}))
        .unwrap();
    assert_eq!(
        next(&phone, "terminals"),
        json!({"type": "terminals", "id": "t2",
            "terminals": [{"terminal": terminal, "cwd": project}]})
    );
    phone
        .send(&json!({"type": "terminal_close", "id": "t3", "terminal": terminal}))
        .unwrap();
    next(&phone, "terminal_closed");
    // And it closes with undo as its hello says: the agent runs on hidden,
    // and attaching again undoes the close.
    phone
        .send(&relay::open("po", project.to_str().unwrap()))
        .unwrap();
    let session = next(&phone, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    phone.send(&relay::close_undoable(&session, 60)).unwrap();
    let hidden = listed_where(&phone, |l| l["sessions"][0]["closed"] == true);
    assert_eq!(hidden["sessions"][0]["id"], session.as_str());
    phone.send(&relay::attach(&session)).unwrap();
    let (mut snapshot, mut shown) = (false, false);
    while !(snapshot && shown) {
        let message = plain::first_message(&phone, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("attached: {snapshot}, listed: {shown}"));
        match message["type"].as_str() {
            Some("snapshot") => snapshot = true,
            Some("sessions") => {
                let listed = &message["sessions"][0];
                shown |= listed["id"] == session.as_str() && listed.get("closed").is_none();
            }
            _ => {}
        }
    }
    phone.send(&relay::close(&session)).unwrap();
    listed_where(&phone, |l| l["sessions"] == json!([]));
    for message in [
        relay::pair("p2", "localhost"),
        relay::host(None),
        json!({"type": "devices"}),
        relay::revoke(&devices[0].key),
        relay::confirm(&devices[0].key),
        relay::deny(&devices[0].key),
    ] {
        phone.send(&message).unwrap();
        let error = next(&phone, "error");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains("only a client on this machine"),
            "{error}"
        );
    }
    phone.send(&json!({"type": "stop_server"})).unwrap();
    phone.send(&json!({"type": "list"})).unwrap();
    next(&phone, "sessions");
    // Nor make a machine the host, or read or change its machine list.
    for message in [
        relay::make_host(&[]),
        relay::machines(),
        relay::put_machines(&[]),
        relay::step_down("ssh://me@vps"),
    ] {
        phone.send(&message).unwrap();
        let error = next(&phone, "error");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .starts_with("a paired device may not"),
            "{error}"
        );
    }
    client.send(&relay::machines()).unwrap();
    assert!(!machines_of(&client).host);

    // The same setting again (the app sends it whenever it connects): the
    // device stays connected, and a code minted before can't pair.
    client.send(&relay::pair("p3", "localhost")).unwrap();
    let shown = next(&client, "pairing");
    let shown = PairingLink::parse(shown["link"].as_str().unwrap()).unwrap();
    client.send(&relay::host(Some(&setting))).unwrap();
    next(&client, "hosting");
    phone.send(&json!({"type": "list"})).unwrap();
    next(&phone, "sessions");
    let late = Identity::load_or_create(&scratch.0.join("late")).unwrap();
    assert!(pi_rpc::remote::pair(&shown, "Late", &late, |_| {}).is_err());

    // A device this machine denies is refused and not listed; confirming
    // one nobody asked for says so.
    client.send(&relay::pair("p4", "localhost")).unwrap();
    let fresh = PairingLink::parse(next(&client, "pairing")["link"].as_str().unwrap()).unwrap();
    let (_, stranger) = pairing_in_background(&fresh, "Stranger", &late);
    let request = asked(&client);
    client.send(&relay::deny(&request.key)).unwrap();
    let refused = stranger.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(
        format!("{:#}", refused.err().unwrap()).contains("declined"),
        "the denied device paired"
    );
    client.send(&relay::confirm(&request.key)).unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "no device is asking to pair with that key"
    );
    client.send(&json!({"type": "devices"})).unwrap();
    assert_eq!(relay::parse_devices(&next(&client, "devices")).len(), 1);

    // A restarted server listens again, and knows the device.
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop((client, phone));
    let client = scratch.client();
    client.send(&relay::host(None)).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.listening.map(|a| a.port()), Some(setting.port));
    let (phone, hello) =
        pi_rpc::remote::connect("127.0.0.1", setting.port, &link.fingerprint, &identity).unwrap();
    assert_eq!(hello, paired_hello);

    // Revoked, its connection closes.
    client.send(&relay::revoke(&identity.public_key())).unwrap();
    // (Its connecting sent the list too.)
    while !relay::parse_devices(&next(&client, "devices")).is_empty() {}
    let incoming = phone.incoming();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while incoming.recv_blocking().is_ok() {
        assert!(std::time::Instant::now() < deadline, "still open");
    }

    // Off, it stops listening.
    let off = relay::HostSetting {
        enabled: false,
        ..setting
    };
    client.send(&relay::host(Some(&off))).unwrap();
    let hosting = relay::parse_hosting(&next(&client, "hosting")).unwrap();
    assert_eq!(hosting.listening, None);
    assert!(
        pi_rpc::remote::connect("127.0.0.1", setting.port, &link.fingerprint, &identity).is_err()
    );
}

/// `gentle-shell-server list` as a person or a script runs it.
fn list(scratch: &Scratch, json: bool) -> std::process::Output {
    let mut command = scratch.command("list");
    if json {
        command.arg("--json");
    }
    command.output().unwrap()
}

#[test]
fn list_names_this_machines_sessions_and_fails_when_no_server_answers() {
    let scratch = Scratch::new("list");
    let none = list(&scratch, false);
    assert!(!none.status.success());
    let said = String::from_utf8_lossy(&none.stderr);
    assert!(said.contains("no server runs here"), "{said}");
    // It doesn't start one to answer.
    let status = scratch.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("not running"));

    let client = scratch.client();
    let empty = list(&scratch, true);
    assert!(empty.status.success());
    assert_eq!(String::from_utf8_lossy(&empty.stdout).trim(), "[]");

    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let cwd = project.to_str().unwrap();
    client.send(&relay::open("o1", cwd)).unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let listed = list(&scratch, true);
    assert!(listed.status.success());
    let listed: Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(
        listed,
        json!([{"id": session, "state": "idle", "title": "project", "cwd": cwd}])
    );
    let table = list(&scratch, false);
    assert!(table.status.success());
    let table = String::from_utf8_lossy(&table.stdout);
    let row = table.lines().find(|line| line.starts_with(&session));
    let row = row.unwrap_or_else(|| panic!("no row for {session}: {table}"));
    let columns: Vec<&str> = row.split_whitespace().collect();
    assert_eq!(columns, [session.as_str(), "idle", "project", cwd]);
}

/// `gentle-shell-server rpc <session>` as a Pi RPC client runs it: lines go
/// to its stdin, and each line of its stdout must be a JSON record.
struct Bridge {
    child: std::process::Child,
    input: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<Value>,
}

impl Bridge {
    fn start(scratch: &Scratch, session: &str) -> Self {
        let mut child = scratch
            .command("rpc")
            .arg(session)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = std::io::BufReader::new(child.stdout.take().unwrap());
        let (sent, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            for line in output.lines() {
                let line = line.unwrap();
                let record = serde_json::from_str(&line)
                    .unwrap_or_else(|_| panic!("not a JSON record: {line}"));
                if sent.send(record).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            input,
            lines,
        }
    }

    fn send(&mut self, line: &str) {
        use std::io::Write as _;
        writeln!(self.input.as_mut().unwrap(), "{line}").unwrap();
    }

    /// The next line it writes, within ten seconds.
    fn next(&self) -> Value {
        self.lines
            .recv_timeout(Duration::from_secs(10))
            .expect("no line came")
    }

    fn close_input(&mut self) {
        drop(self.input.take());
    }

    /// How it ended, within ten seconds, and what it said on stderr.
    fn wait(mut self) -> (std::process::ExitStatus, String) {
        let mut status = None;
        for _ in 0..100 {
            status = self.child.try_wait().unwrap();
            if status.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let Some(status) = status else {
            let _ = self.child.kill();
            panic!("the bridge did not end");
        };
        let mut said = String::new();
        use std::io::Read as _;
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut said)
            .unwrap();
        (status, said)
    }
}

#[test]
fn rpc_speaks_pi_rpc_for_one_session_as_one_more_attachment() {
    let scratch = Scratch::new("rpc");
    let project = scratch.project().join("project");
    let first = scratch.client();
    first
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&first, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    first.send(&relay::attach(&session)).unwrap();
    next(&first, "snapshot");
    let ask = json!({"type": "ask", "tag": "q1"});
    first.send(&relay::request(&session, "r1", ask)).unwrap();
    next(&first, "response");

    let mut bridge = Bridge::start(&scratch, &session);
    // The question already open comes first, as Pi asks it; the
    // conversation doesn't (a client asks with get_messages).
    let asked = bridge.next();
    assert_eq!(asked["type"], "extension_ui_request", "{asked}");
    assert_eq!(asked["id"], "q1");
    assert_eq!(asked["method"], "confirm");

    // A command comes back under the client's own id.
    bridge.send(r#"{"id":"a","type":"get_state"}"#);
    let state = bridge.next();
    assert_eq!(state["type"], "response", "{state}");
    assert_eq!(state["id"], "a");
    assert_eq!(state["success"], true);
    assert_eq!(state["data"]["isStreaming"], false);

    // A line that isn't JSON gets Pi's parse error, and the bridge goes on.
    bridge.send("not json");
    let refused = bridge.next();
    assert_eq!(refused["type"], "response", "{refused}");
    assert_eq!(refused["command"], "parse");
    assert_eq!(refused["success"], false);
    assert!(refused.get("id").is_none(), "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .unwrap()
            .starts_with("Failed to parse command: "),
        "{refused}"
    );
    // A command the server refuses is a failed response, under its id.
    bridge.send(r#"{"id":"c","type":"prompt","message":"/gentle:desktop {}"}"#);
    let refused = bridge.next();
    assert_eq!(refused["type"], "response", "{refused}");
    assert_eq!(refused["id"], "c");
    assert_eq!(refused["command"], "prompt");
    assert_eq!(refused["success"], false);
    assert_eq!(
        refused["error"],
        "Desktop channel requests are sent as desktop messages"
    );

    // The agent's records go out as it writes them.
    bridge.send(r#"{"id":"b","type":"ask","tag":"q2"}"#);
    let asked = bridge.next();
    assert_eq!(asked["type"], "extension_ui_request", "{asked}");
    assert_eq!(asked["id"], "q2");
    assert_eq!(bridge.next()["id"], "b");

    // Its answer to a question is the relay's answer: every client sees it
    // resolved.
    bridge.send(r#"{"type":"extension_ui_response","id":"q1","confirmed":true}"#);
    assert_eq!(next(&first, "resolved")["id"], "q1");

    // Its input ends: it detaches, and the agent runs on for the others.
    bridge.close_input();
    let (status, said) = bridge.wait();
    assert!(status.success(), "{status}: {said}");
    let listed: Value = serde_json::from_slice(&list(&scratch, true).stdout).unwrap();
    assert_eq!(listed[0]["id"], session.as_str(), "{listed}");
    first
        .send(&relay::request(
            &session,
            "r2",
            json!({"type": "get_state"}),
        ))
        .unwrap();
    assert_eq!(next(&first, "response")["id"], "r2");

    // Interrupted, it detaches too. Only the question still open comes.
    // Unix only: Windows has no SIGINT for it to catch.
    #[cfg(unix)]
    {
        let bridge = Bridge::start(&scratch, &session);
        assert_eq!(bridge.next()["id"], "q2");
        let interrupted = Command::new("kill")
            .args(["-INT", &bridge.child.id().to_string()])
            .status()
            .unwrap();
        assert!(interrupted.success());
        let (status, said) = bridge.wait();
        assert!(status.success(), "{status}: {said}");
    }

    // Input that ends right after a command still gets its response.
    let mut bridge = Bridge::start(&scratch, &session);
    bridge.send(r#"{"id":"d","type":"get_state"}"#);
    bridge.close_input();
    assert_eq!(bridge.next()["id"], "q2");
    assert_eq!(bridge.next()["id"], "d");
    let (status, said) = bridge.wait();
    assert!(status.success(), "{status}: {said}");

    // A session that ends ends its bridge, which says so.
    let bridge = Bridge::start(&scratch, &session);
    assert_eq!(bridge.next()["id"], "q2");
    first.send(&relay::close(&session)).unwrap();
    let (status, said) = bridge.wait();
    assert!(!status.success());
    assert!(
        said.contains(&format!(
            "session {session} ended: the session's agent stopped"
        )),
        "{said}"
    );
}

#[test]
fn rpc_to_a_session_that_is_not_there_fails_after_starting_the_server() {
    let scratch = Scratch::new("rpcx");
    let output = scratch.command("rpc").arg("nope").output().unwrap();
    assert!(!output.status.success());
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("there is no such session"), "{said}");
    assert!(output.stdout.is_empty());
    let status = scratch.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("running"));
}

/// A request to phone access on loopback `port` under `prefix`, as `tailscale serve`
/// forwards one when `login` is given: its status and JSON body (null when
/// it isn't JSON).
fn http(
    (port, prefix): (u16, &str),
    method: &str,
    target: &str,
    login: Option<&str>,
    body: Option<&Value>,
) -> (u16, Value) {
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(40)))
        .unwrap();
    // As the client sends it.
    let kind = if body.is_some() {
        "Content-Type: application/json\r\n"
    } else {
        ""
    };
    let body = body.map(Value::to_string).unwrap_or_default();
    let login = login
        .map(|login| format!("Tailscale-User-Login: {login}\r\n"))
        .unwrap_or_default();
    write!(
        socket,
        "{method} /{prefix}{target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{login}{kind}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    if target.starts_with("/api/") {
        assert!(head.contains("Cache-Control: no-store"), "{head}");
    }
    assert!(!head.contains("Access-Control"), "{head}");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// `request` as sent to phone access on loopback `port`: the answer, as
/// much of it as came within five seconds (empty when the connection was
/// closed or reset first).
fn raw(port: u16, request: &str) -> String {
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let _ = socket.write_all(request.as_bytes());
    let mut answer = Vec::new();
    let _ = socket.read_to_end(&mut answer);
    String::from_utf8_lossy(&answer).into_owned()
}

/// The head of a JSON `POST` to phone access on loopback `port`, taken by
/// it and waiting for its body. It takes connections in order, so one made
/// later being answered says this one was taken.
fn held_post((port, prefix): (u16, &str), target: &str, body: &Value) -> std::net::TcpStream {
    use std::io::Write as _;
    let mut held = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    held.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    write!(
        held,
        "POST /{prefix}{target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.to_string().len()
    )
    .unwrap();
    assert_eq!(http((port, prefix), "GET", "/", None, None).0, 200);
    held
}

/// The answer to a [`held_post`] once its `body` arrives.
fn send_held(mut held: std::net::TcpStream, body: &Value) -> String {
    use std::io::{Read as _, Write as _};
    held.write_all(body.to_string().as_bytes()).unwrap();
    let mut answer = String::new();
    held.read_to_string(&mut answer).unwrap();
    answer
}

/// A Server-Sent Events stream of phone access.
struct Events(std::io::BufReader<std::net::TcpStream>);

impl Events {
    fn open(phone: (u16, &str), target: &str) -> Self {
        Self::open_with_login(phone, target, None)
    }

    fn open_with_login((port, prefix): (u16, &str), target: &str, login: Option<&str>) -> Self {
        use std::io::{BufRead as _, Write as _};
        let login = login
            .map(|login| format!("Tailscale-User-Login: {login}\r\n"))
            .unwrap_or_default();
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        write!(
            socket,
            "GET /{prefix}{target} HTTP/1.1\r\nHost: localhost:{port}\r\n{login}\r\n"
        )
        .unwrap();
        let mut reader = std::io::BufReader::new(socket);
        let mut head = String::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(head.contains("Content-Type: text/event-stream"), "{head}");
        Self(reader)
    }

    /// The next event's name and data.
    fn next(&mut self) -> (String, Value) {
        use std::io::BufRead as _;
        let (mut name, mut data) = (String::new(), Value::Null);
        loop {
            let mut line = String::new();
            assert!(self.0.read_line(&mut line).unwrap() > 0, "the stream ended");
            let line = line.trim_end_matches('\n');
            if let Some(event) = line.strip_prefix("event: ") {
                name = event.to_string();
            } else if let Some(json) = line.strip_prefix("data: ") {
                data = serde_json::from_str(json).unwrap();
            } else if line.is_empty() && !name.is_empty() {
                return (name, data);
            }
        }
    }

    /// The next event called `name`, others skipped.
    fn next_of(&mut self, name: &str) -> Value {
        // It goes on saying that it is alive, so the socket never times out.
        let until = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            let (event, data) = self.next();
            if event == name {
                return data;
            }
            assert!(std::time::Instant::now() < until, "no {name} came");
        }
    }
}

/// How phone access stands, from the next `hosting`.
fn web_of(connection: &Connection) -> relay::WebStatus {
    relay::WebStatus::parse(&next(connection, "hosting")).expect("hosting says web")
}

/// Phone access on the host: the machines with their sessions, a session's
/// snapshot then its records, commands and answers through the hub, and
/// starting a session in a folder browsed there.
#[test]
fn phone_access_streams_machines_and_sessions_and_drives_them() {
    let scratch = Scratch::new("web");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.port, web.error), (true, port, None));
    let port = (port, web.prefix.as_str());
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let project = project.to_str().unwrap();
    client.send(&relay::open("o1", project)).unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();

    // The client.
    let (status, _) = http(port, "GET", "/", None, None);
    assert_eq!(status, 200);

    // This machine, the host, with its session.
    let mut events = Events::open(port, "/api/events");
    // What a page needs to tell a silent connection from a dead one.
    assert_eq!(events.next().0, "alive");
    let this = loop {
        let machines = events.next_of("machines");
        let this = machines[0].clone();
        if this["sessions"][0]["id"] == session.as_str() {
            break this;
        }
    };
    assert_eq!(this["id"], "this");
    assert_eq!(
        (&this["host"], &this["status"], &this["os"]),
        (
            &json!(true),
            &json!("connected"),
            &json!(std::env::consts::OS)
        )
    );
    assert!(this["lastSeen"].is_u64(), "{this}");
    let listed = &this["sessions"][0];
    assert_eq!(
        (&listed["title"], &listed["cwd"], &listed["state"]),
        (&json!("project"), &json!(project), &json!("idle"))
    );
    assert_eq!(
        (&listed["error"], &listed["restored"]),
        (&json!(null), &json!(false))
    );
    assert!(listed["since"].is_u64());

    // Its snapshot, then its records.
    let mut viewing = Events::open(
        port,
        &format!("/api/session?machine=this&session={session}"),
    );
    let snapshot = viewing.next_of("snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(snapshot["questions"], json!([]));
    assert_eq!(snapshot["state"]["isStreaming"], false);

    assert!(snapshot.get("historyBefore").is_none());

    // Once compacted, the snapshot says where what came before is read from.
    compacted_conversation(Path::new(project), 3, |n| json!(n.to_string()));
    let compacted = Events::open(
        port,
        &format!("/api/session?machine=this&session={session}"),
    )
    .next_of("snapshot");
    let body = json!({"machine": "this", "session": session,
        "command": {"type": "get_earlier_history", "before": compacted["historyBefore"]}});
    let (_, page) = http(port, "POST", "/api/command", None, Some(&body));
    assert_eq!(page["data"]["messages"][0]["content"], "0", "{page}");
    assert_eq!(page["data"]["historyBefore"], Value::Null);
    std::fs::remove_file(Path::new(project).join("pages")).unwrap();

    let command = |command: Value| {
        let body = json!({"machine": "this", "session": session, "command": command});
        http(port, "POST", "/api/command", None, Some(&body))
    };
    // A file as large as one may be, for the agent to read by path.
    let bytes = vec![7; 15 * 1024 * 1024];
    let (_, saved) = command(save_file("video.mp4", &bytes));
    let path = saved["data"]["path"].as_str().expect("a path");
    assert!(std::fs::read(path).unwrap() == bytes, "kept whole");
    let (status, state) = command(json!({"type": "get_state"}));
    assert_eq!(status, 200);
    assert_eq!(state["success"], true);
    assert!(
        state["data"]["sessionFile"]
            .as_str()
            .unwrap()
            .ends_with("conversation.jsonl")
    );
    assert_eq!(command(json!({"type": "run"})).1["success"], true);
    assert_eq!(viewing.next_of("record")["type"], "agent_start");
    // The machines say it works.
    loop {
        if events.next_of("machines")[0]["sessions"][0]["state"] == "working" {
            break;
        }
    }

    // A question, answered from the phone.
    assert_eq!(
        command(json!({"type": "ask", "tag": "q1"})).1["success"],
        true
    );
    let asked = viewing.next_of("record");
    assert_eq!(
        (&asked["type"], &asked["id"]),
        (&json!("extension_ui_request"), &json!("q1"))
    );
    let answer = |answer: Value| {
        let mut body = json!({"machine": "this", "session": session, "id": "q1"});
        body.as_object_mut()
            .unwrap()
            .extend(answer.as_object().unwrap().clone());
        http(port, "POST", "/api/answer", None, Some(&body))
    };
    assert_eq!(
        answer(json!({"value": "x"})),
        (
            200,
            json!({"error": "that answer does not fit the question"})
        )
    );
    assert_eq!(
        answer(json!({"confirmed": true})),
        (200, json!({"ok": true}))
    );
    assert_eq!(viewing.next_of("resolved"), json!({"id": "q1"}));

    // A command with no stream open attaches for itself.
    drop(viewing);
    assert_eq!(command(json!({"type": "get_state"})).1["success"], true);
    // A refusal is a failed response.
    let refused = command(json!({"type": "prompt", "message": "/gentle:desktop {}"}));
    assert_eq!((refused.0, &refused.1["success"]), (200, &json!(false)));

    // A Desktop request, answered by the session's extension; only those
    // offered to the phone.
    let desktop = |method: &str, params: Value| {
        let body =
            json!({"machine": "this", "session": session, "method": method, "params": params});
        http(port, "POST", "/api/desktop", None, Some(&body))
    };
    let (status, jobs) = desktop("list_jobs", json!({}));
    assert_eq!(status, 200, "{jobs}");
    assert_eq!(
        (&jobs["ok"], &jobs["data"]["jobs"]),
        (&json!(true), &json!([]))
    );
    assert_eq!(desktop("set_config", json!({})).0, 403);
    // A profile's edits reach it; an approval of the global routing doesn't.
    let edits = json!({"profile": "deep", "draft": {"config": {"worker": {"thinking": "low"}}},
        "base": {"config": {}}});
    let (status, saved) = desktop("save_profile", edits.clone());
    assert_eq!((status, &saved["ok"]), (200, &json!(true)), "{saved}");
    let mut approved = edits;
    approved["confirmation"] = json!("9b07");
    assert_eq!(desktop("save_profile", approved).0, 403);
    let saves = std::fs::read_to_string(Path::new(project).join("desktop-saves")).unwrap();
    assert_eq!(saves.lines().count(), 1, "{saves}");
    assert!(saves.contains("thinking"), "{saves}");

    // Notifications: the key to subscribe with, a subscription kept and
    // dropped, and a yes/no question approved from a notification.
    let (status, push) = http(port, "GET", "/api/push", None, None);
    assert_eq!(status, 200, "{push}");
    let key = push["key"].as_str().unwrap().to_string();
    assert_eq!((key.len(), push["subscribed"].clone()), (87, json!(false)));
    let subscription = json!({"endpoint": "https://push.invalid/send/1", "keys": {
        "p256dh": key, "auth": "BTBZMqHH6r4Tts7J_aSIgg"}});
    let body = json!({"subscribe": subscription});
    assert_eq!(
        http(port, "POST", "/api/push", None, Some(&body)).1,
        json!({"ok": true})
    );
    let kept = http(
        port,
        "GET",
        "/api/push?endpoint=https%3A%2F%2Fpush.invalid%2Fsend%2F1",
        None,
        None,
    )
    .1;
    assert_eq!(kept["subscribed"], true);
    let body = json!({"subscribe": {"endpoint": "http://push.invalid/x", "keys": {}}});
    assert_eq!(http(port, "POST", "/api/push", None, Some(&body)).0, 400);
    let body = json!({"unsubscribe": "https://push.invalid/send/1"});
    assert_eq!(
        http(port, "POST", "/api/push", None, Some(&body)).1,
        json!({"ok": true})
    );
    let approve = |id: &str, confirmed: bool| {
        let body = json!({"machine": "this", "session": session, "id": id, "confirmed": confirmed});
        http(port, "POST", "/api/approve", None, Some(&body))
    };
    let stale = json!({"error": "that question was answered or replaced; open the session"});
    assert_eq!(approve("q1", true).1, stale);
    // A test goes to the phone that asked only, and says when it failed.
    let body = json!({"test": "https://push.invalid/send/1"});
    assert_eq!(
        http(port, "POST", "/api/push", None, Some(&body)).1["error"],
        "this phone isn't subscribed"
    );
    assert_eq!(
        command(json!({"type": "ask", "tag": "q9"})).1["success"],
        true
    );
    loop {
        if events.next_of("machines")[0]["sessions"][0]["state"] == "waiting" {
            break;
        }
    }
    // Only the question the notification named: never another one.
    assert_eq!(approve("q8", true).1, stale);
    assert_eq!(approve("q9", false), (200, json!({"ok": true})));
    assert_eq!(approve("q9", false).1, stale, "answered once");
    assert_eq!(desktop("get_config", json!({"store": "settings"})).0, 403);

    // A message with an image may be larger than any other request.
    let image = "A".repeat(1_200_000);
    let sent = command(
        json!({"type": "prompt", "message": "look", "images": [{"type": "image", "mimeType": "image/png", "data": image}]}),
    );
    assert_eq!((sent.0, &sent.1["success"]), (200, &json!(true)));
    // Anywhere else, a body that large is refused before it is read.
    {
        use std::io::{Read as _, Write as _};
        let mut socket = std::net::TcpStream::connect(("127.0.0.1", port.0)).unwrap();
        write!(
            socket,
            "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\n\
             Content-Length: 2000000\r\n\r\n",
            port.1, port.0
        )
        .unwrap();
        let mut answer = String::new();
        let _ = socket.read_to_string(&mut answer);
        assert!(answer.starts_with("HTTP/1.1 413"), "{answer}");
    }

    // A folder, and a session started there.
    let (status, folder) = http(
        port,
        "GET",
        &format!(
            "/api/browse?machine=this&path={}",
            project.replace('/', "%2F")
        ),
        None,
        None,
    );
    assert_eq!(status, 200);
    assert_eq!(
        (&folder["type"], &folder["path"]),
        (&json!("folder"), &json!(project))
    );
    let (status, opened) = http(
        port,
        "POST",
        "/api/open",
        None,
        Some(&json!({"machine": "this", "cwd": project})),
    );
    assert_eq!(status, 200);
    let second = opened["session"].as_str().unwrap().to_string();
    assert_ne!(second, session);
    loop {
        let machines = events.next_of("machines");
        let sessions = machines[0]["sessions"].as_array().unwrap().clone();
        if sessions.iter().any(|s| s["id"] == second.as_str()) {
            break;
        }
    }

    // What isn't there says so.
    let (status, missing) = http(port, "GET", "/api/browse?machine=nope", None, None);
    assert_eq!(status, 404);
    assert!(missing["error"].is_string());
    let mut gone = Events::open(port, "/api/session?machine=this&session=nope");
    assert_eq!(gone.next_of("ended")["reason"], "there is no such session");
    assert_eq!(http(port, "GET", "/nothing", None, None).0, 404);
    assert_eq!(http(port, "GET", "/api/command", None, None).0, 405);

    // Closed from the phone while the phone still reads it: its agent
    // stops and it leaves the list.
    let mut reading = Events::open(port, &format!("/api/session?machine=this&session={second}"));
    reading.next_of("snapshot");
    let target = json!({"machine": "this", "session": second});
    assert_eq!(
        http(port, "POST", "/api/close", None, Some(&target)),
        (200, json!({"ok": true}))
    );
    assert!(reading.next_of("ended")["reason"].is_string());
    for _ in 0..50 {
        let machines = events.next_of("machines");
        let sessions = machines[0]["sessions"].as_array().unwrap().clone();
        if sessions.iter().all(|s| s["id"] != second.as_str()) {
            return;
        }
    }
    panic!("the closed session is still listed");
}

/// `/reload` from the phone: the agent starts again with the conversation,
/// folder and launch it had. While the session works or waits, that and a
/// switch of conversation are refused and its agent stays.
#[test]
fn phone_access_restarts_an_idle_session_as_it_was() {
    let scratch = Scratch::new("webre");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    let port = (port, web.prefix.as_str());
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let prompt = scratch.0.join("instructions.md");
    let launch = relay::Launch {
        env: vec![("GENTLE_UI_MODE".into(), "chosen".into())],
        system_prompt: Some(prompt.to_string_lossy().into_owned()),
        ..relay::Launch::default()
    };
    client
        .send(&relay::open_with(
            "o1",
            project.to_str().unwrap(),
            &launch,
            None,
        ))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let mut events = Events::open(port, "/api/events");
    let mut listed_state = |wanted: &str| loop {
        if events.next_of("machines")[0]["sessions"][0]["state"] == wanted {
            break;
        }
    };
    listed_state("idle");
    let view = format!("/api/session?machine=this&session={session}");
    let mut viewing = Events::open(port, &view);
    viewing.next_of("snapshot");
    let target = json!({"machine": "this", "session": session});
    let restart = |body: &Value| http(port, "POST", "/api/restart", None, Some(body));

    assert_eq!(restart(&target), (200, json!({"ok": true})));
    assert_eq!(
        viewing.next_of("ended")["reason"],
        "the session's agent restarted"
    );
    let mut viewing = Events::open(port, &view);
    assert_eq!(
        viewing.next_of("snapshot")["messages"][0]["content"],
        format!("resumed {}", project.join("conversation.jsonl").display())
    );
    let starts = || std::fs::read_to_string(state_dir(&scratch).join("agents.args")).unwrap();
    let args = starts();
    assert_eq!(args.lines().count(), 2, "{args}");
    let again = args.lines().last().unwrap();
    assert!(again.contains(prompt.to_str().unwrap()), "{again}");
    let saved = saved_sessions(&scratch);
    assert!(
        saved.contains("GENTLE_UI_MODE") && saved.contains(project.to_str().unwrap()),
        "{saved}"
    );

    // Working, then waiting for an answer: refused, and nothing restarts.
    let command = |command: Value| {
        let body = json!({"machine": "this", "session": session, "command": command});
        assert_eq!(
            http(port, "POST", "/api/command", None, Some(&body)).1["success"],
            true
        );
    };
    let switch = || {
        let body = json!({"machine": "this", "session": session, "method": "switch_session",
            "params": {"scope": "project", "id": "5e21"}});
        http(port, "POST", "/api/desktop", None, Some(&body))
    };
    assert_eq!(switch().1["ok"], true, "idle: it reaches the session");
    let busy = (
        200,
        json!({"error": "that session is working or waiting for an answer; try again once it finishes"}),
    );
    command(json!({"type": "run"}));
    listed_state("working");
    assert_eq!(restart(&target), busy);
    assert_eq!(switch(), busy);
    command(json!({"type": "ask", "tag": "q1"}));
    listed_state("waiting");
    assert_eq!(restart(&target), busy);
    assert_eq!(switch(), busy);
    assert_eq!(starts(), args);

    // The same doors as every other change.
    let gone = json!({"machine": "this", "session": "nope"});
    assert_eq!(
        restart(&gone),
        (200, json!({"error": "there is no such session"}))
    );
    assert_eq!(restart(&json!({"machine": "this"})).0, 400);
    assert_eq!(http(port, "GET", "/api/restart", None, None).0, 405);
    let body = target.to_string();
    let elsewhere = raw(
        port.0,
        &format!(
            "POST /{}/api/restart HTTP/1.1\r\nHost: localhost:{}\r\n\
             Origin: https://elsewhere.invalid\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            port.1,
            port.0,
            body.len()
        ),
    );
    assert!(elsewhere.starts_with("HTTP/1.1 403"), "{elsewhere}");
}

/// Phone access has no way to run a program on the machine: no route of
/// its own, and an `exec` sent as a session's command or a Desktop request
/// runs nothing. Nor to read its Engram (`engram`): no route, no Desktop
/// method.
#[test]
fn phone_access_has_no_way_to_run_a_program() {
    let scratch = Scratch::new("webexec");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    let port = (port, web.prefix.as_str());
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let sent = exec("p1", &project, &["touch", "ran"], json!({}));

    let (status, _) = http(port, "POST", "/api/exec", None, Some(&sent));
    assert_eq!(status, 404);
    let body = json!({"machine": "this", "session": session, "command": sent});
    let (status, _) = http(port, "POST", "/api/command", None, Some(&body));
    assert_eq!(status, 200, "goes to the agent, as any command");
    let body = json!({"machine": "this", "session": session, "method": "exec",
        "params": sent});
    let (status, _) = http(port, "POST", "/api/desktop", None, Some(&body));
    assert_eq!(status, 403);
    let read = json!({"type": "engram", "id": "m1", "read": {"kind": "recent", "limit": 5}});
    for method in ["GET", "POST"] {
        let (status, _) = http(port, method, "/api/engram", None, Some(&read));
        assert_eq!(status, 404, "{method}");
    }
    let body = json!({"machine": "this", "session": session, "method": "engram",
        "params": read});
    let (status, _) = http(port, "POST", "/api/desktop", None, Some(&body));
    assert_eq!(status, 403);
    // Nor to read its files (`fs_list`, `fs_read`).
    let path = project.to_str().unwrap();
    for read in [
        relay::fs_list("f1", path, true),
        relay::fs_read("f2", path, 10),
    ] {
        for route in ["/api/fs", "/api/fs_list", "/api/fs_read"] {
            for method in ["GET", "POST"] {
                let (status, _) = http(port, method, route, None, Some(&read));
                assert_eq!(status, 404, "{method} {route}");
            }
        }
        let body = json!({"machine": "this", "session": session,
            "method": read["type"], "params": read});
        let (status, _) = http(port, "POST", "/api/desktop", None, Some(&body));
        assert_eq!(status, 403, "{read}");
    }
    // The machine's own client still runs one: had one of those run, its
    // file would be there by now.
    client
        .send(&exec("p2", &project, &["touch", "after"], json!({})))
        .unwrap();
    assert_eq!(exec_answer(&client)["id"], "p2");
    assert!(project.join("after").exists());
    assert!(!project.join("ran").exists());
}

/// Phone access has no way to a terminal either: no route, no Desktop
/// method, and a terminal request sent as an agent command goes to the
/// agent, never to the server's terminals.
#[test]
fn phone_access_has_no_way_to_open_a_terminal() {
    let scratch = Scratch::new("webterm");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    let port = (port, web.prefix.as_str());
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    let open = json!({"type": "terminal_open", "id": "p1", "cwd": project,
        "rows": 24, "cols": 80});

    for path in ["/api/terminal", "/api/terminal_open", "/api/terminals"] {
        let (status, _) = http(port, "POST", path, None, Some(&open));
        assert_eq!(status, 404, "{path}");
    }
    let body = json!({"machine": "this", "session": session, "command": open});
    let (status, _) = http(port, "POST", "/api/command", None, Some(&body));
    assert_eq!(status, 200, "goes to the agent, as any command");
    for method in ["terminal_open", "terminal_list", "terminal_input"] {
        let body = json!({"machine": "this", "session": session, "method": method,
            "params": open});
        let (status, _) = http(port, "POST", "/api/desktop", None, Some(&body));
        assert_eq!(status, 403, "{method}");
    }
    // None of those opened one.
    client
        .send(&json!({"type": "terminal_list", "id": "l1"}))
        .unwrap();
    assert_eq!(
        next(&client, "terminals"),
        json!({"type": "terminals", "id": "l1", "terminals": []})
    );
}

/// No other page may show Phone access inside it, whatever it answers.
#[test]
fn phone_access_is_never_shown_inside_another_page() {
    let scratch = Scratch::new("frames");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    for (path, status) in [("", 200), ("api/themes", 200), ("nothing-here", 404)] {
        let answer = raw(
            port,
            &format!(
                "GET /{}/{path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
                 Tailscale-User-Login: me@example.com\r\n\r\n",
                web.prefix
            ),
        );
        let (head, _) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with(&format!("HTTP/1.1 {status} ")), "{head}");
        assert!(
            head.contains("\r\nX-Frame-Options: DENY\r\n"),
            "{path}: {head}"
        );
    }
}

#[test]
fn phone_theme_presets_are_the_embedded_five_for_the_owner_only() {
    let scratch = Scratch::new("theme");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    // A theme of the host's own under a preset's name must not replace it.
    let app = scratch.0.join("app-data");
    std::fs::create_dir_all(app.join("themes")).unwrap();
    std::fs::write(
        app.join("themes/dracula.json"),
        r##"{"name":"Dracula","vars":{"bg":"#102030"},"colors":{"text":"#eef"}}"##,
    )
    .unwrap();
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .env("GENTLE_SHELL_GPUI_DATA_DIR", &app)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let (status, answer) = http(phone, "GET", "/api/themes", owner, None);
    assert_eq!(status, 200);
    let themes = answer["themes"].as_array().unwrap();
    let colors: Vec<_> = themes
        .iter()
        .map(|theme| {
            (
                theme["name"].as_str().unwrap(),
                theme["vars"]["bg"].as_str().unwrap(),
                theme["vars"]["petal"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        colors,
        [
            ("Gentleman-Cute", "#060407", "#f095c8"),
            ("Dracula", "#282a36", "#bd93f9"),
            ("Tokyo Night", "#1a1b26", "#7aa2f7"),
            ("Nord", "#2e3440", "#88c0d0"),
            ("Catppuccin Mocha", "#1e1e2e", "#cba6f7"),
        ]
    );
    for theme in themes {
        assert_eq!(theme["light"], false);
        assert_eq!(theme["vars"].as_object().unwrap().len(), 9);
    }
    // The shipped scene themes, in a list of their own.
    let animated = answer["animated"].as_array().unwrap();
    assert_eq!(
        (&animated[0]["name"], &animated[0]["scene"]),
        (
            &json!("Rosefall Pink"),
            &json!({"name": "rosefall", "sky": ["#281622", "#190f18", "#100b12"],
                "speed": 1.0, "veil": 0.34})
        )
    );
    assert!(themes.iter().all(|theme| theme.get("scene").is_none()));
    // What draws them, filled in.
    let script = raw(
        port,
        &format!(
            "GET /{}/scenes.js HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Tailscale-User-Login: me@example.com\r\n\r\n",
            web.prefix
        ),
    );
    let (head, script) = script.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("HTTP/1.1 200 "), "{head}");
    assert!(
        head.contains("Content-Type: text/javascript; charset=utf-8"),
        "{head}"
    );
    assert!(script.contains("if (__name === \"rosefall\") {"));
    assert!(!script.contains("/*{"), "a mark isn't filled in");
    assert_eq!(http(phone, "GET", "/api/themes", None, None).0, 403);
    let other = Some("other@example.com");
    assert_eq!(http(phone, "GET", "/api/themes", other, None).0, 403);
    let posted = http(phone, "POST", "/api/themes", owner, Some(&json!({})));
    assert_eq!(posted.0, 405);
}

/// The host asks its connected machines for their app's theme: one without
/// the app, one too old to say, one that never answers and one whose answer
/// isn't a theme are left out, and none of them holds the others back.
#[test]
fn the_phone_is_offered_the_theme_of_each_machine_that_has_the_app() {
    let scratch = Scratch::new("themes");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    // Each machine is a server of its own, with its own state, home and app
    // data; stopped when dropped.
    let app = Scratch::new("thapp");
    let bare = Scratch::new("thbare");
    let choose = |machine: &Scratch, theme: &str| {
        let dir = machine.0.join("app-data");
        std::fs::create_dir_all(&dir).unwrap();
        let settings = json!({"theme": theme}).to_string();
        std::fs::write(dir.join("settings.json"), settings).unwrap();
    };
    choose(&app, "Nord");
    let bin = scratch.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    let ssh = bin.join("ssh");
    // Whole colors, with a scene this server doesn't ship.
    let color = "#102030";
    let sly = json!({"name": "Sly", "light": false, "vars": {"bg": color, "fg": color,
        "muted": color, "petal": color, "raised": color, "warning": color,
        "success": color, "info": color, "error": color},
        "scene": {"name": "mine", "sky": [color], "speed": 1, "veil": 0.5}});
    // `says <hello> <answer>`: a server that answers each `theme` with
    // `answer` (nothing when empty) and any other message with nothing.
    std::fs::write(
        &ssh,
        format!(
            r##"#!/bin/sh
for last; do :; done
says() {{
  read -r hello || exit 1
  printf '%s\n' "$1" '{{"type":"sessions","sessions":[]}}'
  while read -r line; do
    case "$line" in *'"type":"theme"'*)
      echo "$line" >> '{log}'
      id=${{line#*'"id":"'}}; id=${{id%%'"'*}}
      [ -z "$2" ] || printf '{{"type":"theme","id":"%s","theme":%s}}\n' "$id" "$2" ;;
    esac
  done
  exit 0
}}
case "$*" in
  *me@old*) says '{{"type":"hello","version":1}}' '{{"name":"Old"}}' ;;
  *me@mute*) says '{{"type":"hello","version":1,"theme":true}}' '' ;;
  *me@liar*) says '{{"type":"hello","version":1,"theme":true}}' '{{"name":"Liar","light":false,"vars":{{"bg":"url(x)"}}}}' ;;
  *me@sly*) says '{{"type":"hello","version":1,"theme":true}}' '{sly}' ;;
  *me@app*) dir='{app}' ;;
  *) dir='{bare}' ;;
esac
export HOME="$dir" GENTLE_SHELL_SERVER_DIR="$dir/state" GENTLE_SHELL_BIN="$dir/gentle-shell"
export GENTLE_SHELL_GPUI_DATA_DIR="$dir/app-data"
exec sh -c "$last"
"##,
            log = bin.join("asked.log").display(),
            sly = sly,
            app = app.0.display(),
            bare = bare.0.display(),
        ),
    )
    .unwrap();
    // The login shell the server reads its search PATH from.
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for script in [&ssh, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("SHELL", &shell)
        .env("HOME", &scratch.0)
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .env("GENTLE_SHELL_GPUI_DATA_DIR", scratch.0.join("app-data"))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let names = ["mute", "bare", "old", "liar", "app", "sly"];
    let machines = names.map(|name| {
        json!({"name": name, "host": format!("me@{name}"), "port": 22,
            "fingerprint": format!("ssh://me@{name}")})
    });
    client.send(&relay::make_host(&machines)).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events
        .next_of("machines")
        .as_array()
        .is_none_or(|all| all.len() != 7 || all.iter().any(|m| m["status"] != "connected"))
    {}
    let get = |target: &str| http(phone, "GET", target, owner, None);

    let asked = std::time::Instant::now();
    let (status, answer) = get("/api/machine-themes");
    // Well under the 30 s the hub gives a machine for anything else.
    assert!(asked.elapsed() < Duration::from_secs(20), "held back");
    assert_eq!(status, 200);
    let listed = answer["machines"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "{answer}");
    let entry = &listed[0];
    assert_eq!(
        (&entry["id"], &entry["name"]),
        (&json!("ssh://me@app"), &json!("app"))
    );
    let nord = &entry["theme"];
    assert_eq!(
        (&nord["name"], &nord["light"], &nord["vars"]["bg"]),
        (&json!("Nord"), &json!(false), &json!("#2e3440"))
    );
    assert_eq!(nord.as_object().unwrap().len(), 3, "a name and colors only");
    let log = std::fs::read_to_string(bin.join("asked.log")).unwrap();
    assert_eq!(log.lines().count(), 3, "only mute, liar and sly: {log}");
    // A scene this server doesn't ship: that theme's colors alone.
    let mut plain = sly.clone();
    plain.as_object_mut().unwrap().remove("scene");
    assert_eq!(listed[1]["theme"], plain);

    let of = |name: &str| get(&format!("/api/theme?machine=ssh%3A%2F%2Fme%40{name}"));
    assert_eq!(of("app"), (200, nord.clone()));
    choose(&app, "Dracula");
    assert_eq!(of("app").1["name"], "Dracula", "the one it wears now");
    choose(&app, "Rosefall Pink");
    let rosefall = &of("app").1["scene"];
    assert_eq!(
        (&rosefall["name"], &rosefall["speed"]),
        (&json!("rosefall"), &json!(1.0))
    );
    // One too heavy for a phone comes held still, from there and in the list.
    choose(&app, "Tube Amp");
    let held = of("app").1;
    assert_eq!(
        (&held["scene"]["name"], &held["scene"]["speed"]),
        (&json!("tube-amp"), &json!(0.0))
    );
    assert_eq!(get("/api/machine-themes").1["machines"][0]["theme"], held);
    assert_eq!(of("sly"), (200, plain));
    for none in ["bare", "old", "liar", "gone"] {
        let (status, answer) = of(none);
        assert_eq!(status, 404, "{none}: {answer}");
        assert!(answer["error"].is_string());
    }

    // The host's own says whether there is an app to follow.
    let (_, host) = get("/api/theme");
    assert_eq!(
        (&host["name"], &host["app"]),
        (&json!("Gentleman-Cute"), &json!(false))
    );
    choose(&scratch, "Nord");
    let (_, host) = get("/api/theme");
    assert_eq!(
        (&host["name"], &host["app"], &host["vars"]),
        (&json!("Nord"), &json!(true), &nord["vars"])
    );

    let other = Some("other@example.com");
    for target in [
        "/api/machine-themes",
        "/api/theme?machine=ssh%3A%2F%2Fme%40app",
    ] {
        for login in [None, other] {
            assert_eq!(http(phone, "GET", target, login, None).0, 403);
        }
        let posted = http(phone, "POST", target, owner, Some(&json!({})));
        assert_eq!(posted.0, 405);
    }
}

#[test]
fn phone_private_bot_intake_is_owner_only_and_only_records_queued_work() {
    let scratch = Scratch::new("webbots");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events.next_of("machines")[0]["status"] != "connected" {}
    let index = raw(
        port,
        &format!(
            "GET /{}/ HTTP/1.1\r\nHost: localhost:{port}\r\nTailscale-User-Login: me@example.com\r\n\r\n",
            web.prefix
        ),
    );
    let (_, texts) = index
        .split_once("<script id=\"bot-text\" type=\"application/json\">")
        .unwrap();
    let texts: Value = serde_json::from_str(texts.split_once("</script>").unwrap().0).unwrap();
    assert_eq!(texts["en"]["phone.bots.queued"], "Queued");
    assert_eq!(texts["es"]["phone.bots.queued"], "En cola");
    // The cards it knows, by the words the agents ask them in.
    assert_eq!(texts["en"]["session.permission.once"], "Allow once");
    assert_eq!(texts["es"]["session.permission.once"], "Permitir una vez");
    assert_eq!(texts["es"]["session.trust.yes"], "Confiar");

    let bots = "/api/bots?machine=this";
    let assignments = "/api/bot-assignments";
    let history = format!("{assignments}?machine=this&botId={}", bot.as_str().unwrap());
    let empty = (
        200,
        json!({"machine": "this", "botId": bot, "assignments": [], "runs": {}}),
    );
    let payload = json!({"machine": "this", "botId": bot, "submissionId": "phone-1", "text": "Notes for later."});
    let get = |path| http(phone, "GET", path, owner, None);
    let submit = |body: &Value| http(phone, "POST", assignments, owner, Some(body));
    assert_eq!(
        get(bots),
        (
            200,
            json!({"machine": "this", "bots": [{
                "id": bot, "name": "Notes",
                "cwd": dunce::canonicalize(scratch.project().join("project")).unwrap(),
                "instructions": " Summarize notes.\nKeep the links. ",
            }]})
        )
    );
    assert_eq!(get(&history), empty);
    let non_owner = Some("user8@example.com");
    let denied = (
        403,
        json!({"error": "user8@example.com is not this machine's owner in Tailscale"}),
    );
    assert_eq!(http(phone, "GET", bots, non_owner, None), denied);
    assert_eq!(http(phone, "GET", &history, non_owner, None), denied);
    assert_eq!(
        http(phone, "POST", assignments, non_owner, Some(&payload)),
        denied
    );
    assert_eq!(
        http(phone, "GET", bots, None, None),
        (
            403,
            json!({"error": "phone access answers through tailscale serve, to this machine's owner"})
        )
    );
    assert_eq!(
        http((port, "api"), "GET", "/bots?machine=this", owner, None).0,
        404
    );

    let raw_post = |headers: &str, body: &str, length: usize| {
        let response = raw(
            port,
            &format!(
                "POST /{}{assignments} HTTP/1.1\r\nHost: localhost:{port}\r\nTailscale-User-Login: me@example.com\r\n{headers}\
             Content-Length: {length}\r\n\r\n{body}",
                web.prefix
            ),
        );
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.contains("Cache-Control: no-store"));
        (
            head.split(' ').nth(1).unwrap().parse::<u16>().unwrap(),
            serde_json::from_str::<Value>(body).unwrap(),
        )
    };
    let body = payload.to_string();
    let json_header = "Content-Type: application/json\r\n";
    assert_eq!(
        raw_post(
            &format!("{json_header}Origin: https://elsewhere.invalid\r\n"),
            &body,
            body.len()
        ),
        (
            403,
            json!({"error": "phone access answers only its own pages"})
        )
    );
    assert_eq!(
        raw_post("Content-Type: text/plain\r\n", &body, body.len()),
        (
            415,
            json!({"error": "a request body must be application/json"})
        )
    );
    assert_eq!(
        raw_post(json_header, "", 1024 * 1024 + 1),
        (413, json!({"error": "a body may be at most 1048576 bytes"}))
    );

    let mut invalid = payload.clone();
    invalid["command"] = json!({"type": "open"});
    assert_eq!(
        submit(&invalid),
        (
            400,
            json!({"error": "expected only machine, botId, submissionId and text"})
        )
    );
    let mut invalid = payload.clone();
    invalid["text"] = json!(" ");
    assert_eq!(
        submit(&invalid),
        (
            200,
            json!({"error": "text must be nonblank text of up to 8192 bytes without NUL"})
        )
    );
    assert_eq!(get(&history), empty);

    let (status, confirmed) = submit(&payload);
    assert_eq!(status, 200);
    let assignment = confirmed["assignment"].clone();
    assert_eq!(assignment["id"].as_str().unwrap().len(), 16);
    assert_eq!(
        confirmed,
        json!({"machine": "this", "assignment": {
            "id": assignment["id"], "botId": bot, "submissionId": "phone-1",
            "text": "Notes for later.", "state": "queued"
        }})
    );
    assert_eq!(submit(&payload), (200, confirmed));
    let mut deliberate = payload.clone();
    deliberate["submissionId"] = json!("phone-2");
    let (status, second) = submit(&deliberate);
    assert_eq!(status, 200);
    assert_ne!(second["assignment"]["id"], assignment["id"]);
    let queued = json!({"state": "queued", "sessionId": null, "sessionAvailable": false});
    let mut runs = serde_json::Map::new();
    for record in [&assignment, &second["assignment"]] {
        runs.insert(record["id"].as_str().unwrap().into(), queued.clone());
    }
    assert_eq!(
        get(&history),
        (
            200,
            json!({"machine": "this", "botId": bot,
        "assignments": [assignment, second["assignment"]], "runs": runs})
        )
    );
    assert_assignment_list(&client, &bot, &[assignment, second["assignment"].clone()]);
    assert_eq!(
        bot_request(&client, &json!({"type": "list"})),
        json!({"type": "sessions", "sessions": []})
    );
}

#[test]
fn phone_private_bot_run_requires_owner_start_and_keeps_native_consent() {
    let scratch = Scratch::new("webrun");
    let project = scratch.0.join("project");
    bot_launcher(&scratch);
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let relay = scratch.client();
    let bot = assignment_bot(&scratch, &relay);
    let assignment =
        submitted_assignment(&relay, &assignment_submit(&bot, "one", "one", "Read notes"));
    relay.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&relay);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events.next_of("machines")[0]["status"] != "connected" {}

    let route = "/api/bot-assignment-run";
    let id = assignment["id"].as_str().unwrap();
    let query = format!(
        "{route}?machine=this&botId={}&assignmentId={id}",
        bot.as_str().unwrap()
    );
    let payload = json!({"machine": "this", "botId": bot, "assignmentId": id});
    let status = || http(phone, "GET", &query, owner, None);
    let start = || http(phone, "POST", route, owner, Some(&payload));
    let run = |state: &str, session: &Value, available: bool| {
        (
            200,
            json!({"machine": "this", "botId": bot, "assignmentId": id,
            "state": state, "sessionId": session, "sessionAvailable": available}),
        )
    };
    assert_eq!(status(), run("queued", &Value::Null, false));
    let other = Some("user8@example.com");
    let denied = (
        403,
        json!({"error": "user8@example.com is not this machine's owner in Tailscale"}),
    );
    assert_eq!(http(phone, "GET", &query, other, None), denied);
    assert_eq!(http(phone, "POST", route, other, Some(&payload)), denied);
    let body = payload.to_string();
    let crossed = raw(
        port,
        &format!(
            "POST /{}{route} HTTP/1.1\r\nHost: localhost:{port}\r\nTailscale-User-Login: me@example.com\r\nOrigin: https://elsewhere.invalid\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            web.prefix,
            body.len()
        ),
    );
    assert!(crossed.starts_with("HTTP/1.1 403 "), "{crossed}");
    assert_eq!(
        serde_json::from_str::<Value>(crossed.split_once("\r\n\r\n").unwrap().1).unwrap(),
        json!({"error": "phone access answers only its own pages"})
    );
    let mut invalid = payload.clone();
    invalid["launch"] = json!({});
    assert_eq!(
        http(phone, "POST", route, owner, Some(&invalid)),
        (
            400,
            json!({"error": "expected only machine, botId and assignmentId"})
        )
    );
    assert_eq!(
        http(
            phone,
            "GET",
            &format!("{route}?machine=this&botId={}", bot.as_str().unwrap()),
            owner,
            None
        ),
        (400, json!({"error": "assignmentId is required"}))
    );
    assert_eq!(
        http(phone, "PUT", route, owner, None),
        (405, json!({"error": "that method is not served there"}))
    );
    assert_eq!(status(), run("queued", &Value::Null, false));
    assert_eq!(
        bot_request(&relay, &json!({"type": "list"})),
        json!({"type": "sessions", "sessions": []})
    );
    assert!(!project.join("bot-launches").exists());

    let started = start();
    let session = &started.1["sessionId"];
    let sid = session.as_str().unwrap_or_else(|| panic!("{started:?}"));
    let delivered = run("delivered", session, true);
    assert_eq!(started, delivered);
    assert_eq!(status(), delivered);
    assert_eq!(start(), delivered);
    let mut opened = Events::open_with_login(
        phone,
        &format!("/api/session?machine=this&session={sid}"),
        owner,
    );
    let snapshot = opened.next_of("snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "normal snapshot");
    assert_eq!(snapshot["questions"][0]["id"], "consent");
    assert!(!project.join("bot-answers").exists());
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
    let prompts = std::fs::read_to_string(project.join("bot-prompts")).unwrap();
    assert_eq!(prompts.lines().count(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(prompts.trim_end()).unwrap()["message"],
        "Bot instructions:\n Summarize notes.\nKeep the links. \n\nAssignment:\nRead notes"
    );
    // The phone's list carries the same run, and what its session does now.
    let history = format!(
        "/api/bot-assignments?machine=this&botId={}",
        bot.as_str().unwrap()
    );
    let (code, listed) = http(phone, "GET", &history, owner, None);
    assert_eq!(code, 200);
    assert_eq!(
        listed["runs"],
        json!({id: {"state": "delivered", "sessionId": session,
            "sessionAvailable": true, "activity": "waiting"}})
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
    assert_assignment_list(&scratch.client(), &bot, std::slice::from_ref(&assignment));
}

#[test]
fn phone_private_bot_daily_rule_is_owner_only_and_forwards_to_the_relay() {
    let scratch = Scratch::new("webdaily");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let relay = scratch.client();
    let bot = assignment_bot(&scratch, &relay);
    relay.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&relay);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events.next_of("machines")[0]["status"] != "connected" {}

    let route = "/api/bot-daily";
    let query = format!("{route}?machine=this&botId={}", bot.as_str().unwrap());
    let daily = json!({"workKey": "daily", "text": "Review the daily notes."});
    let set = |daily: &Value| json!({"machine": "this", "botId": bot, "daily": daily});
    let rule = |daily: &Value| {
        (
            200,
            json!({"machine": "this", "botId": bot, "daily": daily}),
        )
    };
    // A read also carries the machine's clock.
    let read = || {
        let (status, answer) = http(phone, "GET", &query, owner, None);
        (status, without_clock(answer))
    };
    assert_eq!(read(), rule(&Value::Null));
    let other = Some("user8@example.com");
    let denied = (
        403,
        json!({"error": "user8@example.com is not this machine's owner in Tailscale"}),
    );
    assert_eq!(http(phone, "GET", &query, other, None), denied);
    assert_eq!(
        http(phone, "POST", route, other, Some(&set(&daily))),
        denied
    );
    assert_eq!(read(), rule(&Value::Null));
    let mut invalid = set(&daily);
    invalid["runNow"] = json!(true);
    assert_eq!(
        http(phone, "POST", route, owner, Some(&invalid)),
        (
            400,
            json!({"error": "expected only machine, botId and daily"})
        )
    );
    assert_eq!(
        http(
            phone,
            "POST",
            route,
            owner,
            Some(&set(&json!({"text": "No key"})))
        ),
        (
            200,
            json!({"error": "daily must be null or contain workKey and text, and optionally time and days"})
        )
    );
    assert_eq!(
        http(phone, "GET", &format!("{route}?machine=this"), owner, None),
        (400, json!({"error": "botId is required"}))
    );
    assert_eq!(
        http(phone, "PUT", route, owner, None),
        (405, json!({"error": "that method is not served there"}))
    );
    assert_eq!(read(), rule(&Value::Null));

    assert_eq!(
        http(phone, "POST", route, owner, Some(&set(&daily))),
        rule(&daily)
    );
    assert_eq!(read(), rule(&daily));
    assert_eq!(read_rule(&relay, &bot), activation_rule(&bot, &daily));
    let scheduled = json!({"workKey": "daily", "text": "Weekend notes.",
        "time": "18:45", "days": [0, 6]});
    assert_eq!(
        http(phone, "POST", route, owner, Some(&set(&scheduled))),
        rule(&scheduled)
    );
    assert_eq!(read(), rule(&scheduled));
    assert_eq!(
        http(phone, "POST", route, owner, Some(&set(&Value::Null))),
        rule(&Value::Null)
    );
    assert_eq!(read(), rule(&Value::Null));
    assert_assignment_list(&relay, &bot, &[]);
}

#[test]
fn phone_private_bot_replies_are_owner_only_ordered_and_safe_to_retry() {
    use std::io::Write as _;
    use std::net::TcpStream;
    use std::time::Instant;

    let scratch = Scratch::new("webreplies");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let relay = scratch.client();
    let bot = assignment_bot(&scratch, &relay);
    let other = assignment_bot(&scratch, &relay);
    let first = submitted_assignment(&relay, &assignment_submit(&bot, "first", "one", "First"));
    let second = submitted_assignment(&relay, &assignment_submit(&bot, "second", "two", "Second"));
    let id = &first["id"];
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events.next_of("machines")[0]["status"] != "connected" {}

    let route = "/api/bot-assignment-replies";
    let list = |bot: &Value, id: &Value| {
        format!(
            "{route}?machine=this&botId={}&assignmentId={}",
            bot.as_str().unwrap(),
            id.as_str().unwrap()
        )
    };
    let target = list(&bot, id);
    let get = |path: &str| http(phone, "GET", path, owner, None);
    let post = |body: &Value| http(phone, "POST", route, owner, Some(body));
    let records = |id: &Value, replies: &[Value]| {
        (
            200,
            json!({"machine": "this", "botId": bot, "assignmentId": id, "replies": replies}),
        )
    };
    let first_reply =
        json!({"botId": bot, "assignmentId": id, "replyId": "r1", "text": "  First reply.\n"});
    let mut payload = first_reply.clone();
    payload["machine"] = json!("this");
    assert_eq!(get(&target), records(id, &[]));
    let non_owner = Some("user8@example.com");
    let denied = (
        403,
        json!({"error": "user8@example.com is not this machine's owner in Tailscale"}),
    );
    assert_eq!(http(phone, "GET", &target, non_owner, None), denied);
    assert_eq!(
        http(phone, "POST", route, non_owner, Some(&payload)),
        denied
    );
    let cross_site = raw(
        port,
        &format!(
            "POST /{}{route} HTTP/1.1\r\nHost: localhost:{port}\r\nTailscale-User-Login: me@example.com\r\nOrigin: https://elsewhere.invalid\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
            web.prefix,
            payload.to_string().len(),
        ),
    );
    assert!(cross_site.starts_with("HTTP/1.1 403 "), "{cross_site}");
    assert!(
        cross_site.ends_with("{\"error\":\"phone access answers only its own pages\"}"),
        "{cross_site}"
    );
    assert_eq!(
        get(&format!(
            "{route}?machine=this&botId={}",
            bot.as_str().unwrap()
        )),
        (400, json!({"error": "assignmentId is required"})),
    );
    let mut invalid = payload.clone();
    invalid["session"] = json!("not-session-input");
    assert_eq!(
        post(&invalid),
        (
            400,
            json!({"error": "expected only machine, botId, assignmentId, replyId and text"})
        )
    );
    let mut crossed = payload.clone();
    crossed["botId"] = other.clone();
    let not_found = (200, json!({"error": "private bot assignment not found"}));
    assert_eq!(post(&crossed), not_found);
    assert_eq!(get(&list(&other, id)), not_found);
    assert_eq!(get(&target), records(id, &[]));

    // Lose the HTTP answer after sending the whole request. Observe the save
    // in the read API before retrying the POST with the same id.
    let mut socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(socket, "POST /{}{route} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nTailscale-User-Login: me@example.com\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}", web.prefix, payload.to_string().len()).unwrap();
    socket.shutdown(std::net::Shutdown::Write).unwrap();
    drop(socket);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let result = get(&target);
        if result == records(id, std::slice::from_ref(&first_reply)) {
            break;
        }
        assert!(Instant::now() < deadline, "{result:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        post(&payload),
        (200, json!({"machine": "this", "reply": first_reply}))
    );
    assert_eq!(
        get(&target),
        records(id, std::slice::from_ref(&first_reply))
    );
    payload["replyId"] = json!("r2");
    payload["text"] = json!("Second reply.");
    let mut second_reply = payload.clone();
    second_reply.as_object_mut().unwrap().remove("machine");
    assert_eq!(
        post(&payload),
        (200, json!({"machine": "this", "reply": second_reply}))
    );
    let ordered = [first_reply, second_reply];
    assert_eq!(get(&target), records(id, &ordered));
    // Use a fresh observer, without the earlier role-change broadcast queued.
    let relay = scratch.client();
    assert_assignment_replies(&relay, &bot, id, &ordered);
    assert_eq!(get(&list(&bot, &second["id"])), records(&second["id"], &[]));
    assert_assignment_list(&relay, &bot, &[first, second]);
    assert_assignment_list(&relay, &other, &[]);
    assert_eq!(
        bot_request(&relay, &json!({"type": "list"})),
        json!({"type": "sessions", "sessions": []})
    );
}

#[test]
fn phone_workspace_catalog_is_ordered_read_only_and_owner_only() {
    let scratch = Scratch::new("wcat");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let desktop = scratch.project().join("isolated-app");
    std::fs::create_dir(&desktop).unwrap();
    let catalog = desktop.join("workspaces.json");
    let saved = json!({
        "version": 1, "current": 2, "settings": "private", "token": "private",
        "workspaces": [
            {"root": "/synthetic/z", "name": "Zulu alias", "badge": {"color": "teal", "icon": "cat"}, "tabs": []},
            {"root": "/synthetic/a", "name": "Alpha", "tabs": [{"session": "private"}]},
            {"root": "/synthetic/c", "name": "Café", "badge": {"color": "future"}, "active_tab": 0},
            {"root": "/synthetic/b", "name": "Beta", "badge": {"color": null}}
        ]
    })
    .to_string();
    std::fs::write(&catalog, &saved).unwrap();
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("HOME", scratch.project())
        .env("XDG_DATA_HOME", scratch.project().join("xdg-data"))
        .env("GENTLE_SHELL_GPUI_DATA_DIR", &desktop)
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    let phone = (port, web.prefix.as_str());
    let route = "/api/workspaces";
    let owner = Some("me@example.com");
    let get = |target| http(phone, "GET", target, owner, None);

    assert_eq!(
        http((port, "wrong"), "GET", route, owner, None),
        (404, json!({"error": "not found"}))
    );
    assert_eq!(
        http(phone, "GET", route, None, None),
        (
            403,
            json!({"error": "phone access answers through tailscale serve, to this machine's owner"})
        )
    );
    assert_eq!(
        http(phone, "GET", route, Some("other@example.com"), None),
        (
            403,
            json!({"error": "other@example.com is not this machine's owner in Tailscale"})
        )
    );
    assert_eq!(
        http(phone, "POST", route, owner, Some(&json!({}))),
        (405, json!({"error": "that method is not served there"}))
    );
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);

    let expected = (
        200,
        json!({"owner": "desktop", "workspaces": [
            {"root": "/synthetic/z", "name": "Zulu alias", "color": "teal"},
            {"root": "/synthetic/a", "name": "Alpha", "color": "info"},
            {"root": "/synthetic/c", "name": "Café", "color": "success"},
            {"root": "/synthetic/b", "name": "Beta", "color": "purple"}
        ]}),
    );
    assert_eq!(get(route), expected);
    assert_eq!(
        get("/api/workspaces?machine=other&path=missing.json"),
        expected
    );
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);

    std::fs::write(&catalog, r#"{"workspaces":[]}"#).unwrap();
    assert_eq!(
        get(route),
        (200, json!({"owner": "desktop", "workspaces": []}))
    );

    // Sessions report their canonical folder; the saved root stays as it is.
    let folder = scratch.project().join("linked folder");
    std::fs::create_dir(&folder).unwrap();
    let link = scratch.project().join("link");
    std::os::unix::fs::symlink(&folder, &link).unwrap();
    std::fs::write(
        &catalog,
        json!({"workspaces":[{"root": link, "name": "Linked", "badge": {"color": "teal"}}]})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        get(route),
        (
            200,
            json!({"owner": "desktop", "workspaces": [{
                "root": link, "name": "Linked", "color": "teal",
                "cwd": folder.canonicalize().unwrap()
            }]})
        )
    );

    for malformed in [
        r#"{"workspaces": "private""#,
        r#"{"workspaces":[{"root":"/synthetic/secret","name":false}]}"#,
        "{}",
    ] {
        std::fs::write(&catalog, malformed).unwrap();
        assert_eq!(
            get(route),
            (503, json!({"error": "workspace catalog is unavailable"}))
        );
        assert_eq!(std::fs::read_to_string(&catalog).unwrap(), malformed);
    }
    // A missing file is a host without the app; an unreadable one is not.
    std::fs::rename(&catalog, desktop.join("saved-fixture.json")).unwrap();
    assert_eq!(
        get(route),
        (200, json!({"owner": "server", "workspaces": []}))
    );
    assert!(!catalog.exists());
    std::fs::create_dir(&catalog).unwrap();
    assert_eq!(
        get(route),
        (503, json!({"error": "workspace catalog is unavailable"}))
    );
    assert!(catalog.is_dir());
}

#[test]
fn phone_workspace_rename_requires_the_owner_and_sends_one_guarded_request() {
    use std::io::{BufRead as _, BufReader, ErrorKind, Write as _};
    use std::net::TcpListener;

    let scratch = Scratch::new("wren");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let desktop = scratch.project().join("isolated-app");
    std::fs::create_dir(&desktop).unwrap();
    let catalog = desktop.join("workspaces.json");
    let saved = r#"{"workspaces":[{"name":"Before","root":"/synthetic/private"}]}"#;
    std::fs::write(&catalog, saved).unwrap();
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("HOME", scratch.project())
        .env("XDG_DATA_HOME", scratch.project().join("xdg-data"))
        .env("GENTLE_SHELL_GPUI_DATA_DIR", &desktop)
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    let phone = (port, web.prefix.as_str());
    let route = "/api/workspaces/rename";
    let owner = Some("me@example.com");
    let body = json!({"name":"Before", "root":"/synthetic/private", "newName":"After"});
    let rename = || http(phone, "POST", route, owner, Some(&body));
    let unavailable = (
        503,
        json!({"error":"Desktop is unavailable for workspace rename"}),
    );
    assert_eq!(
        rename(),
        unavailable,
        "no Desktop record, so nothing was sent"
    );

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let record = desktop.join("instance.json");
    let address = listener.local_addr().unwrap();
    std::fs::write(
        &record,
        json!({"port":address.port(), "token":"fixture-secret", "pid":std::process::id()})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        http((port, "wrong"), "POST", route, owner, Some(&body)),
        (404, json!({"error":"not found"}))
    );
    assert_eq!(
        http(phone, "POST", route, None, Some(&body)),
        (
            403,
            json!({"error":"phone access answers through tailscale serve, to this machine's owner"})
        )
    );
    assert_eq!(
        http(phone, "POST", route, Some("other@example.com"), Some(&body)),
        (
            403,
            json!({"error":"other@example.com is not this machine's owner in Tailscale"})
        )
    );
    for (host, extra, reason) in [
        (
            "off-host.invalid",
            "",
            "phone access answers only as this machine or its own tailnet name",
        ),
        (
            "127.0.0.1",
            "Origin: https://off-host.invalid\r\n",
            "phone access answers only its own pages",
        ),
    ] {
        let answer = raw(
            port,
            &format!(
                "POST /{}{route} HTTP/1.1\r\nHost: {host}\r\nTailscale-User-Login: me@example.com\r\n{extra}\r\n",
                web.prefix
            ),
        );
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"error":reason})
        );
    }
    for invalid in [
        json!({"name":"Before", "root":"/synthetic/private"}),
        json!({"name":"Before", "root":5, "newName":"After"}),
        json!({"name":"Before", "root":"/synthetic/private", "newName":"After", "machine":"off-host"}),
    ] {
        assert_eq!(
            http(phone, "POST", route, owner, Some(&invalid)),
            (400, json!({"error":"invalid workspace rename"}))
        );
    }
    assert_eq!(
        http(
            phone,
            "POST",
            &format!("{route}?machine=off-host"),
            owner,
            Some(&body)
        ),
        (400, json!({"error":"invalid workspace rename"}))
    );
    assert_eq!(
        http(phone, "GET", route, owner, None),
        (405, json!({"error":"that method is not served there"}))
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    listener.set_nonblocking(false).unwrap();
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);

    let replies = [Some("renamed"), Some("invalid"), Some("conflict"), None];
    let fixture = std::thread::spawn(move || {
        for reply in replies {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({
                    "token":"fixture-secret",
                    "workspace":{
                        "command":"rename_guarded", "name":"Before",
                        "root":"/synthetic/private", "newName":"After"
                    }
                })
            );
            if let Some(reply) = reply {
                writeln!(socket, "\"{reply}\"").unwrap();
            }
        }
        listener
    });
    for expected in [
        (200, json!({"ok":true})),
        (400, json!({"error":"invalid workspace rename"})),
        (
            409,
            json!({"error":"workspace rename conflicts with Desktop state"}),
        ),
        (504, json!({"error":"workspace rename outcome is unknown"})),
    ] {
        assert_eq!(rename(), expected);
        assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);
    }
    let listener = fixture.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    drop(listener);
    assert_eq!(
        rename(),
        unavailable,
        "record exists, but connect failed before sending"
    );
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);
    assert!(!scratch.0.join("state/workspaces.json").exists());
}

#[test]
fn phone_workspace_create_uses_one_typed_host_request_and_returns_the_selected_workspace() {
    use std::io::{BufRead as _, BufReader, ErrorKind, Write as _};
    use std::net::TcpListener;

    let scratch = Scratch::new("wcreate");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let desktop = scratch.project().join("isolated-app");
    std::fs::create_dir(&desktop).unwrap();
    let catalog = desktop.join("workspaces.json");
    let saved = r#"{"workspaces":[{"name":"Before","root":"/synthetic/private"}]}"#;
    std::fs::write(&catalog, saved).unwrap();
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("HOME", scratch.project())
        .env("XDG_DATA_HOME", scratch.project().join("xdg-data"))
        .env("GENTLE_SHELL_GPUI_DATA_DIR", &desktop)
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    let phone = (port, web.prefix.as_str());
    let route = "/api/workspaces/create";
    let owner = Some("me@example.com");
    let name = json!({"name":"Personal"});
    let root = json!({"root":"/synthetic/alias"});
    let create = |body: &Value| http(phone, "POST", route, owner, Some(body));
    let unavailable = (
        503,
        json!({"error":"Desktop is unavailable for workspace creation"}),
    );
    assert_eq!(create(&name), unavailable);

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    std::fs::write(
        desktop.join("instance.json"),
        json!({"port":address.port(), "token":"fixture-secret", "pid":std::process::id()})
            .to_string(),
    )
    .unwrap();
    assert_eq!(
        http((port, "wrong"), "POST", route, owner, Some(&name)),
        (404, json!({"error":"not found"}))
    );
    assert_eq!(
        http(phone, "POST", route, None, Some(&name)),
        (
            403,
            json!({"error":"phone access answers through tailscale serve, to this machine's owner"})
        )
    );
    assert_eq!(
        http(phone, "POST", route, Some("other@example.com"), Some(&name)),
        (
            403,
            json!({"error":"other@example.com is not this machine's owner in Tailscale"})
        )
    );
    for (host, extra, reason) in [
        (
            "off-host.invalid",
            "",
            "phone access answers only as this machine or its own tailnet name",
        ),
        (
            "127.0.0.1",
            "Origin: https://off-host.invalid\r\n",
            "phone access answers only its own pages",
        ),
    ] {
        let answer = raw(
            port,
            &format!(
                "POST /{}{route} HTTP/1.1\r\nHost: {host}\r\nTailscale-User-Login: me@example.com\r\n{extra}\r\n",
                web.prefix
            ),
        );
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 403 "), "{head}");
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"error":reason})
        );
    }
    let invalid = (400, json!({"error":"invalid workspace creation"}));
    for body in [
        json!({}),
        json!({"name":"Personal", "root":"/synthetic/alias"}),
        json!({"name":"Personal", "root":null}),
        json!({"root":8}),
        json!({"root":"/synthetic/alias", "machine":"other"}),
    ] {
        assert_eq!(create(&body), invalid);
    }
    assert_eq!(
        http(
            phone,
            "POST",
            &format!("{route}?machine=other"),
            owner,
            Some(&name)
        ),
        invalid
    );
    assert_eq!(
        http(phone, "GET", route, owner, None),
        (405, json!({"error":"that method is not served there"}))
    );
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    listener.set_nonblocking(false).unwrap();
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);

    let chosen = json!({"name":"First alias", "root":"/synthetic/canonical/long-enough-to-exceed-the-old-rename-reply-limit"});
    let confirmed = json!({"name":"Personal", "root":"/synthetic/focused"});
    let scripted = [
        (name.clone(), Some(json!({"selected": confirmed}))),
        (root.clone(), Some(json!({"selected": chosen}))),
        (root.clone(), Some(json!("invalid"))),
        (name.clone(), Some(json!("conflict"))),
        (name.clone(), Some(json!("unavailable"))),
        (name.clone(), Some(json!("renamed"))),
        (name.clone(), None),
    ];
    let fixture = std::thread::spawn(move || {
        for (mut body, reply) in scripted {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            body["command"] = json!("create_guarded");
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"token":"fixture-secret", "workspace":body})
            );
            if let Some(reply) = reply {
                writeln!(socket, "{reply}").unwrap();
            }
        }
        listener
    });
    let unknown = (
        504,
        json!({"error":"workspace creation outcome is unknown"}),
    );
    for (body, expected) in [
        (&name, (200, confirmed)),
        (&root, (200, chosen)),
        (&root, invalid),
        (
            &name,
            (
                409,
                json!({"error":"workspace creation conflicts with Desktop state"}),
            ),
        ),
        (&name, unavailable.clone()),
        (&name, unknown.clone()),
        (&name, unknown),
    ] {
        assert_eq!(create(body), expected);
        assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);
    }
    let listener = fixture.join().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    drop(listener);
    assert_eq!(create(&name), unavailable);
    let folder = json!({"root": scratch.project()});
    assert_eq!(create(&folder), unavailable, "a closed app stays the owner");
    assert_eq!(std::fs::read_to_string(&catalog).unwrap(), saved);
    assert!(!scratch.0.join("state/workspaces.json").exists());
}

#[test]
fn phone_workspace_catalog_and_writes_do_not_reach_the_default_desktop_with_an_isolated_server() {
    let scratch = Scratch::new("wiso");
    let home = scratch.project();
    let xdg = home.join("xdg-data");
    let desktop = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        xdg.clone()
    }
    .join("gentle-shell-gpui");
    std::fs::create_dir_all(&desktop).unwrap();
    let fixture = r#"{"workspaces":[{"root":"/synthetic/private","name":"Private"}]}"#;
    let catalog = desktop.join("workspaces.json");
    std::fs::write(&catalog, fixture).unwrap();
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    std::fs::write(
        desktop.join("instance.json"),
        json!({
            "port":listener.local_addr().unwrap().port(),
            "token":"isolated-fixture",
            "pid":std::process::id()
        })
        .to_string(),
    )
    .unwrap();

    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .env("HOME", home)
        .env("XDG_DATA_HOME", &xdg)
        .env_remove("GENTLE_SHELL_GPUI_DATA_DIR")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    assert_eq!(
        http((port, &web.prefix), "GET", "/api/workspaces", None, None),
        (200, json!({"owner": "server", "workspaces": []}))
    );
    assert_eq!(
        http(
            (port, &web.prefix),
            "POST",
            "/api/workspaces/rename",
            None,
            Some(&json!({"name":"Private", "root":"/synthetic/private", "newName":"Other"})),
        ),
        (
            409,
            json!({"error":"workspace rename conflicts with the saved workspaces"})
        )
    );
    assert_eq!(
        http(
            (port, &web.prefix),
            "POST",
            "/api/workspaces/create",
            None,
            Some(&json!({"name":"Other"})),
        ),
        (
            409,
            json!({"error":"without the desktop app a workspace needs a folder"})
        )
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(std::fs::read_to_string(catalog).unwrap(), fixture);
}

/// Phone access on a host whose desktop data folder, `desktop`, has no
/// saved workspaces, for `--web-local` requests.
fn headless_host(scratch: &Scratch, desktop: &Path) -> (u16, String) {
    headless_host_from(scratch.command("start"), scratch, desktop)
}

/// [`headless_host`], started by `start`.
fn headless_host_from(mut start: Command, scratch: &Scratch, desktop: &Path) -> (u16, String) {
    let port = free_port();
    let started = start
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .env("GENTLE_SHELL_GPUI_DATA_DIR", desktop)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!((web.on, web.error), (true, None));
    (port, web.prefix)
}

#[test]
fn phone_workspaces_on_a_host_without_the_app_are_kept_by_the_server() {
    use std::os::unix::fs::PermissionsExt as _;

    let scratch = Scratch::new("whead");
    let project = scratch.project().canonicalize().unwrap();
    let desktop = project.join("no-app");
    let catalog = scratch.0.join("state/workspaces.json");
    let (port, prefix) = headless_host(&scratch, &desktop);
    let list = || http((port, &prefix), "GET", "/api/workspaces", None, None);
    let post = |action: &str, body: Value| {
        let target = format!("/api/workspaces/{action}");
        http((port, &prefix), "POST", &target, None, Some(&body))
    };
    assert_eq!(list(), (200, json!({"owner": "server", "workspaces": []})));

    // Only an existing absolute folder can be saved.
    let shop = project.join("Shop");
    let other = project.join("other/shop");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let file = project.join("file");
    std::fs::write(&file, "").unwrap();
    for root in [
        json!("relative"),
        json!(project.join("missing")),
        json!(file),
    ] {
        assert_eq!(
            post("create", json!({"root": root})),
            (400, json!({"error": "invalid workspace creation"}))
        );
    }
    assert_eq!(
        post("create", json!({"name": "Shop"})),
        (
            409,
            json!({"error": "without the desktop app a workspace needs a folder"})
        )
    );
    assert!(!catalog.exists(), "nothing refused is saved");

    let link = project.join("link");
    std::os::unix::fs::symlink(&shop, &link).unwrap();
    let saved = (200, json!({"name": "Shop", "root": shop}));
    assert_eq!(post("create", json!({"root": link})), saved);
    let mode = std::fs::metadata(&catalog).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let once = std::fs::read(&catalog).unwrap();
    assert_eq!(post("create", json!({"root": shop})), saved);
    assert_eq!(std::fs::read(&catalog).unwrap(), once);
    assert_eq!(
        post("create", json!({"root": other})),
        (200, json!({"name": "shop 2", "root": other}))
    );
    let rows = || {
        let (status, body) = list();
        assert_eq!((status, &body["owner"]), (200, &json!("server")));
        let rows = body["workspaces"].as_array().unwrap().clone();
        assert!(rows.iter().all(|row| row["color"].is_string()), "{rows:?}");
        rows.iter()
            .map(|row| json!([row["name"], row["root"]]))
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(), [json!(["Shop", shop]), json!(["shop 2", other])]);

    let rename = |name: &str, root: &Path, new: &str| {
        post(
            "rename",
            json!({"name": name, "root": root, "newName": new}),
        )
    };
    let before = std::fs::read(&catalog).unwrap();
    for invalid in ["", " Store", "Sto\nre"] {
        assert_eq!(
            rename("Shop", &shop, invalid),
            (400, json!({"error": "invalid workspace rename"}))
        );
    }
    for (name, root, new) in [
        ("shop", &shop, "Store"),
        ("Shop", &other, "Store"),
        ("Shop", &link, "Store"),
        ("Shop", &shop, "SHOP 2"),
    ] {
        assert_eq!(
            rename(name, root, new),
            (
                409,
                json!({"error": "workspace rename conflicts with the saved workspaces"})
            )
        );
    }
    assert_eq!(std::fs::read(&catalog).unwrap(), before);
    assert_eq!(rename("Shop", &shop, "SHOP"), (200, json!({"ok": true})));
    assert_eq!(rename("SHOP", &shop, "Store"), (200, json!({"ok": true})));
    assert_eq!(rows(), [json!(["Store", shop]), json!(["shop 2", other])]);

    let kept = std::fs::read(&catalog).unwrap();

    // The app, once it keeps workspaces here, is their only owner.
    std::fs::create_dir(&desktop).unwrap();
    let app = desktop.join("workspaces.json");
    for (text, status) in [(r#"{"workspaces":[]}"#, 200), (r#"{"workspaces":"#, 503)] {
        std::fs::write(&app, text).unwrap();
        let (listed, body) = list();
        assert_eq!(listed, status);
        if status == 200 {
            assert_eq!(body, json!({"owner": "desktop", "workspaces": []}));
        }
        assert_eq!(post("create", json!({"root": project})).0, 503);
        assert_eq!(rename("Store", &shop, "Lost").0, 503);
        assert_eq!(std::fs::read_to_string(&app).unwrap(), text);
        assert_eq!(std::fs::read(&catalog).unwrap(), kept);
    }
}

/// What the phone tells a host's own failure from the desktop app's by.
const OWN_CATALOG_FAILED: &str =
    "the server keeps the workspaces here and could not read or save them";

#[test]
fn a_failed_save_of_the_servers_workspaces_is_said_and_keeps_what_was_saved() {
    use std::os::unix::process::CommandExt as _;

    const LIMIT: usize = 1 << 20;
    let scratch = Scratch::new("wfull");
    let project = scratch.project().canonicalize().unwrap();
    let new = project.join("new");
    std::fs::create_dir(&new).unwrap();
    let mut start = scratch.command("start");
    // No file of the server may grow past LIMIT: a write that fails for any
    // user, root included, where a folder's permissions would not stop root.
    unsafe {
        start.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: LIMIT as libc::rlim_t,
                rlim_max: LIMIT as libc::rlim_t,
            };
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let (port, prefix) = headless_host_from(start, &scratch, &project.join("no-app"));
    let catalog = scratch.0.join("state/workspaces.json");
    let kept = json!({"workspaces": [
        {"name": "Shop", "root": project},
        {"name": "x".repeat(LIMIT), "root": "/synthetic/long"}
    ]})
    .to_string();
    std::fs::write(&catalog, &kept).unwrap();
    for (action, body) in [
        ("create", json!({"root": new})),
        (
            "rename",
            json!({"name": "Shop", "root": project, "newName": "Lost"}),
        ),
    ] {
        let target = format!("/api/workspaces/{action}");
        assert_eq!(
            http((port, &prefix), "POST", &target, None, Some(&body)),
            (503, json!({"error": OWN_CATALOG_FAILED})),
            "{action}"
        );
        assert!(std::fs::read_to_string(&catalog).unwrap() == kept);
    }
    let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
    let said = log.matches("could not save the workspaces: ").count();
    assert_eq!(said, 2, "{log}");
}

#[test]
fn an_app_that_has_saved_no_workspaces_yet_still_keeps_them() {
    let scratch = Scratch::new("wnew");
    let project = scratch.project().canonicalize().unwrap();
    let desktop = project.join("new-app");
    std::fs::create_dir_all(&desktop).unwrap();
    // What the app leaves when it opens; nothing listens there.
    let instance = json!({"port": 1, "token": "t", "pid": 1}).to_string();
    std::fs::write(desktop.join("instance.json"), instance).unwrap();
    let (port, prefix) = headless_host(&scratch, &desktop);
    let body = json!({"root": project});
    let create = "/api/workspaces/create";
    assert_eq!(
        http((port, &prefix), "POST", create, None, Some(&body)).0,
        503
    );
    assert!(!scratch.0.join("state/workspaces.json").exists());
}

#[test]
fn a_corrupt_server_workspace_catalog_is_refused_and_never_replaced() {
    let scratch = Scratch::new("wbad");
    let project = scratch.project().canonicalize().unwrap();
    let (port, prefix) = headless_host(&scratch, &project.join("no-app"));
    let catalog = scratch.0.join("state/workspaces.json");
    let log = scratch.0.join("state/server.log");
    for (text, reason) in [
        ("{", "is not valid JSON: EOF while parsing"),
        ("{}", "is not a list of workspaces"),
        (
            r#"{"workspaces":[{"name":"Shop"}]}"#,
            "has a workspace without a name and a root",
        ),
    ] {
        std::fs::write(&catalog, text).unwrap();
        for (method, target, body) in [
            ("GET", "/api/workspaces", None),
            (
                "POST",
                "/api/workspaces/create",
                Some(json!({"root": project})),
            ),
            (
                "POST",
                "/api/workspaces/rename",
                Some(json!({"name": "Shop", "root": project, "newName": "Store"})),
            ),
        ] {
            assert_eq!(
                http((port, &prefix), method, target, None, body.as_ref()),
                (503, json!({"error": OWN_CATALOG_FAILED})),
                "{method} {target} with {text}"
            );
        }
        let log = std::fs::read_to_string(&log).unwrap();
        // The state folder is named as the server was given it.
        let said = format!(
            "could not read the workspaces: {} {reason}",
            catalog.display()
        );
        assert_eq!(log.matches(&said).count(), 3, "{said} in {log}");
        assert_eq!(std::fs::read_to_string(&catalog).unwrap(), text);
    }
}

#[test]
fn workspaces_created_at_once_on_a_host_without_the_app_are_all_kept() {
    let scratch = Scratch::new("wmany");
    let project = scratch.project().canonicalize().unwrap();
    let (port, prefix) = headless_host(&scratch, &project.join("no-app"));
    let phone = (port, prefix.as_str());
    std::thread::scope(|scope| {
        for n in 0..12 {
            let root = project.join(format!("p{n}"));
            std::fs::create_dir(&root).unwrap();
            scope.spawn(move || {
                let body = json!({"root": root});
                let target = "/api/workspaces/create";
                let (status, _) = http(phone, "POST", target, None, Some(&body));
                assert_eq!(status, 200);
            });
        }
    });
    let (_, body) = http(phone, "GET", "/api/workspaces", None, None);
    assert_eq!(body["workspaces"].as_array().unwrap().len(), 12);
}

/// Through `tailscale serve`, only this machine's owner in Tailscale gets
/// in; without its header, nobody unless `--web-local`; never a page that
/// names another host.
#[test]
fn phone_access_lets_in_only_the_owner_through_tailscale_serve() {
    let scratch = Scratch::new("webauth");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());

    // The API without the prefix: nothing there, even for the owner.
    let owner = Some("me@example.com");
    let (status, _) = http((port, "api"), "GET", "/browse", owner, None);
    assert_eq!(status, 404);
    let browse = "/api/browse?machine=this";
    let (status, refused) = http(phone, "GET", browse, Some("user8@example.com"), None);
    assert_eq!(status, 403);
    assert_eq!(
        refused["error"],
        "user8@example.com is not this machine's owner in Tailscale"
    );
    let (status, _) = http(phone, "GET", browse, None, None);
    assert_eq!(status, 403);
    assert_eq!(http(phone, "GET", "/", None, None).0, 403);
    let (status, folder) = http(phone, "GET", browse, Some("me@example.com"), None);
    assert_eq!((status, &folder["type"]), (200, &json!("folder")));

    // A page elsewhere renamed to loopback is not this machine.
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        socket,
        "GET /{}{browse} HTTP/1.1\r\nHost: evil.example:{port}\r\n\
         Tailscale-User-Login: me@example.com\r\n\r\n",
        web.prefix
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");

    // Named as this machine on its tailnet, as tailscale serve does: in;
    // as another machine of the tailnet: not.
    let named = |host: &str| {
        raw(
            port,
            &format!(
                "GET /{}{browse} HTTP/1.1\r\nHost: {host}\r\n\
                 Tailscale-User-Login: me@example.com\r\n\r\n",
                web.prefix
            ),
        )
    };
    let answer = named("box.tail1234.ts.net");
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let answer = named("other.tail1234.ts.net");
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
}

/// A request a page of another site could send is refused before it does
/// anything: a body that isn't JSON, or another site's `Origin` or
/// `Sec-Fetch-Site`; a body is read only once the head is let in, and only
/// with a `Content-Length`.
#[test]
fn phone_access_refuses_what_a_page_elsewhere_sends_and_reads_a_body_only_once_let_in() {
    let scratch = Scratch::new("webcsrf");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let body = json!({"machine": "this", "cwd": project}).to_string();
    let open = |headers: &str| {
        raw(
            port,
            &format!(
                "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}\
                 Content-Length: {}\r\n\r\n{body}",
                web.prefix,
                body.len()
            ),
        )
    };
    let started = || {
        let listed = list(&scratch, true);
        assert!(listed.status.success(), "{listed:?}");
        serde_json::from_slice::<Value>(&listed.stdout).unwrap()
    };
    let json = "Content-Type: application/json\r\n";

    // A form's text/plain, which a page elsewhere sends without asking.
    let answer = open("Content-Type: text/plain\r\n");
    assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
    let answer = open("");
    assert!(answer.starts_with("HTTP/1.1 415"), "{answer}");
    // Another site's page.
    let answer = open(&format!("{json}Origin: https://evil.example\r\n"));
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    let answer = open(&format!("{json}Sec-Fetch-Site: cross-site\r\n"));
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert_eq!(started(), json!([]), "no agent started");
    // A link from elsewhere still opens the app: a GET changes nothing.
    let page = raw(
        port,
        &format!(
            "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nSec-Fetch-Site: cross-site\r\n\r\n",
            web.prefix
        ),
    );
    assert!(page.starts_with("HTTP/1.1 200"), "{page}");

    // A body sent in chunks, with no Content-Length.
    let answer = raw(
        port,
        &format!(
            "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{json}\
             Transfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            web.prefix,
            body.len()
        ),
    );
    assert!(answer.starts_with("HTTP/1.1 411"), "{answer}");
    // Refused from its head: its body, never sent, isn't waited for.
    let answer = raw(
        port,
        &format!(
            "POST /{}/api/open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{json}\
             Tailscale-User-Login: you@example.com\r\nContent-Length: 1000\r\n\r\n",
            web.prefix
        ),
    );
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert_eq!(started(), json!([]), "no agent started");

    // Its own page.
    let answer = open(&format!("{json}Origin: http://127.0.0.1:{port}\r\n"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_eq!(started().as_array().unwrap().len(), 1);
}

/// A request must arrive whole within the deadline, however slowly it
/// trickles, and only so many connections are served at once.
#[test]
fn phone_access_drops_a_request_that_trickles_and_caps_its_connections() {
    use std::io::Write as _;
    let scratch = Scratch::new("webcap");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let get = format!(
        "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
        web.prefix
    );

    // 64 connections that say nothing hold every place: one more is closed.
    let held: Vec<std::net::TcpStream> = (0..64)
        .map(|_| std::net::TcpStream::connect(("127.0.0.1", port)).unwrap())
        .collect();
    let answer = raw(port, &get);
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
    drop(held);
    let mut tries = 0;
    while !raw(port, &get).starts_with("HTTP/1.1 200") {
        tries += 1;
        assert!(tries < 100, "served again once they left");
        std::thread::sleep(Duration::from_millis(100));
    }

    // A head sent a header a second never completes in time.
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let head = format!(
        "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n",
        web.prefix
    );
    let _ = socket.write_all(head.as_bytes());
    for n in 0..12 {
        std::thread::sleep(Duration::from_secs(1));
        let _ = socket.write_all(format!("X-Slow: {n}\r\n").as_bytes());
    }
    let _ = socket.write_all(b"\r\n");
    let mut answer = Vec::new();
    let _ = std::io::Read::read_to_end(&mut socket, &mut answer);
    let answer = String::from_utf8_lossy(&answer);
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
}

/// `gentle-shell-server phone-url` says how the phone reaches this machine
/// (the `tailscale serve` command with the secret prefix, then the address
/// to open), or why it can't; `status` only says that it serves, never the
/// prefix.
#[test]
fn phone_url_says_how_the_phone_reaches_this_machine_or_why_not() {
    let scratch = Scratch::new("phoneurl");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let phone_url = || {
        scratch
            .command("phone-url")
            .env("GENTLE_SHELL_TAILSCALE", &tailscale)
            .output()
            .unwrap()
    };
    let status = || {
        let status = scratch.command("status").output().unwrap();
        assert!(status.status.success(), "{status:?}");
        String::from_utf8_lossy(&status.stdout).into_owned()
    };
    let refused = |output: std::process::Output, why: &str| {
        assert!(!output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(why), "{said}");
    };

    // No server: it says so and doesn't start one.
    refused(phone_url(), "no server runs here");
    assert!(status().starts_with("not running"));

    // Switched on, but this machine isn't the host.
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    refused(
        phone_url(),
        "phone access is not serving: this machine isn't the host",
    );
    assert!(
        status().contains("\nphone access: not serving (this machine isn't the host"),
        "{}",
        status()
    );

    // The host serves it: the command with the prefix, then the address.
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    assert_eq!(prefix.len(), 64);
    let url = phone_url();
    assert!(url.status.success(), "{url:?}");
    assert_eq!(
        String::from_utf8_lossy(&url.stdout),
        format!(
            "Run this once on this machine:\n  \
             tailscale serve --bg http://127.0.0.1:{port}/{prefix}\n\
             Then open https://box.tail1234.ts.net/ on your phone, on the same tailnet, \
             signed in to Tailscale as this machine's owner.\n"
        )
    );
    let said = status();
    assert!(
        said.contains(
            "\nphone access: serving; `gentle-shell-server phone-url` says how to reach it\n"
        ),
        "{said}"
    );
    assert!(!said.contains(&prefix), "{said}");

    // Switched off.
    client.send(&relay::web(Some(false))).unwrap();
    web_of(&client);
    refused(phone_url(), "phone access is off");
    assert!(!status().contains("phone access"));
}

/// Phone access behind the owner's own proxy: the options set it (kept
/// across a restart, shown in `hosting`), only the owner named by the
/// proxy's header gets in, a `web` message changes it while serving, with a
/// new prefix once it lets another owner in, and `phone-url` says where the
/// proxy forwards to.
#[test]
fn phone_access_behind_the_owners_proxy_is_set_kept_changed_and_told_by_phone_url() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webproxy");
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch.command("start").args(extra).output().unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    // An invalid combination fails before anything starts.
    let wrong = scratch
        .command("start")
        .arg("--web-bind=0.0.0.0")
        .output()
        .unwrap();
    assert!(!wrong.status.success(), "{wrong:?}");
    assert!(
        String::from_utf8_lossy(&wrong.stderr).contains("the bind address can't be a wildcard"),
        "{wrong:?}"
    );

    start(&[
        format!("--web={port}"),
        "--web-bind=127.0.0.1".into(),
        "--web-identity-header=X-Auth-Email".into(),
        "--web-owner=me@example.com".into(),
        "--web-host=Phone.Example.com".into(),
    ]);
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    let proxy = WebProxy {
        bind: Some("127.0.0.1".parse().unwrap()),
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("me@example.com".into()),
        host: Some("phone.example.com".into()),
        ..WebProxy::default()
    };
    assert_eq!(
        (web.on, web.error.clone(), web.proxy.clone()),
        (true, None, proxy.clone())
    );
    let prefix = web.prefix;
    let ask = |host: &str, header: &str| {
        raw(
            port,
            &format!("GET /{prefix}/ HTTP/1.1\r\nHost: {host}\r\n{header}\r\n"),
        )
    };
    let status = |answer: String| answer.lines().next().unwrap_or_default().to_string();
    assert!(status(ask("phone.example.com", "X-Auth-Email: ME@example.com\r\n")).contains(" 200"),);
    assert!(
        status(ask(
            "phone.example.com",
            "X-Auth-Email: you@example.com\r\n"
        ))
        .contains(" 403")
    );
    // Tailscale's header is ignored, and without the proxy's, nobody gets in.
    assert!(
        status(ask(
            "phone.example.com",
            "Tailscale-User-Login: me@example.com\r\n"
        ))
        .contains(" 403")
    );
    assert!(status(ask("phone.example.com", "")).contains(" 403"));

    // phone-url: where the proxy forwards to, and the public address.
    let url = scratch.command("phone-url").output().unwrap();
    assert!(url.status.success(), "{url:?}");
    assert_eq!(
        String::from_utf8_lossy(&url.stdout),
        format!(
            "Forward https://phone.example.com/{prefix}/ on your reverse proxy to \
             http://127.0.0.1:{port}/{prefix}/\n\
             Then open https://phone.example.com/{prefix}/ on your phone, signed in through \
             your proxy as the owner.\n"
        )
    );

    // Another header and owner while serving: it serves again, under another
    // prefix, and nothing under the old one.
    let other = WebProxy {
        identity_header: Some("X-Other".into()),
        owner: Some("you@example.com".into()),
        ..proxy.clone()
    };
    client.send(&relay::web_proxy(&other)).unwrap();
    let web = web_of(&client);
    assert_eq!((web.prefix.len(), web.proxy.clone()), (64, other.clone()));
    assert_ne!(web.prefix, prefix);
    assert!(status(ask("phone.example.com", "X-Auth-Email: me@example.com\r\n")).contains(" 404"));
    assert!(status(ask("phone.example.com", "X-Other: you@example.com\r\n")).contains(" 404"));
    let prefix = web.prefix;
    let ask = |host: &str, header: &str| {
        raw(
            port,
            &format!("GET /{prefix}/ HTTP/1.1\r\nHost: {host}\r\n{header}\r\n"),
        )
    };
    assert!(status(ask("phone.example.com", "X-Auth-Email: me@example.com\r\n")).contains(" 403"));
    assert!(status(ask("phone.example.com", "X-Other: you@example.com\r\n")).contains(" 200"));
    // An invalid one is refused and changes nothing.
    client
        .send(&json!({"type": "web", "proxy": {"owner": "x@example.com"}}))
        .unwrap();
    let refused = plain::first_message(&client, Duration::from_secs(10)).unwrap();
    assert_eq!(refused["type"], "error", "{refused}");
    client.send(&relay::web(None)).unwrap();
    assert_eq!(web_of(&client).proxy, other);

    // Kept owner-only across a restart, with no option given.
    use std::os::unix::fs::PermissionsExt as _;
    let file = scratch.0.join("state/web.json");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["owner"], "you@example.com");
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);
    start(&[]);
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    // It serves once the server has started it.
    let mut web = web_of(&client);
    for _ in 0..100 {
        if !web.prefix.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        client.send(&relay::web(None)).unwrap();
        web = web_of(&client);
    }
    assert_eq!(
        (web.prefix.as_str(), web.proxy.clone()),
        (prefix.as_str(), other)
    );

    // Back to the default: loopback, Tailscale's header.
    client
        .send(&relay::web_proxy(&WebProxy::default()))
        .unwrap();
    let web = web_of(&client);
    assert_eq!((web.prefix.len(), web.proxy), (64, WebProxy::default()));
    assert_ne!(web.prefix, prefix);
    let tailscale = "Tailscale-User-Login: me@example.com\r\n";
    assert!(status(ask(&format!("127.0.0.1:{port}"), tailscale)).contains(" 404"));
    let prefix = web.prefix;
    let ask = |host: &str, header: &str| {
        raw(
            port,
            &format!("GET /{prefix}/ HTTP/1.1\r\nHost: {host}\r\n{header}\r\n"),
        )
    };
    assert!(
        status(ask(
            &format!("127.0.0.1:{port}"),
            "Tailscale-User-Login: me@example.com\r\n"
        ))
        .contains(" 403")
    );

    // A public host with no identity header: phone-url claims no sign-in
    // through the proxy, and says who it answers to.
    let bare = WebProxy {
        host: Some("phone.example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&bare)).unwrap();
    assert_eq!(web_of(&client).proxy, bare);
    let url = scratch.command("phone-url").output().unwrap();
    assert!(url.status.success(), "{url:?}");
    assert_eq!(
        String::from_utf8_lossy(&url.stdout),
        format!(
            "Forward https://phone.example.com/{prefix}/ on your reverse proxy to \
             http://127.0.0.1:{port}/{prefix}/\n\
             Then open https://phone.example.com/{prefix}/ on your phone. With no identity \
             header it answers to this machine's owner in Tailscale, or, with --web-local, to \
             anyone your proxy forwards from this machine: then only the secret prefix and \
             your network protect it.\n"
        )
    );
}

/// `start` passes the phone access options it is given to the server it
/// starts, which keeps them in `web.json` once it owns the state: started
/// again as the service would (no proxy option), the server keeps a change
/// made since through the `web` message.
#[test]
fn start_keeps_the_proxy_options_in_web_json_so_a_restart_keeps_later_changes() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webkeep");
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch.command("start").args(extra).output().unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    start(&[
        format!("--web={port}"),
        "--web-identity-header=X-Auth-Email".into(),
        "--web-owner=me@example.com".into(),
        "--web-host=phone.example.com".into(),
    ]);
    let given = WebProxy {
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("me@example.com".into()),
        host: Some("phone.example.com".into()),
        ..WebProxy::default()
    };
    let file = scratch.0.join("state/web.json");
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        saved,
        json!({"enabled": true, "port": port, "bind": null, "trustedProxies": [],
            "identityHeader": "X-Auth-Email", "owner": "me@example.com",
            "host": "phone.example.com"})
    );
    // The server's own command line: `run`, with the options given.
    let client = scratch.client();
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    client
        .send(&exec(
            "args",
            &project,
            &["sh", "-c", "ps -o args= -p $PPID"],
            json!({}),
        ))
        .unwrap();
    let answer = exec_answer(&client);
    let args = answer["stdout"].as_str().unwrap_or_default().trim();
    assert!(
        args.ends_with(&format!(
            " run --web={port} --web-identity-header=X-Auth-Email \
             --web-owner=me@example.com --web-host=phone.example.com"
        )),
        "{answer}"
    );

    // Changed from this machine, then started again as the service would.
    let other = WebProxy {
        owner: Some("you@example.com".into()),
        ..given
    };
    client.send(&relay::web_proxy(&other)).unwrap();
    assert_eq!(web_of(&client).proxy, other);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);
    start(&[format!("--web={port}")]);
    let client = scratch.client();
    client.send(&relay::web(None)).unwrap();
    assert_eq!(web_of(&client).proxy, other);
}

/// Saved proxy settings that can't be used are not swapped for the default
/// ones: phone access doesn't serve, even with `--web-local`, and says why
/// until valid ones are saved.
#[test]
fn invalid_saved_proxy_settings_keep_phone_access_from_serving_until_saved_again() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webinvalid");
    let port = free_port();
    let file = scratch.0.join("state/web.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    // An identity header without its owner.
    let saved = json!({"enabled": true, "port": port, "identityHeader": "X-Auth-Email"});
    std::fs::write(&file, saved.to_string()).unwrap();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(
        (web.on, web.prefix.as_str(), web.error.as_deref()),
        (
            true,
            "",
            Some(
                "the saved proxy settings are invalid: an identity header and an \
                 owner go together; save them again or remove web.json"
            )
        )
    );
    // Nothing answers a request without a login from this machine.
    let get = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    let answer = std::net::TcpStream::connect(("127.0.0.1", port))
        .map(|_| raw(port, &get))
        .unwrap_or_default();
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
    // The saved settings stay as they were.
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(kept, saved);

    // Saved again, valid: it serves.
    client
        .send(&relay::web_proxy(&WebProxy::default()))
        .unwrap();
    let web = web_of(&client);
    assert_eq!((web.error.as_deref(), web.prefix.len()), (None, 64));
    assert_eq!(http((port, &web.prefix), "GET", "/", None, None).0, 200);
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(kept, json!({"enabled": true, "port": port}));
}

/// A phone access change that can't be saved, while it serves, changes
/// nothing: it serves on as it was, local clients hear why, and asked for
/// what it serves, it says it serves again.
#[test]
fn a_web_change_that_cant_be_saved_leaves_phone_access_serving_as_it_was() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webunsaved");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let serving = web_of(&client);
    assert_eq!((serving.error.as_deref(), serving.prefix.len()), (None, 64));
    // A folder where the file goes: writing it fails.
    let file = scratch.0.join("state/web.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let other = WebProxy {
        host: Some("phone.example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&other)).unwrap();
    let refused = web_of(&client);
    let error = refused.error.clone().unwrap_or_default();
    assert!(
        error.starts_with("could not save the phone access settings: "),
        "{error}"
    );
    assert_eq!(
        relay::WebStatus {
            error: None,
            ..refused
        },
        serving
    );
    assert_eq!(http((port, &serving.prefix), "GET", "/", None, None).0, 200);
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(web_of(&client), serving);
}

/// `run` with proxy options it can't save in `web.json` doesn't serve phone
/// access with them: it says why (stderr and `hosting`), leaves `web.json`
/// as it was, and the same settings sent again once it can save them are
/// saved and served.
#[test]
fn a_run_whose_proxy_options_cant_be_saved_serves_no_phone_access_until_saved() {
    use pi_rpc::remote::proxy::WebProxy;
    use std::io::BufRead as _;
    let scratch = Scratch::new("webrunsave");
    let port = free_port();
    // A folder where the file goes: writing it fails.
    let file = scratch.0.join("state/web.json");
    std::fs::create_dir_all(&file).unwrap();
    let mut server = scratch
        .command("run")
        .arg(format!("--web={port}"))
        .arg("--web-identity-header=X-Auth-Email")
        .arg("--web-owner=me@example.com")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (said, lines) = std::sync::mpsc::channel();
    let stderr = std::io::BufReader::new(server.stderr.take().unwrap());
    // Read to its end: a full pipe would stop the server.
    std::thread::spawn(move || {
        for line in stderr.lines().map_while(Result::ok) {
            let _ = said.send(line);
        }
    });
    let mut before = Vec::new();
    loop {
        let line = lines.recv_timeout(Duration::from_secs(20)).unwrap();
        if line.contains(" listening at ") {
            break;
        }
        before.push(line);
    }
    assert!(
        before
            .iter()
            .any(|line| line.starts_with("could not save the phone access settings: ")),
        "{before:?}"
    );
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    let error = web.error.clone().unwrap_or_default();
    assert!(
        error.starts_with("could not save the phone access settings: "),
        "{error}"
    );
    assert_eq!((web.on, web.port, web.prefix.as_str()), (true, port, ""));
    let get =
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Auth-Email: me@example.com\r\n\r\n");
    let answer = std::net::TcpStream::connect(("127.0.0.1", port))
        .map(|_| raw(port, &get))
        .unwrap_or_default();
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(file.is_dir());

    // The same settings again, once the file can be written.
    std::fs::remove_dir(&file).unwrap();
    let proxy = WebProxy {
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("me@example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&proxy)).unwrap();
    let web = web_of(&client);
    assert_eq!(
        (web.error.as_deref(), web.prefix.len(), web.proxy),
        (None, 64, proxy)
    );
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(
        (&saved["enabled"], &saved["port"], &saved["owner"]),
        (&json!(true), &json!(port), &json!("me@example.com"))
    );
    let get = format!(
        "GET /{}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Auth-Email: me@example.com\r\n\r\n",
        web.prefix
    );
    assert!(raw(port, &get).starts_with("HTTP/1.1 200"));
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    server.wait().unwrap();
}

/// `run --web` (no proxy option) whose switch can't be saved in `web.json`
/// doesn't switch phone access on with it: the switch stays as saved, and it
/// says why.
#[test]
fn a_run_whose_web_switch_cant_be_saved_keeps_the_saved_switch() {
    let scratch = Scratch::new("webswitchsave");
    let port = free_port();
    // A folder where the file goes: it can't be read or written.
    let file = scratch.0.join("state/web.json");
    std::fs::create_dir_all(&file).unwrap();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    let error = web.error.clone().unwrap_or_default();
    assert!(
        error.starts_with("the saved proxy settings are invalid: "),
        "{error}"
    );
    assert_eq!((web.on, web.prefix.as_str()), (false, ""));
    let get = format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    let answer = std::net::TcpStream::connect(("127.0.0.1", port))
        .map(|_| raw(port, &get))
        .unwrap_or_default();
    assert!(!answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(file.is_dir());
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// `start` while a server answers leaves it as it is: phone access options
/// given to it are not applied, and it says so.
#[test]
fn start_with_phone_access_options_while_a_server_answers_says_they_were_not_applied() {
    let scratch = Scratch::new("webanswers");
    let first = scratch.command("start").output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let again = |args: &[&str]| {
        let again = scratch.command("start").args(args).output().unwrap();
        assert!(again.status.success(), "{again:?}");
        assert!(
            String::from_utf8_lossy(&again.stdout).starts_with("already running; endpoint "),
            "{again:?}"
        );
        String::from_utf8_lossy(&again.stderr).into_owned()
    };
    assert_eq!(again(&[]), "");
    // `--web-local` alone (the Windows run line at every sign-in) changes no
    // phone access setting: nothing to say.
    assert_eq!(again(&["--web-local"]), "");
    let told = "a server is already running here; its phone access settings were not \
                changed: change them in Desktop, or stop it and start again\n";
    assert_eq!(again(&["--web=8080"]), told);
    assert_eq!(
        again(&[
            "--web-identity-header=X-Auth-Email",
            "--web-owner=me@example.com"
        ]),
        told
    );
    assert!(!scratch.0.join("state/web.json").exists());
}

/// `install` whose phone access settings can't be saved fails before it
/// stops the server running here or sets anything up: it keeps running and
/// `web.json` stays as it was.
#[test]
fn install_that_cannot_save_its_phone_access_settings_leaves_the_running_server() {
    let scratch = Scratch::new("webinstall");
    let first = scratch.command("start").output().unwrap();
    assert!(first.status.success(), "{first:?}");
    let file = scratch.0.join("state/web.json");
    let invalid = r#"{"enabled":false,"port":8080,"owner":"me@example.com"}"#;
    std::fs::write(&file, invalid).unwrap();
    let install = scratch.command("install").arg("--web").output().unwrap();
    assert!(!install.status.success(), "{install:?}");
    let told = String::from_utf8_lossy(&install.stderr).into_owned();
    assert!(
        told.contains("the saved proxy settings are invalid: "),
        "{install:?}"
    );
    assert!(
        !told.contains("phone access: the saved proxy settings"),
        "the reason is not prefixed again: {install:?}"
    );
    assert!(
        !String::from_utf8_lossy(&install.stdout).contains("stopped"),
        "{install:?}"
    );
    let status = scratch.command("status").output().unwrap();
    assert!(
        String::from_utf8_lossy(&status.stdout).starts_with("running; "),
        "{status:?}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), invalid);
}

/// An owner change revokes Web Push end to end: the phone enrolled for the
/// old owner is dropped from the sender that serves with the new settings,
/// so it hears no more of the new owner's sessions, and the file keeping
/// the subscriptions is empty for the next start.
#[test]
fn an_owner_change_drops_the_push_subscriptions_of_the_old_owner() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webowner");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    assert_eq!(
        web.prefix.len(),
        64,
        "serving: {}",
        web.error.as_deref().unwrap_or_default()
    );
    // A phone enrolls for the old owner (the default proxy: no identity
    // header yet).
    let (status, push) = http((port, &web.prefix), "GET", "/api/push", None, None);
    assert_eq!(status, 200, "{push}");
    let subscription = json!({"endpoint": "https://push.invalid/send/1", "keys": {
        "p256dh": push["key"].as_str().unwrap(),
        "auth": "BTBZMqHH6r4Tts7J_aSIgg"}});
    let body = json!({"subscribe": subscription});
    assert_eq!(
        http((port, &web.prefix), "POST", "/api/push", None, Some(&body)).1,
        json!({"ok": true})
    );
    let kept = http(
        (port, &web.prefix),
        "GET",
        "/api/push?endpoint=https%3A%2F%2Fpush.invalid%2Fsend%2F1",
        None,
        None,
    )
    .1;
    assert_eq!(kept["subscribed"], true);
    // The saved settings name another owner: it serves again with them.
    let proxy = WebProxy {
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("new@example.com".into()),
        ..Default::default()
    };
    client.send(&relay::web_proxy(&proxy)).unwrap();
    let web = web_of(&client);
    assert_eq!(web.proxy.owner.as_deref(), Some("new@example.com"));
    assert_eq!(web.prefix.len(), 64, "still serving");
    // The old owner's phone is dropped from the sender that serves now:
    // it is no longer subscribed, asked with the new owner's header.
    let answer = raw(
        port,
        &format!(
            "GET /{prefix}/api/push?endpoint=https%3A%2F%2Fpush.invalid%2Fsend%2F1 \
             HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             X-Auth-Email: new@example.com\r\nConnection: close\r\n\r\n",
            prefix = web.prefix
        ),
    );
    let (_, body) = answer.split_once("\r\n\r\n").unwrap();
    let kept: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        kept["subscribed"], false,
        "the old owner's phone is dropped: {answer}"
    );
    // And the file keeping them is empty, so a restart loads none.
    assert_eq!(
        std::fs::read_to_string(scratch.0.join("state/web-push.json")).unwrap(),
        "[]"
    );
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// How phone access stands once it serves: a server just started may still
/// be starting it.
fn serving(client: &Connection) -> relay::WebStatus {
    for _ in 0..100 {
        client.send(&relay::web(None)).unwrap();
        let web = web_of(client);
        if !web.prefix.is_empty() {
            return web;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("phone access doesn't serve")
}

/// The secret path belongs to who is let in: with the settings and files of
/// a server from before it was kept with them it stays, as it does with any
/// other change; another identity gets another one, however `web.json` came
/// to name it, and nothing answers under the old one.
#[test]
fn the_secret_path_changes_with_who_is_let_in_and_with_nothing_else() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webidentity");
    let port = free_port();
    let state = scratch.0.join("state");
    let file = state.join("web.json");
    std::fs::create_dir_all(&state).unwrap();
    let old = "ab".repeat(32);
    std::fs::write(state.join("web-prefix"), &old).unwrap();
    std::fs::write(&file, json!({"enabled": true, "port": port}).to_string()).unwrap();
    let start = || {
        let started = scratch.command("start").arg("--web-local").output();
        let started = started.unwrap();
        assert!(started.status.success(), "{started:?}");
        scratch.client()
    };
    let stop = |client: Connection| {
        drop(client);
        assert!(scratch.command("stop").output().unwrap().status.success());
    };
    let get = |prefix: &str, header: &str| {
        let answer = raw(
            port,
            &format!("GET /{prefix}/ HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{header}\r\n"),
        );
        answer.split(' ').nth(1).unwrap_or_default().to_string()
    };

    // An upgrade keeps it, and so do the public host and the switch.
    let client = start();
    client.send(&relay::make_host(&[])).unwrap();
    assert_eq!(web_of(&client).prefix, old);
    let named = WebProxy {
        host: Some("phone.example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&named)).unwrap();
    assert_eq!(web_of(&client).prefix, old);
    client.send(&relay::web(Some(false))).unwrap();
    assert_eq!(web_of(&client).prefix, "");
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(web_of(&client).prefix, old);
    stop(client);

    // `web.json` edited by hand to let a proxy's user in.
    let behind = json!({"enabled": true, "port": port,
        "identityHeader": "X-Auth-Email", "owner": "me@example.com"});
    std::fs::write(&file, behind.to_string()).unwrap();
    let client = start();
    let proxied = serving(&client).prefix;
    assert_ne!(proxied, old);
    let me = "X-Auth-Email: me@example.com\r\n";
    assert_eq!(
        (get(&old, me), get(&proxied, me)),
        ("404".into(), "200".into())
    );
    // The same owner, written otherwise, on another trusted proxy.
    let same = WebProxy {
        identity_header: Some("x-auth-email".into()),
        owner: Some("Me@example.com".into()),
        trusted: vec!["10.0.0.5".parse().unwrap()],
        ..WebProxy::default()
    };
    // Asked anew: only its own answer comes.
    let client = {
        drop(client);
        scratch.client()
    };
    client.send(&relay::web_proxy(&same)).unwrap();
    let web = web_of(&client);
    assert_eq!((web.prefix, web.proxy), (proxied.clone(), same));
    stop(client);
    let client = start();
    assert_eq!(serving(&client).prefix, proxied);
    stop(client);

    // `web.json` deleted: back to Tailscale's owner.
    std::fs::remove_file(&file).unwrap();
    let client = start();
    client
        .send(&json!({"type": "web", "enabled": true, "port": port}))
        .unwrap();
    let tailscale = serving(&client).prefix;
    assert!(![&old, &proxied].contains(&&tailscale));
    assert_eq!(get(&proxied, ""), "404");
    assert_eq!(get(&tailscale, ""), "200");
    stop(client);

    // Settings that can't be used don't say who was let in.
    let invalid = json!({"enabled": true, "port": port, "owner": "x@example.com"});
    std::fs::write(&file, invalid.to_string()).unwrap();
    let client = start();
    client
        .send(&relay::web_proxy(&WebProxy::default()))
        .unwrap();
    let after = serving(&client).prefix;
    assert_ne!(after, tailscale);
    assert_eq!(
        (get(&tailscale, ""), get(&after, "")),
        ("404".into(), "200".into())
    );
    stop(client);

    // The log says each time that the address changed, never which it is,
    // and nothing of a first one, whoever is let in.
    let changes = || {
        let log = std::fs::read_to_string(state.join("server.log")).unwrap();
        for secret in [&old, &proxied, &tailscale, &after] {
            assert!(!log.contains(secret.as_str()), "{log}");
        }
        let told = "phone access: its address changed with who is let in; \
                    run `gentle-shell-server phone-url` for the new one\n";
        log.matches(told).count()
    };
    assert_eq!(changes(), 3);
    std::fs::remove_file(state.join("web-prefix")).unwrap();
    std::fs::write(&file, behind.to_string()).unwrap();
    let client = start();
    serving(&client);
    stop(client);
    assert_eq!(changes(), 3);
}

/// The push subscriptions of `web-push.json` are of whom phone access let in
/// then: those of a server from before that was kept are Tailscale's
/// owner's, who keeps them; another identity `web.json` is edited to name
/// has none of them.
#[test]
fn push_subscriptions_stay_with_whom_they_were_made_for() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
    let scratch = Scratch::new("webpushwhose");
    let port = free_port();
    let state = scratch.0.join("state");
    let file = state.join("web.json");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(&file, json!({"enabled": true, "port": port}).to_string()).unwrap();
    std::fs::write(
        state.join("web-push.json"),
        json!([{"endpoint": "https://push.invalid/send/1", "keys": {
            "p256dh": B64.encode([4u8; 65]), "auth": B64.encode([7u8; 16])}}])
        .to_string(),
    )
    .unwrap();
    let start = || {
        let started = scratch.command("start").arg("--web-local").output();
        let started = started.unwrap();
        assert!(started.status.success(), "{started:?}");
        scratch.client()
    };
    let stop = |client: Connection| {
        drop(client);
        assert!(scratch.command("stop").output().unwrap().status.success());
    };
    let subscribed = |prefix: &str, header: &str| {
        let answer = raw(
            port,
            &format!(
                "GET /{prefix}/api/push?endpoint=https%3A%2F%2Fpush.invalid%2Fsend%2F1 \
                 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{header}\r\n"
            ),
        );
        let (_, body) = answer.split_once("\r\n\r\n").unwrap();
        serde_json::from_str::<Value>(body).unwrap()["subscribed"].clone()
    };
    let client = start();
    client.send(&relay::make_host(&[])).unwrap();
    assert_eq!(subscribed(&web_of(&client).prefix, ""), true);
    stop(client);
    let behind = json!({"enabled": true, "port": port,
        "identityHeader": "X-Auth-Email", "owner": "me@example.com"});
    std::fs::write(&file, behind.to_string()).unwrap();
    let client = start();
    let prefix = serving(&client).prefix;
    let me = "X-Auth-Email: me@example.com\r\n";
    assert_eq!(subscribed(&prefix, me), false);
    stop(client);
}

/// A phone let in before the owner changed, whose subscription arrives
/// after, is refused: nothing is kept for the new owner's sessions.
#[test]
fn a_subscription_let_in_before_the_owner_changed_is_refused_after() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webpushlate");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    let key = http((port, &prefix), "GET", "/api/push", None, None).1["key"].clone();
    let body = json!({"subscribe": {"endpoint": "https://push.invalid/send/1", "keys": {
        "p256dh": key, "auth": "BTBZMqHH6r4Tts7J_aSIgg"}}});
    let late = held_post((port, &prefix), "/api/push", &body);
    let proxy = WebProxy {
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("new@example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&proxy)).unwrap();
    assert_eq!(web_of(&client).proxy, proxy);
    let answer = send_held(late, &body);
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert_eq!(
        std::fs::read_to_string(scratch.0.join("state/web-push.json")).unwrap(),
        "[]"
    );
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// A command let in before the owner changed, whose body arrives after, is
/// refused before it reaches the session's agent.
#[test]
fn a_command_let_in_before_the_owner_changed_does_not_run_after() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webcommandlate");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"].clone();
    // The agent leaves the file `no-state` when this command reaches it.
    let body = json!({"machine": "this", "session": session, "command": {"type": "no-state"}});
    let late = held_post((port, &prefix), "/api/command", &body);
    let proxy = WebProxy {
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("new@example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&proxy)).unwrap();
    assert_eq!(web_of(&client).proxy, proxy);
    let answer = send_held(late, &body);
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert!(
        answer.contains("phone access stopped or changed since this request was let in"),
        "{answer}"
    );
    assert!(!scratch.0.join("state/no-state").exists());
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// A subscription let in before phone access was switched off and on, whose
/// body arrives once another owner subscribed, leaves that owner's alone.
#[test]
fn a_subscription_let_in_before_a_restart_leaves_the_next_owners_alone() {
    use pi_rpc::remote::proxy::WebProxy;
    let scratch = Scratch::new("webpushrestart");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    let key = http((port, &prefix), "GET", "/api/push", None, None).1["key"].clone();
    let phone = |name: &str| {
        json!({"subscribe": {"endpoint": format!("https://push.invalid/send/{name}"),
            "keys": {"p256dh": key, "auth": "BTBZMqHH6r4Tts7J_aSIgg"}}})
    };
    let late = held_post((port, &prefix), "/api/push", &phone("a"));
    client.send(&relay::web(Some(false))).unwrap();
    assert_eq!(web_of(&client).prefix, "");
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(web_of(&client).prefix, prefix);
    let proxy = WebProxy {
        identity_header: Some("X-Auth-Email".into()),
        owner: Some("b@example.com".into()),
        ..WebProxy::default()
    };
    client.send(&relay::web_proxy(&proxy)).unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let prefix = web.prefix;
    let body = phone("b").to_string();
    let answer = raw(
        port,
        &format!(
            "POST /{prefix}/api/push HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             X-Auth-Email: b@example.com\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let file = scratch.0.join("state/web-push.json");
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(kept.contains("https://push.invalid/send/b"), "{kept}");
    let answer = send_held(late, &phone("a"));
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// `start` with proxy options naming another owner drops the push
/// subscriptions enrolled for the old one: they are gone before the server
/// serves with the new settings.
#[test]
fn start_with_another_owner_drops_the_push_subscriptions_of_the_old_one() {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
    let scratch = Scratch::new("webowner-start");
    let port = free_port();
    // Saved for the old owner, with a phone enrolled for it.
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("web.json"),
        json!({"enabled": false, "port": port, "identityHeader": "X-Auth-Email",
               "owner": "old@example.com"})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        state.join("web-push.json"),
        json!([{"endpoint": "https://push.invalid/send/1", "keys": {
            "p256dh": B64.encode([4u8; 65]), "auth": B64.encode([7u8; 16])}}])
        .to_string(),
    )
    .unwrap();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-identity-header=X-Auth-Email")
        .arg("--web-owner=new@example.com")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    // The saved owner changed with the options: the old owner's phone is
    // dropped, and the new settings are the ones saved.
    assert_eq!(
        std::fs::read_to_string(state.join("web-push.json")).unwrap(),
        "[]"
    );
    let saved: Value =
        serde_json::from_str(&std::fs::read_to_string(state.join("web.json")).unwrap()).unwrap();
    assert_eq!(saved["owner"], "new@example.com");
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// A save the server couldn't write is told by `status` and `phone-url`
/// while Phone access is off, as the page does: the switch's state and the
/// reason, not silence.
#[test]
fn a_failed_save_is_told_by_status_and_phone_url_while_phone_access_is_off() {
    let scratch = Scratch::new("webofferror");
    // Saved proxy settings that can't be used: phone access stays off and
    // says why.
    let state = scratch.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let invalid = r#"{"enabled":false,"port":8080,"owner":"me@example.com"}"#;
    std::fs::write(state.join("web.json"), invalid).unwrap();
    let started = scratch.command("start").output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let status = scratch.command("status").output().unwrap();
    assert!(status.status.success(), "{status:?}");
    let said = String::from_utf8_lossy(&status.stdout).into_owned();
    assert!(said.contains("phone access is off"), "{said}");
    assert!(
        said.contains("an identity header and an owner go together"),
        "{said}"
    );
    let url = scratch.command("phone-url").output().unwrap();
    assert!(!url.status.success(), "{url:?}");
    let said = String::from_utf8_lossy(&url.stderr).into_owned();
    assert!(said.contains("phone access is off"), "{said}");
    assert!(
        said.contains("an identity header and an owner go together"),
        "{said}"
    );
    assert!(scratch.command("stop").output().unwrap().status.success());
}

/// A stand-in `ssh` in `scratch`'s `bin` that notes each call in
/// `bin/ssh.log` and fails, with the login shell the server reads its
/// search PATH from: the `bin` folder.
fn failing_ssh(scratch: &Scratch) -> PathBuf {
    let bin = scratch.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexit 255\n",
            bin.join("ssh.log").display()
        ),
    )
    .unwrap();
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for script in [&ssh, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    bin
}

/// Phone access whose port is taken says why and connects no machine;
/// once the port is free, it serves within its retry.
#[test]
fn phone_access_with_its_port_taken_says_why_and_serves_once_it_is_free() {
    let scratch = Scratch::new("webtaken");
    let bin = failing_ssh(&scratch);
    let port = free_port();
    let taken = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("SHELL", bin.join("login-shell"))
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    let entry = json!({"name": "box", "host": "me@box", "port": 22, "fingerprint": "ssh://me@box"});
    client.send(&relay::make_host(&[entry])).unwrap();
    let web = web_of(&client);
    assert!((web.on, web.prefix.as_str()) == (true, ""), "{web:?}");
    let error = web.error.unwrap_or_default();
    assert!(
        error.contains(&format!("could not listen on 127.0.0.1 port {port}")),
        "{error}"
    );
    // Not serving, the hub connects nothing.
    client.send(&relay::web(None)).unwrap();
    assert!(web_of(&client).error.is_some());
    assert!(!bin.join("ssh.log").exists(), "the hub reached a machine");

    drop(taken);
    let prefix = loop {
        let hosting = plain::first_message(&client, Duration::from_secs(45))
            .expect("phone access tried again within its retry");
        if let Some(web) = relay::WebStatus::parse(&hosting)
            && !web.prefix.is_empty()
        {
            assert_eq!(web.error, None);
            break web.prefix;
        }
    };
    assert_eq!(http((port, &prefix), "GET", "/", None, None).0, 200);
    // Serving, its hub follows the list.
    let mut tries = 0;
    while !bin.join("ssh.log").exists() {
        tries += 1;
        assert!(tries < 100, "the hub follows the list once it serves");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Phone access serves only while this machine is the host, and says why
/// not; switched from this machine, it is kept across a restart.
#[test]
fn phone_access_is_off_while_this_machine_is_not_the_host_and_says_why() {
    let scratch = Scratch::new("webhost");
    let port = free_port();
    let start = |extra: &[String]| {
        let started = scratch.command("start").args(extra).output().unwrap();
        assert!(started.status.success(), "{started:?}");
    };
    start(&[format!("--web={port}"), "--web-local".into()]);
    let client = scratch.client();
    client.send(&relay::web(None)).unwrap();
    let off = relay::WebStatus {
        on: true,
        port,
        error: Some("this machine isn't the host: make it the host to serve phone access".into()),
        prefix: String::new(),
        proxy: Default::default(),
    };
    assert_eq!(web_of(&client), off);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());

    client.send(&relay::make_host(&[])).unwrap();
    let prefix = web_of(&client).prefix;
    assert_eq!(http((port, &prefix), "GET", "/", None, None).0, 200);
    // The prefix without its slash moves to it, so relative URLs resolve.
    use std::io::{Read as _, Write as _};
    let mut socket = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        socket,
        "GET /{prefix} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 308"), "{answer}");
    assert!(
        answer.contains(&format!("\r\nLocation: /{prefix}/\r\n")),
        "{answer}"
    );

    // Stepped down: off again, saying why.
    client
        .send(&relay::step_down("tailscale://vps:47471"))
        .unwrap();
    assert_eq!(web_of(&client), off);
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());

    // Switched off from this machine, kept owner-only across a restart.
    client.send(&relay::web(Some(false))).unwrap();
    assert_eq!(
        web_of(&client),
        relay::WebStatus {
            on: false,
            port,
            error: None,
            prefix: String::new(),
            proxy: Default::default()
        }
    );
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(scratch.0.join("state/web.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);
    start(&["--web-local".into()]);
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    assert!(!web_of(&client).on);
    client.send(&relay::web(Some(true))).unwrap();
    assert_eq!(web_of(&client).prefix, prefix, "kept across a restart");
    assert_eq!(http((port, &prefix), "GET", "/", None, None).0, 200);
}

/// The host follows a machine of its list over SSH as the app reaches it,
/// through a stand-in `ssh` on its PATH: its sessions, commands to them,
/// and when it goes, the last known list, never working, with when it was
/// last seen. An entry that reaches this very server is not listed twice.
#[test]
fn the_host_follows_its_machines_over_ssh_and_keeps_the_last_known_when_one_goes() {
    let other = Scratch::new("hubbox");
    let host = Scratch::new("hubhost");
    let tailscale = stand_in_tailscale(&host);
    tailnet_status(&host, json!(null));
    let bin = host.0.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(SERVER, bin.join("gentle-shell-server")).unwrap();
    // The legacy server answers a keepalive (an empty line) with its own: only
    // what it can't do is unexpected.
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{log}'\nfor last; do :; done\n\
             case \"$*\" in\n\
               *me@legacy*)\n\
                 read -r hello || exit 1\n\
                 printf '%s\\n' '{{\"type\":\"hello\",\"version\":1}}'\n\
                 read -r list || exit 1\n\
                 printf '%s\\n' '{{\"type\":\"sessions\",\"sessions\":[]}}'\n\
                 while read -r line; do\n\
                   if [ -z \"$line\" ]; then echo; continue; fi\n\
                   echo \"unexpected relay: $line\" >> '{log}'\n\
                 done\n\
                 exit 0 ;;\n\
               *me@self*) state='{host}' ;; *) state='{other}' ;; esac\n\
             export GENTLE_SHELL_SERVER_DIR=\"$state\" GENTLE_SHELL_BIN='{agent}'\n\
             exec sh -c \"$last\"\n",
            log = bin.join("ssh.log").display(),
            host = host.0.join("state").display(),
            other = other.0.join("state").display(),
            agent = other.0.join("gentle-shell").display(),
        ),
    )
    .unwrap();
    // The login shell the server reads its search PATH from.
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!(
            "#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{}:/usr/bin:/bin'\n",
            bin.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    for script in [&ssh, &shell] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let box_client = other.client();
    let remote_bot = assignment_bot(&other, &box_client);
    let project = other.project().join("project");
    box_client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&box_client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    drop(box_client);

    let port = free_port();
    let mut start = host.command("start");
    start.arg(format!("--web={port}")).arg("--web-local");
    // The stand-in ssh first.
    start.env("PATH", format!("{}:/usr/bin:/bin", bin.display()));
    start.env("SHELL", &shell);
    start.env("GENTLE_SHELL_TAILSCALE", &tailscale);
    let started = start.output().unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = host.client();
    let local_bot = assignment_bot(&host, &client);
    let entry = |name: &str| {
        json!({"name": name, "host": format!("me@{name}"), "port": 22,
            "fingerprint": format!("ssh://me@{name}")})
    };
    client
        .send(&relay::make_host(&[
            entry("box"),
            entry("self"),
            entry("legacy"),
        ]))
        .unwrap();
    let web = web_of(&client);
    assert_eq!(web.error, None);
    let port = (port, web.prefix.as_str());
    let mut events = Events::open(port, "/api/events");
    let machines = loop {
        let machines = events.next_of("machines");
        let ids: Vec<&Value> = machines
            .as_array()
            .unwrap()
            .iter()
            .map(|m| &m["id"])
            .collect();
        if ids
            == [
                &json!("this"),
                &json!("ssh://me@box"),
                &json!("ssh://me@legacy"),
            ]
            && machines[0]["status"] == "connected"
            && machines[1]["sessions"][0]["id"] == session.as_str()
            && machines[2]["status"] == "connected"
        {
            break machines;
        }
    };
    let found = &machines[1];
    assert_eq!(
        (
            &found["name"],
            &found["status"],
            &found["host"],
            &found["os"]
        ),
        (
            &json!("box"),
            &json!("connected"),
            &json!(false),
            &json!(std::env::consts::OS)
        )
    );

    // Identically named bots stay with their own machines, not the hub.
    let list = |machine| {
        http(
            port,
            "GET",
            &format!("/api/bots?machine={machine}"),
            None,
            None,
        )
    };
    assert_eq!(
        list("this"),
        (
            200,
            json!({"machine": "this", "bots": [{
                "id": local_bot, "name": "Notes",
                "cwd": dunce::canonicalize(host.project().join("project")).unwrap(),
                "instructions": " Summarize notes.\nKeep the links. ",
            }]})
        )
    );
    let remote = "ssh%3A%2F%2Fme%40box";
    assert_eq!(
        list(remote),
        (
            200,
            json!({"machine": "ssh://me@box", "bots": [{
                "id": remote_bot, "name": "Notes",
                "cwd": dunce::canonicalize(other.project().join("project")).unwrap(),
                "instructions": " Summarize notes.\nKeep the links. ",
            }]})
        )
    );
    assert_eq!(
        list("missing"),
        (404, json!({"error": "there is no machine \"missing\""}))
    );
    let history = |machine, bot: &Value| {
        http(
            port,
            "GET",
            &format!(
                "/api/bot-assignments?machine={machine}&botId={}",
                bot.as_str().unwrap()
            ),
            None,
            None,
        )
    };
    assert_eq!(
        history("this", &remote_bot),
        (200, json!({"error": "private bot not found"}))
    );
    let unsupported = (
        501,
        json!({"error": "private bots are not available on this connection"}),
    );
    let legacy = "ssh%3A%2F%2Fme%40legacy";
    assert_eq!(list(legacy), unsupported);
    assert_eq!(history(legacy, &local_bot), unsupported);
    assert_eq!(
        http(
            port,
            "POST",
            "/api/bot-assignments",
            None,
            Some(&json!({
                "machine": "ssh://me@legacy", "botId": local_bot, "submissionId": "old-1", "text": "Not accepted"
            }))
        ),
        unsupported
    );
    let (status, reply) = http(
        port,
        "POST",
        "/api/bot-assignments",
        None,
        Some(&json!({
            "machine": "ssh://me@box", "botId": remote_bot, "submissionId": "remote-1", "text": "Only on box"
        })),
    );
    assert_eq!(status, 200);
    assert_eq!(reply["machine"], "ssh://me@box");
    assert_eq!(reply["assignment"]["state"], "queued");
    assert_eq!(
        history(remote, &remote_bot),
        (
            200,
            json!({"machine": "ssh://me@box", "botId": remote_bot, "assignments": [reply["assignment"]],
                "runs": {reply["assignment"]["id"].as_str().unwrap():
                    {"state": "queued", "sessionId": null, "sessionAvailable": false}}})
        )
    );
    assert_eq!(
        history("this", &local_bot),
        (
            200,
            json!({"machine": "this", "botId": local_bot, "assignments": [], "runs": {}})
        )
    );

    let route = "/api/bot-assignment-replies";
    let assignment = &reply["assignment"]["id"];
    let remote_query = format!(
        "{route}?machine={remote}&botId={}&assignmentId={}",
        remote_bot.as_str().unwrap(),
        assignment.as_str().unwrap()
    );
    let mut payload = json!({"machine": "ssh://me@box", "botId": remote_bot,
        "assignmentId": assignment, "replyId": "phone-reply", "text": "Stays on box"});
    let reply_record = json!({"botId": remote_bot, "assignmentId": assignment,
        "replyId": "phone-reply", "text": "Stays on box"});
    let post = |body: &Value| http(port, "POST", route, None, Some(body));
    assert_eq!(
        post(&payload),
        (
            200,
            json!({"machine": "ssh://me@box", "reply": reply_record})
        )
    );
    assert_eq!(
        http(port, "GET", &remote_query, None, None),
        (
            200,
            json!({"machine": "ssh://me@box",
        "botId": remote_bot, "assignmentId": assignment, "replies": [reply_record]})
        )
    );
    let owner_relay = other.client();
    assert_assignment_replies(&owner_relay, &remote_bot, assignment, &[reply_record]);
    assert_assignment_list(
        &owner_relay,
        &remote_bot,
        std::slice::from_ref(&reply["assignment"]),
    );
    drop(owner_relay);
    payload["machine"] = json!("this");
    assert_eq!(
        post(&payload),
        (200, json!({"error": "private bot not found"}))
    );
    assert_eq!(
        http(
            port,
            "GET",
            &remote_query.replace(remote, "this"),
            None,
            None
        ),
        (200, json!({"error": "private bot not found"}))
    );
    payload["machine"] = json!("ssh://me@legacy");
    let unsupported_replies = (
        501,
        json!({"error": "private bot replies are not available on this connection"}),
    );
    assert_eq!(post(&payload), unsupported_replies);
    assert_eq!(
        http(
            port,
            "GET",
            &remote_query.replace(remote, legacy),
            None,
            None
        ),
        unsupported_replies
    );

    let route = "/api/bot-assignment-run";
    let query = format!(
        "{route}?machine={{machine}}&botId={}&assignmentId={}",
        remote_bot.as_str().unwrap(),
        assignment.as_str().unwrap()
    );
    let run_status = |machine| {
        http(
            port,
            "GET",
            &query.replace("{machine}", machine),
            None,
            None,
        )
    };
    let run_start = |machine| {
        http(
            port,
            "POST",
            route,
            None,
            Some(&json!({
                "machine": machine, "botId": remote_bot, "assignmentId": assignment
            })),
        )
    };
    let unsupported_runs = (
        501,
        json!({"error": "private bot runs are not available on this connection"}),
    );
    assert_eq!(run_status(legacy), unsupported_runs);
    assert_eq!(run_start("ssh://me@legacy"), unsupported_runs);
    let unsupported_daily = (
        501,
        json!({"error": "private bot activations are not available on this connection"}),
    );
    let daily_query = format!(
        "/api/bot-daily?machine={legacy}&botId={}",
        remote_bot.as_str().unwrap()
    );
    assert_eq!(
        http(port, "GET", &daily_query, None, None),
        unsupported_daily
    );
    assert_eq!(
        http(
            port,
            "POST",
            "/api/bot-delete",
            None,
            Some(&json!({"machine": "ssh://me@legacy", "botId": remote_bot}))
        ),
        (
            501,
            json!({"error": "private bot deletion is not available on this connection"})
        )
    );
    assert_eq!(
        http(
            port,
            "POST",
            "/api/bot-daily",
            None,
            Some(&json!({"machine": "ssh://me@legacy", "botId": remote_bot, "daily": null}))
        ),
        unsupported_daily
    );
    assert_eq!(
        {
            let (status, answer) = http(
                port,
                "GET",
                &daily_query.replace(legacy, remote),
                None,
                None,
            );
            (status, without_clock(answer))
        },
        (
            200,
            json!({"machine": "ssh://me@box", "botId": remote_bot, "daily": null})
        )
    );
    let wrong_machine = (200, json!({"error": "private bot not found"}));
    assert_eq!(run_status("this"), wrong_machine);
    assert_eq!(run_start("this"), wrong_machine);
    let remote_run = |state, reason: Option<&Value>| {
        let mut run = json!({"machine": "ssh://me@box", "botId": remote_bot,
            "assignmentId": assignment, "state": state, "sessionId": null, "sessionAvailable": false});
        if let Some(reason) = reason {
            run["reason"] = reason.clone();
        }
        (200, run)
    };
    assert_eq!(run_status(remote), remote_run("queued", None));
    let reason =
        json!("the bot session did not report a conversation in this account's sessions folder");
    assert_eq!(run_start("ssh://me@box"), (200, json!({"error": reason})));
    // The ordinary launch reserved a session before its stand-in was refused.
    let (status, mut refused) = run_status(remote);
    assert!(refused["sessionId"].is_string(), "{refused}");
    refused["sessionId"] = Value::Null;
    assert_eq!((status, refused), remote_run("notDelivered", Some(&reason)));
    assert_eq!(
        history(remote, &remote_bot).1["assignments"],
        json!([reply["assignment"]])
    );
    assert!(!other.0.join("project/bot-launches").exists());

    // Its agent started again through the host, with its conversation.
    let body = json!({"machine": "ssh://me@box", "session": session});
    assert_eq!(
        http(port, "POST", "/api/restart", None, Some(&body)),
        (200, json!({"ok": true}))
    );
    let mut viewing = Events::open(
        port,
        &format!("/api/session?machine=ssh%3A%2F%2Fme%40box&session={session}"),
    );
    let resumed = viewing.next_of("snapshot")["messages"][0]["content"].clone();
    assert!(
        resumed.as_str().unwrap().starts_with("resumed "),
        "{resumed}"
    );
    drop(viewing);

    // Driven through the host.
    let body = json!({"machine": "ssh://me@box", "session": session,
        "command": {"type": "run"}});
    let (status, response) = http(port, "POST", "/api/command", None, Some(&body));
    assert_eq!((status, &response["success"]), (200, &json!(true)));
    loop {
        let machines = events.next_of("machines");
        if machines[1]["sessions"][0]["state"] == "working" {
            break;
        }
    }

    // It goes: what it listed stays, none of it working.
    assert!(other.command("stop").output().unwrap().status.success());
    let gone = loop {
        let machines = events.next_of("machines");
        if machines[1]["status"] == "unreachable" {
            break machines[1].clone();
        }
    };
    assert!(gone["lastSeen"].is_u64(), "{gone}");
    assert_eq!(gone["sessions"][0]["id"], session.as_str());
    assert_eq!(gone["sessions"][0]["state"], "idle");

    // Tried again: its server comes back with the session restored.
    loop {
        let machines = events.next_of("machines");
        if machines[1]["status"] == "connected" && machines[1]["sessions"][0]["restored"] == true {
            break;
        }
    }

    // Again, while it asks: the Command center then claims nothing of it.
    let body = json!({"machine": "ssh://me@box", "session": session, "command": {"type": "ask", "tag": "q1"}});
    assert_eq!(http(port, "POST", "/api/command", None, Some(&body)).0, 200);
    loop {
        let machines = events.next_of("machines");
        let asks = &machines[1]["sessions"][0];
        if asks["question"].is_object() {
            assert_eq!(asks["center"]["state"], "needs_you");
            break;
        }
    }
    assert!(other.command("stop").output().unwrap().status.success());
    let gone = loop {
        let machines = events.next_of("machines");
        if machines[1]["status"] == "unreachable" {
            break machines[1].clone();
        }
    };
    let lost = &gone["sessions"][0];
    assert_eq!(
        (&lost["question"], &lost["center"]),
        (
            &Value::Null,
            &json!({"state": "unknown", "project": "project"})
        )
    );
    assert_eq!(gone["center"]["cards"], json!([session]));
    assert_eq!(gone["center"]["folded"], json!([]));
    loop {
        let machines = events.next_of("machines");
        if machines[1]["status"] == "connected" && machines[1]["sessionsKnown"] == true {
            break;
        }
    }
    drop(events);
    // Phone access off: the hub stops and lets go of its connection, with
    // no retry left waiting, so a machine stopped stays stopped.
    client.send(&relay::web(Some(false))).unwrap();
    assert!(!web_of(&client).on);
    let calls = || std::fs::read_to_string(bin.join("ssh.log")).unwrap();
    let before = calls();
    assert!(!before.contains("unexpected relay:"), "{before}");
    assert!(other.command("stop").output().unwrap().status.success());
    let status = other.command("status").output().unwrap();
    assert!(String::from_utf8_lossy(&status.stdout).starts_with("not running"));
    assert_eq!(calls(), before, "the hub reached the machine again");
}

/// A session is listed by what it is about, not its folder: its first
/// prompt's first line until the agent names it, then that name, which a
/// later prompt never replaces.
#[test]
fn a_listed_session_takes_its_first_prompt_then_its_name() {
    let scratch = Scratch::new("title");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    assert_eq!(next(&client, "sessions")["sessions"][0]["title"], "project");
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    // The list goes out again when the title changes.
    let titled = |command: &str, expected: &str| {
        client
            .send(&relay::request(&session, command, json!({"type": command})))
            .unwrap();
        while next(&client, "sessions")["sessions"][0]["title"] != expected {}
    };
    titled("say", "Fix the titles");
    titled("name", "Auth fixes");
    client
        .send(&relay::request(&session, "say2", json!({"type": "say"})))
        .unwrap();
    next(&client, "response");
    // A later client sees the name, and a new prompt did not replace it.
    let later = scratch.client();
    later.send(&json!({"type": "list"})).unwrap();
    assert_eq!(
        next(&later, "sessions")["sessions"][0]["title"],
        "Auth fixes"
    );
}

fn bot_delete_request(bot: &Value) -> Value {
    json!({"type": "bot_delete", "id": "delete", "botId": bot})
}

fn bot_deleted(bot: &Value) -> Value {
    json!({"type": "bot_deleted", "id": "delete", "botId": bot})
}

fn bot_error(message: &str) -> Value {
    json!({"type": "error", "id": "delete", "message": message})
}

/// The files of the server's state folder that belong to `bot`.
fn bot_files(scratch: &Scratch, bot: &Value) -> Vec<String> {
    let prefix = format!("bot-{}-", bot.as_str().unwrap());
    let mut names: Vec<String> = std::fs::read_dir(scratch.0.join("state"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with(&prefix))
        .collect();
    names.sort();
    names
}

fn listed_bots(client: &Connection) -> Vec<Value> {
    run_request(client, &relay::bot_list("list"))["bots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bot| bot["id"].clone())
        .collect()
}

#[test]
fn private_bot_delete_removes_the_bot_and_its_records_but_never_its_conversations() {
    let scratch = Scratch::new("bot-del");
    bot_launcher(&scratch);
    let (client, hello) = scratch.client_greeted();
    assert_eq!(hello["botDelete"], true);
    let bot = assignment_bot(&scratch, &client);
    let other_request = bot_create(&scratch, "create-other");
    let other = created_bot(&run_request(&client, &other_request), &other_request)["id"].clone();
    let started = submitted_assignment(&client, &assignment_submit(&bot, "s1", "one", "work"));
    let queued = submitted_assignment(&client, &assignment_submit(&bot, "s2", "two", "later"));
    let kept = submitted_assignment(&client, &assignment_submit(&other, "s3", "three", "mine"));
    let reply = assignment_reply_append(&bot, &started["id"], "r1", "an answer");
    assert_eq!(
        run_request(&client, &reply)["type"],
        "bot_assignment_reply_appended"
    );
    let daily = json!({"workKey": "notes", "text": "Review the daily notes."});
    run_request(&client, &activation_daily(&bot, daily.clone()));
    run_request(&client, &activation_daily(&other, daily.clone()));
    let start = bot_run("bot_assignment_start", &bot, &started);
    let run = run_request(&client, &start);
    let session = run["sessionId"].clone();
    assert_eq!(run["state"], "delivered", "{run}");
    let conversation = scratch
        .0
        .join("account/agent/sessions/--project--/test.jsonl");
    assert!(conversation.is_file());
    assert_eq!(
        bot_files(&scratch, &bot).len(),
        4,
        "{:?}",
        bot_files(&scratch, &bot)
    );
    let others_files = bot_files(&scratch, &other);

    assert_eq!(
        run_request(&client, &bot_delete_request(&bot)),
        bot_deleted(&bot)
    );
    assert_eq!(bot_files(&scratch, &bot), Vec::<String>::new());
    assert_eq!(bot_files(&scratch, &other), others_files);
    assert!(conversation.is_file(), "its conversation is kept");
    assert_eq!(listed_bots(&client), vec![other.clone()]);
    assert_assignment_list(&client, &other, std::slice::from_ref(&kept));
    for request in [
        assignment_list(&bot),
        bot_run("bot_assignment_status", &bot, &queued),
        start.clone(),
        activation_read(&bot),
        assignment_submit(&bot, "s4", "four", "again"),
    ] {
        let reply = run_request(&client, &request);
        assert_eq!(reply["message"], "private bot not found", "{request}");
    }
    assert_eq!(
        run_request(&client, &bot_delete_request(&bot)),
        bot_error("private bot not found")
    );
    // Its session was never the bot's to stop: it is an ordinary session.
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"][0]["id"], session);
    client
        .send(&relay::attach(session.as_str().unwrap()))
        .unwrap();
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        "normal snapshot"
    );

    let (client, _) = restart_activation_server(&scratch, client);
    assert_eq!(listed_bots(&client), vec![other.clone()]);
    assert_eq!(bot_files(&scratch, &bot), Vec::<String>::new());
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"][0]["id"], session);
    assert!(conversation.is_file());
}

#[test]
fn private_bot_delete_refuses_while_delivery_is_unconfirmed_and_removes_nothing() {
    let scratch = Scratch::new("bot-del-open");
    bot_launcher(&scratch);
    std::fs::write(scratch.0.join("project/lost-ack"), "").unwrap();
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let assignment =
        submitted_assignment(&client, &assignment_submit(&bot, "s1", "one", "one turn"));
    let uncertain = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    assert_eq!(uncertain["state"], "unconfirmed", "{uncertain}");
    let files = bot_files(&scratch, &bot);
    assert_eq!(
        run_request(&client, &bot_delete_request(&bot)),
        bot_error(
            "a private bot assignment's delivery is unconfirmed; check its session before deleting the bot"
        )
    );
    assert_eq!(bot_files(&scratch, &bot), files);
    assert_eq!(listed_bots(&client), vec![bot.clone()]);
    assert_assignment_list(&client, &bot, &[assignment]);
}

#[test]
fn private_bot_delete_leaves_no_pending_schedule_or_event_behind() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let scratch = Scratch::new("bot-del-day");
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let daily = json!({"workKey": "notes", "text": "Review the daily notes."});
    run_request(&client, &activation_daily(&bot, daily));
    let checkpoint = scratch
        .0
        .join("state")
        .join(format!("bot-{}-daily.json", bot.as_str().unwrap()));
    let rule = std::fs::read_to_string(&checkpoint).unwrap();
    assert_eq!(
        run_request(&client, &bot_delete_request(&bot)),
        bot_deleted(&bot)
    );
    let event = run_request(&client, &activation_event(&bot, "notes", "utc-1", "late"));
    assert_eq!(event["message"], "private bot not found");
    // Even a rule left behind by an interrupted cleanup, with days due,
    // queues nothing for a bot that is gone.
    let today = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 86_400;
    let mut record: Value = serde_json::from_str(&rule).unwrap();
    record["nextDay"] = json!(today - 2);
    std::fs::write(&checkpoint, record.to_string()).unwrap();
    let (client, _) = restart_activation_server(&scratch, client);
    assert_eq!(listed_bots(&client), Vec::<Value>::new());
    assert_eq!(
        bot_files(&scratch, &bot),
        [checkpoint.file_name().unwrap().to_str().unwrap()]
    );
}

#[test]
fn phone_private_bot_delete_is_owner_only_and_forwards_to_the_relay() {
    let scratch = Scratch::new("webdel");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let relay = scratch.client();
    let bot = assignment_bot(&scratch, &relay);
    let other_request = bot_create(&scratch, "create-other");
    let other = created_bot(&run_request(&relay, &other_request), &other_request)["id"].clone();
    relay.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&relay);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events.next_of("machines")[0]["status"] != "connected" {}

    let route = "/api/bot-delete";
    let delete = |bot: &Value| json!({"machine": "this", "botId": bot});
    let denied = (
        403,
        json!({"error": "user8@example.com is not this machine's owner in Tailscale"}),
    );
    let other_login = Some("user8@example.com");
    assert_eq!(
        http(phone, "POST", route, other_login, Some(&delete(&bot))),
        denied
    );
    assert_eq!(listed_bots(&relay), [bot.clone(), other.clone()]);
    let mut invalid = delete(&bot);
    invalid["force"] = json!(true);
    assert_eq!(
        http(phone, "POST", route, owner, Some(&invalid)),
        (400, json!({"error": "expected only machine and botId"}))
    );
    assert_eq!(
        http(phone, "GET", route, owner, None),
        (405, json!({"error": "that method is not served there"}))
    );
    assert_eq!(listed_bots(&relay), [bot.clone(), other.clone()]);
    assert_eq!(
        http(phone, "POST", route, owner, Some(&delete(&bot))),
        (
            200,
            json!({"machine": "this", "botId": bot, "deleted": true})
        )
    );
    assert_eq!(listed_bots(&relay), vec![other.clone()]);
    assert_eq!(
        http(phone, "POST", route, owner, Some(&delete(&bot))),
        (200, json!({"error": "private bot not found"}))
    );
    assert_eq!(listed_bots(&relay), [other]);
}

/// The folder the server keeps its state in.
fn state_dir(scratch: &Scratch) -> PathBuf {
    scratch.0.join("state")
}

/// What the server started each of its agents with, oldest first: the
/// stand-in records its arguments there. Without the extension every Gentle
/// Shell gets ([`every_gentle_shell_session_gets_run_agent`]).
fn agents_started(scratch: &Scratch) -> Vec<String> {
    std::fs::read_to_string(state_dir(scratch).join("agents.args"))
        .unwrap_or_default()
        .lines()
        .map(|args| args.replacen(&run_agent_args(scratch), "", 1))
        .collect()
}

fn run_agent_args(scratch: &Scratch) -> String {
    let file = state_dir(scratch).join("extensions").join("run-agent.mjs");
    format!(" --extension {}", file.display())
}

/// The pid of each agent the server started, oldest first.
fn agent_pids(scratch: &Scratch) -> Vec<String> {
    std::fs::read_to_string(state_dir(scratch).join("agents.pids"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// How many of the agents the server started still run.
fn running_agents(scratch: &Scratch) -> usize {
    agent_pids(scratch)
        .iter()
        .filter(|pid| running(pid))
        .count()
}

/// Session `id` as the list last said it, once `holds`.
fn entry_where(connection: &Connection, id: &str, holds: impl Fn(&Value) -> bool) -> Value {
    loop {
        let listed = next(connection, "sessions");
        let entry = listed["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["id"] == id)
            .cloned();
        if let Some(entry) = entry
            && holds(&entry)
        {
            return entry;
        }
    }
}

/// The sessions the server saved, as text.
fn saved_sessions(scratch: &Scratch) -> String {
    std::fs::read_to_string(state_dir(scratch).join("sessions.json")).unwrap_or_default()
}

/// Wait for its conversation file to be saved before it goes to sleep.
fn waiting_for_its_file(scratch: &Scratch) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !saved_sessions(scratch).contains("conversation.jsonl") {
        assert!(
            std::time::Instant::now() < deadline,
            "its conversation file was not saved: {}",
            saved_sessions(scratch)
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The `error` the server refuses `message` with.
fn refused(connection: &Connection, message: &Value) -> Value {
    connection.send(message).unwrap();
    next(connection, "error")
}

/// Send `command` as `id` and wait until its answer came and the list says
/// `state`, in whichever order the server sends them.
fn sent(connection: &Connection, session: &str, id: &str, command: Value, state: &str) {
    connection
        .send(&relay::request(session, id, command))
        .unwrap();
    let (mut answered, mut listed) = (false, false);
    while !(answered && listed) {
        let message =
            plain::first_message(connection, Duration::from_secs(10)).expect("no answer came");
        match message["type"].as_str() {
            Some("response") if message["id"] == id => answered = true,
            Some("sessions") if message["sessions"][0]["state"] == state => listed = true,
            _ => {}
        }
    }
}

/// Wait out the server's quiet period: an explicit `hibernate` is refused
/// while a client message or an activity change is that recent (the `QUIET`
/// of `host.rs`), so a test that means to sleep a session which just did
/// something waits first.
fn quiet() {
    std::thread::sleep(Duration::from_millis(2_500));
}

/// Put `session` to sleep and wait for the list to say so; why it was
/// refused, when it was.
fn hibernated(connection: &Connection, session: &str) -> Value {
    connection.send(&relay::hibernate(session)).unwrap();
    loop {
        let message =
            plain::first_message(connection, Duration::from_secs(10)).expect("no answer came");
        match message["type"].as_str() {
            Some("error") => panic!("hibernation was refused: {}", message["message"]),
            Some("sessions") if message["sessions"][0]["hibernated"] == true => {
                return message["sessions"][0].clone();
            }
            _ => {}
        }
    }
}

#[test]
fn hibernating_stops_the_agent_keeps_the_session_listed_and_a_prompt_wakes_it() {
    let scratch = Scratch::new("hib");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let conversation = project.join("conversation.jsonl");
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    let pid = agent_pids(&scratch).first().cloned().unwrap();
    assert!(running(&pid), "{pid} does not run");

    // Still listed, asleep, with its agent (and whatever it started) gone.
    quiet();
    let entry = hibernated(&client, &session);
    assert_eq!(entry["id"], session.as_str());
    assert_eq!(entry["title"], "project");
    assert_eq!(entry["state"], "idle");
    assert!(gone(&pid), "the agent still runs");

    // The client attached when it went to sleep is not detached: a prompt
    // wakes it, resuming its own conversation, and the answer comes back.
    // Before it, a snapshot tells the client another agent answers now
    // (#1173).
    client
        .send(&relay::request(
            &session,
            "p2",
            json!({"type": "prompt", "message": "again"}),
        ))
        .unwrap();
    let mut before = Vec::new();
    let answer = loop {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no response");
        if message["type"] == "response" {
            break message;
        }
        before.push(message);
    };
    assert_eq!(answer["id"], "p2");
    let snapshot = before
        .iter()
        .find(|message| message["type"] == "snapshot")
        .unwrap_or_else(|| panic!("no snapshot after the wake: {before:?}"));
    assert_eq!(snapshot["session"], session.as_str());
    // The snapshot says so on its own (#1649).
    assert!(
        !before.iter().any(|m| m["type"] == "agent_replaced"),
        "{before:?}"
    );
    let started = agents_started(&scratch);
    assert_eq!(started.len(), 2, "{started:?}");
    assert_eq!(
        started[1],
        format!("--mode rpc --session {}", conversation.display())
    );
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0].get("hibernated"), None, "{listed}");
    assert_eq!(listed["sessions"][0]["state"], "idle");
}

/// A paged attachment that stays attached through hibernation gets a paged
/// snapshot of the agent that wakes, not one refused as stale (#1173).
#[test]
fn a_paged_attachment_keeps_its_history_pages_after_a_wake() {
    let scratch = Scratch::new("hib-paged");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    let messages = vec![json!({"role":"user","content":"hello"}); 51];
    std::fs::write(cwd.join("pages"), serde_json::to_vec(&messages).unwrap()).unwrap();
    let first = history_attach(&client, &session);
    assert!(first["historyPage"].is_object(), "{first}");
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);

    client
        .send(&relay::request(
            &session,
            "p2",
            json!({"type": "prompt", "message": "again"}),
        ))
        .unwrap();
    let woken = next(&client, "snapshot");
    assert_eq!(woken.get("historyError"), None, "{woken}");
    assert!(woken["historyPage"].is_object(), "{woken}");
}

/// A paged session woken by a client's own `get_messages` answers it with a
/// page and a cursor that reads on, not a refresh refused as superseded by
/// the wake's snapshot (#1173).
#[test]
fn a_get_messages_that_wakes_a_paged_session_answers_with_its_page() {
    let scratch = Scratch::new("hib-get");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    let messages = vec![json!({"role":"user","content":"hello"}); 51];
    std::fs::write(cwd.join("pages"), serde_json::to_vec(&messages).unwrap()).unwrap();
    history_attach(&client, &session);
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);

    let answer = history_request(&client, &session, json!({"type": "get_messages"}));
    assert_eq!(answer["success"], true, "{answer}");
    assert_eq!(answer["data"].get("historyError"), None, "{answer}");
    let cursor = &answer["data"]["historyPage"]["before"];
    assert!(cursor.is_string(), "{answer}");
    let page = history_request(
        &client,
        &session,
        json!({"type": "get_history_page", "cursor": cursor}),
    );
    assert_eq!(page["success"], true, "{page}");
    assert!(
        page["data"]["messages"]
            .as_array()
            .is_some_and(|m| !m.is_empty()),
        "{page}"
    );
}

/// Of what a client got from a wake without a snapshot, one message says
/// another agent answers now, before anything that agent said (#1649).
fn assert_agent_replaced_once(session: &str, messages: &[Value]) {
    let told = json!({"type": "agent_replaced", "session": session});
    let first = messages.iter().find(|message| {
        matches!(
            message["type"].as_str(),
            Some("agent_replaced" | "event" | "response")
        )
    });
    assert_eq!(first, Some(&told), "{messages:?}");
    let times = messages.iter().filter(|m| m["type"] == "agent_replaced");
    assert_eq!(times.count(), 1, "{messages:?}");
}

/// A wake whose new agent can't be read for a snapshot (its `get_state`
/// fails) sends no made-up snapshot: the client keeps following, and the
/// waking prompt is answered once, as the agent answered it (#1173).
#[test]
fn a_wake_whose_snapshot_fails_answers_the_waking_request_once() {
    let scratch = Scratch::new("hib-unread");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &session);
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);
    std::fs::write(state_dir(&scratch).join("no-state"), b"").unwrap();

    let prompt = |id: &str| relay::request(&session, id, json!({"type": "prompt", "message": id}));
    client.send(&prompt("p2")).unwrap();
    let mut seen = Vec::new();
    loop {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no answer");
        let answered = message["type"] == "response" && message["id"] == "p2";
        seen.push(message);
        if answered {
            break;
        }
    }
    assert!(
        !seen
            .iter()
            .any(|m| m["type"] == "snapshot" || m["type"] == "detached"),
        "{seen:?}"
    );
    // Still following: the next request is answered too, and p2 never again.
    client.send(&prompt("p3")).unwrap();
    let mut after = Vec::new();
    loop {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no p3");
        let answered = message["type"] == "response" && message["id"] == "p3";
        after.push(message);
        if answered {
            break;
        }
    }
    assert!(!after.iter().any(|m| m["id"] == "p2"), "{after:?}");
    seen.append(&mut after);
    assert_agent_replaced_once(&session, &seen);
    assert_eq!(agents_started(&scratch).len(), 2);
}

/// A wake whose new agent never answers the snapshot's `get_state` waits
/// a bounded time for it, then goes on as when that read fails: the client
/// keeps following, and the waking prompt is answered once, as the agent
/// answered it (#1173).
#[test]
fn a_wake_whose_snapshot_read_stalls_answers_the_waking_request_once() {
    let scratch = Scratch::new("hib-stall");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &session);
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);
    std::fs::write(cwd.join("stall-state"), b"").unwrap();

    let prompt = |id: &str| relay::request(&session, id, json!({"type": "prompt", "message": id}));
    client.send(&prompt("p2")).unwrap();
    let mut seen = Vec::new();
    loop {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no answer");
        let answered = message["type"] == "response" && message["id"] == "p2";
        seen.push(message);
        if answered {
            break;
        }
    }
    assert!(
        !seen
            .iter()
            .any(|m| m["type"] == "snapshot" || m["type"] == "detached"),
        "{seen:?}"
    );
    // Still following: the next request is answered too, and p2 never again.
    client.send(&prompt("p3")).unwrap();
    let mut after = Vec::new();
    loop {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no p3");
        let answered = message["type"] == "response" && message["id"] == "p3";
        after.push(message);
        if answered {
            break;
        }
    }
    assert!(!after.iter().any(|m| m["id"] == "p2"), "{after:?}");
    seen.append(&mut after);
    assert_agent_replaced_once(&session, &seen);
    assert_eq!(agents_started(&scratch).len(), 2);
}

/// A wake whose new agent never answers the snapshot's `get_messages` but
/// runs the waking request loses nothing it said meanwhile: with no snapshot
/// to hold it, the client gets it in order, once (#1173).
#[test]
fn a_wake_whose_messages_read_stalls_keeps_what_the_agent_said() {
    let scratch = Scratch::new("hib-stall-messages");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &session);
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);
    std::fs::write(cwd.join("stall-messages"), b"").unwrap();

    let mut seen = Vec::new();
    for (id, command) in [
        ("r2", json!({"type": "run"})),
        ("q3", json!({"type": "ask", "tag": "go"})),
        ("p4", json!({"type": "prompt", "message": "more"})),
    ] {
        client.send(&relay::request(&session, id, command)).unwrap();
        loop {
            let message =
                plain::first_message(&client, Duration::from_secs(10)).expect("no answer");
            let answered = message["type"] == "response" && message["id"] == id;
            match message["type"].as_str() {
                Some("event") => seen.push(message["record"]["type"].clone()),
                Some("response") => seen.push(message["id"].clone()),
                Some("agent_replaced") => seen.push(message["type"].clone()),
                Some("snapshot" | "detached") => panic!("{message}"),
                _ => {}
            }
            if answered {
                break;
            }
        }
    }
    assert_eq!(
        seen,
        [
            "agent_replaced",
            "agent_start",
            "r2",
            "extension_ui_request",
            "q3",
            "p4"
        ]
    );
    assert_eq!(agents_started(&scratch).len(), 2);
}

/// What a woken agent says while it starts reaches every client still
/// attached, once: its question in the snapshot (as a record for the bridge,
/// which has none) and its status after it (#1173).
#[test]
fn a_wake_gives_every_attached_client_what_the_agent_said_starting() {
    let scratch = Scratch::new("hib-start");
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .arg("--web-local")
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let client = scratch.client();
    client.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&client);
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &session);
    let request = |id: &str, command: Value| {
        client.send(&relay::request(&session, id, command)).unwrap();
    };
    request("p1", json!({"type": "prompt", "message": "hi"}));
    next(&client, "response");
    waiting_for_its_file(&scratch);
    let mut phone = Events::open(
        (port, web.prefix.as_str()),
        &format!("/api/session?machine=this&session={session}"),
    );
    phone.next_of("snapshot");
    let mut bridge = Bridge::start(&scratch, &session);
    // Answered: it is attached.
    bridge.send(r#"{"type":"get_state","id":"b1"}"#);
    assert_eq!(bridge.next()["id"], "b1");
    quiet();
    hibernated(&client, &session);
    std::fs::write(
        cwd.join("startup"),
        r#"sleep 1
printf '%s\n' '{"type":"extension_ui_request","id":"s1","method":"setStatus","statusKey":"k","statusText":"ready"}'
printf '%s\n' '{"type":"extension_ui_request","id":"q1","method":"confirm","title":"Go?","message":"Sure?"}'
"#,
    )
    .unwrap();

    request("p2", json!({"type": "prompt", "message": "again"}));
    // Its `agent_start` is the last record each one is read up to.
    request("r3", json!({"type": "run"}));
    let of_snapshot = |snapshot: &Value| {
        let questions = snapshot["questions"].as_array().unwrap();
        let ids: Vec<_> = questions.iter().map(|q| q["id"].clone()).collect();
        json!({ "snapshot": ids })
    };
    let of_record = |record: &Value| match record["type"].as_str() {
        Some("extension_ui_request") => record["id"].clone(),
        _ => record["type"].clone(),
    };
    let expected = [
        json!({"snapshot": ["q1"]}),
        json!("s1"),
        json!("agent_start"),
    ];

    let mut seen = Vec::new();
    while seen.last() != Some(&json!("agent_start")) {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no record");
        match message["type"].as_str() {
            Some("snapshot") => seen.push(of_snapshot(&message)),
            Some("event") => seen.push(of_record(&message["record"])),
            _ => {}
        }
    }
    assert_eq!(seen, expected, "the relay client");

    let mut seen = Vec::new();
    while seen.last() != Some(&json!("agent_start")) {
        match phone.next() {
            (name, data) if name == "snapshot" => seen.push(of_snapshot(&data)),
            (name, data) if name == "record" => seen.push(of_record(&data)),
            _ => {}
        }
    }
    assert_eq!(seen, expected, "the phone");

    let mut seen = Vec::new();
    while seen.last() != Some(&json!("agent_start")) {
        seen.push(of_record(&bridge.next()));
    }
    assert_eq!(seen, ["q1", "s1", "agent_start"], "the bridge");
}

/// A client as the app's tab follows a session: what its conversation shows
/// of the snapshots and the records it gets.
struct Following {
    connection: Connection,
    shown: gentle_core::transcript::Transcript,
}

impl Following {
    fn new(connection: Connection) -> Self {
        Self {
            connection,
            shown: Default::default(),
        }
    }

    /// Follow `session`, up to its snapshot.
    fn attach(&mut self, session: &str) {
        self.connection.send(&relay::attach(session)).unwrap();
        self.until("snapshot");
    }

    /// Take what comes, up to a snapshot or a record of `kind`.
    fn until(&mut self, kind: &str) {
        loop {
            let message = plain::first_message(&self.connection, Duration::from_secs(30))
                .unwrap_or_else(|| panic!("no {kind} came"));
            let came = match message["type"].as_str() {
                Some("snapshot") => {
                    let messages = message["messages"].as_array().unwrap();
                    self.shown.load_messages(messages);
                    if message["state"]["isStreaming"] == true {
                        self.shown.resume(messages);
                    }
                    &message["type"]
                }
                Some("event") => {
                    self.shown.apply(&message["record"]);
                    &message["record"]["type"]
                }
                Some("error" | "detached") => panic!("{message}"),
                _ => continue,
            };
            if came == kind {
                return;
            }
        }
    }

    /// Who said what, in order.
    fn says(&self) -> Vec<String> {
        use gentle_core::transcript::{Block, Item};
        let item = |item: &Item| match item {
            Item::User { text, .. } => format!("user: {text}"),
            Item::Assistant {
                blocks,
                streaming: false,
                error: None,
            } => {
                let text = blocks.iter().filter_map(|block| match block {
                    Block::Text(text) => Some(text.as_str()),
                    _ => None,
                });
                format!("agent: {}", text.collect::<String>())
            }
            other => format!("{other:?}"),
        };
        self.shown.items.iter().map(item).collect()
    }
}

/// One client's prompt wakes a session that others followed when it went to
/// sleep. One of them kept its connection. Two lost theirs and came back
/// while it slept, which leaves their tabs out until they are shown: here
/// with the answer half written, and with it in the agent's messages but its
/// end not told yet. All show the prompt and its answer, once (#1504).
#[test]
fn every_client_of_a_woken_session_shows_the_prompt_and_its_answer_once() {
    let scratch = Scratch::new("hib-reply");
    let cwd = scratch.project().join("project");
    let write = |name: &str, bytes: Vec<u8>| std::fs::write(cwd.join(name), bytes).unwrap();
    let pages = |messages: &[&Value]| write("pages", serde_json::to_vec(messages).unwrap());
    let emit = |records: &[Value]| {
        let lines = records.iter().map(|record| format!("{record}\n"));
        write("emit", lines.collect::<String>().into_bytes());
    };
    let user = |text: &str| json!({"role": "user", "content": text});
    let agent = |at: u64, text: &str| {
        json!({"role": "assistant", "timestamp": at, "stopReason": "stop",
            "content": [{"type": "thinking", "thinking": ""}, {"type": "text", "text": text}]})
    };
    let (hello, hi) = (user("hello"), agent(1, "Hi"));
    let (asked, answer) = (user("say-emit"), agent(2, "Connected"));
    let delta = |text: &str| {
        json!({"type": "message_update", "assistantMessageEvent":
            {"type": "text_delta", "contentIndex": 1, "delta": text}})
    };
    pages(&[&hello, &hi]);

    let mut sender = Following::new(scratch.client());
    let session = open_for_sweep(&sender.connection, &cwd);
    sender.attach(&session);
    let [mut stayed, mut midway, mut at_its_end] = std::array::from_fn(|_| {
        let mut client = Following::new(scratch.client());
        client.attach(&session);
        client
    });
    waiting_for_its_file(&scratch);
    // Refused while something just happened: asked until it sleeps.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        sender.connection.send(&relay::hibernate(&session)).unwrap();
        let slept = loop {
            let message = plain::first_message(&sender.connection, Duration::from_secs(30))
                .expect("no answer came");
            match message["type"].as_str() {
                Some("error") => break false,
                Some("sessions") if message["sessions"][0]["hibernated"] == true => break true,
                _ => {}
            }
        };
        if slept {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "it never slept");
        std::thread::sleep(Duration::from_millis(100));
    }
    for client in [&mut midway, &mut at_its_end] {
        client.connection = scratch.client();
        client.connection.send(&json!({"type": "list"})).unwrap();
        entry_where(&client.connection, &session, |entry| {
            entry["hibernated"] == true
        });
    }

    emit(&[
        json!({"type": "agent_start"}),
        json!({"type": "message_start", "message": asked}),
        json!({"type": "message_end", "message": asked}),
        json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
        delta("Conn"),
    ]);
    let send = |id: &str, command: Value| relay::request(&session, id, command);
    sender
        .connection
        .send(&send(
            "p1",
            json!({"type": "prompt", "message": "say-emit"}),
        ))
        .unwrap();
    sender.until("message_update");
    stayed.until("message_update");
    write("agent-busy", b"isStreaming\n".to_vec());
    pages(&[&hello, &hi, &asked]);
    midway.attach(&session);
    pages(&[&hello, &hi, &asked, &answer]);
    at_its_end.attach(&session);
    emit(&[
        json!({"type": "message_end", "message": answer}),
        json!({"type": "agent_settled", "aborted": false}),
    ]);
    sender
        .connection
        .send(&send("e1", json!({"type": "emit"})))
        .unwrap();

    for (name, client) in [
        ("the one that sent it", &mut sender),
        ("the one that stayed", &mut stayed),
        ("the one shown midway", &mut midway),
        ("the one shown at its end", &mut at_its_end),
    ] {
        client.until("agent_settled");
        assert_eq!(
            client.says(),
            [
                "user: hello",
                "agent: Hi",
                "user: say-emit",
                "agent: Connected"
            ],
            "{name}"
        );
    }
    assert_eq!(agents_started(&scratch).len(), 2);
}

/// An agent slow to start still gives its snapshot: the wait for it counts
/// from the agent's first record, not from the wake (#1173).
#[test]
fn a_wake_whose_agent_is_slow_to_start_still_sends_its_snapshot() {
    let scratch = Scratch::new("hib-slow");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    attach_for_sweep(&client, &session);
    let prompt = |id: &str| {
        let command = json!({"type": "prompt", "message": id});
        client.send(&relay::request(&session, id, command)).unwrap();
    };
    prompt("p1");
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);
    std::fs::write(cwd.join("startup"), "sleep 6\n").unwrap();

    prompt("p2");
    let mut seen = Vec::new();
    while seen.last() != Some(&json!("response")) {
        let message = plain::first_message(&client, Duration::from_secs(10)).expect("no answer");
        if message["type"] == "snapshot" || message["type"] == "response" {
            seen.push(message["type"].clone());
        }
    }
    assert_eq!(seen, ["snapshot", "response"]);
}

/// An attach whose `get_state` fails still shows the conversation its
/// `get_messages` read: only a wake goes without a snapshot (#1173).
#[test]
fn an_attach_whose_state_fails_keeps_its_conversation() {
    let scratch = Scratch::new("attach-unread");
    let client = scratch.client();
    let cwd = scratch.project().join("project");
    let session = open_for_sweep(&client, &cwd);
    std::fs::write(state_dir(&scratch).join("no-state"), b"").unwrap();
    let snapshot = attach_for_sweep(&client, &session);
    let messages = snapshot["messages"].as_array();
    assert!(messages.is_some_and(|m| !m.is_empty()), "{snapshot}");
}

fn client_with_production_idle_floor(scratch: &Scratch) -> Connection {
    let mut command = scratch.command("stdio");
    command.env_remove("GENTLE_SHELL_SERVER_TEST_IDLE_FLOOR_SECS");
    Scratch::greet(command).0
}

fn idle_timeout(client: &Connection, seconds: Option<u64>) -> Value {
    run_request(client, &relay::idle_timeout("timeout", seconds))
}

fn assert_idle_timeout(client: &Connection, set: Option<u64>, expected: u64) {
    assert_eq!(
        idle_timeout(client, set),
        json!({"type": "idle_timeout", "id": "timeout", "seconds": expected})
    );
}

fn open_for_sweep(client: &Connection, cwd: &Path) -> String {
    let opened = run_request(client, &relay::open("open", cwd.to_str().unwrap()));
    assert_eq!(opened["type"], "opened", "{opened}");
    opened["session"].as_str().unwrap().to_owned()
}

fn attach_for_sweep(client: &Connection, session: &str) -> Value {
    client.send(&relay::attach(session)).unwrap();
    let snapshot = next(client, "snapshot");
    assert_eq!(snapshot["session"], session);
    snapshot
}

/// Turn the idle timeout on and wait until the sweep puts a session to sleep
/// that did something just now, in a folder of its own: any other that did
/// nothing since, and wasn't at work, slept too.
fn sweeps_an_idle_one(client: &Connection, scratch: &Scratch) {
    let folder = scratch.0.join("idle");
    std::fs::create_dir(&folder).unwrap();
    let idle = open_for_sweep(client, &folder);
    attach_for_sweep(client, &idle);
    let prompt = relay::request(&idle, "idle", json!({"type": "prompt", "message": "hi"}));
    assert_eq!(run_request(client, &prompt)["record"]["success"], true);
    assert_idle_timeout(client, Some(1), 1);
    entry_where(client, &idle, |entry| entry["hibernated"] == true);
}

fn awake_for_sweep(client: &Connection, session: &str, activity: &str) -> Value {
    client.send(&json!({"type": "list"})).unwrap();
    let entry = entry_where(client, session, |entry| entry["state"] == activity);
    assert_eq!(entry.get("hibernated"), None, "{entry}");
    entry
}

#[test]
fn idle_sweep_setting_defaults_to_thirty_minutes_and_zero_stays_off_after_restart() {
    let scratch = Scratch::new("ist");
    let client = client_with_production_idle_floor(&scratch);
    assert_idle_timeout(&client, None, 1800);
    assert_idle_timeout(&client, Some(0), 0);
    for seconds in [json!(-1), json!("0"), Value::Null] {
        assert_eq!(
            run_request(
                &client,
                &json!({"type": "idle_timeout", "id": "invalid", "seconds": seconds})
            ),
            json!({"type": "error", "id": "invalid", "message": "seconds must be a non-negative integer"})
        );
        assert_idle_timeout(&client, None, 0);
    }
    stop_server(&scratch, client);
    let client = client_with_production_idle_floor(&scratch);
    assert_idle_timeout(&client, None, 0);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_leaves_an_agent_awake_until_the_timeout_is_enabled() {
    let scratch = Scratch::new("ison");
    let (client, hello) = scratch.client_greeted();
    assert!(relay::supports_idle_timeout(&hello));
    assert_idle_timeout(&client, Some(0), 0);
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    let snapshot = attach_for_sweep(&client, &session);
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    quiet();
    let reply = run_request(
        &client,
        &relay::request(&session, "state", json!({"type": "get_state"})),
    );
    assert_eq!(reply["record"]["success"], true);
    awake_for_sweep(&client, &session, "idle");
    assert_eq!(agents_started(&scratch), ["--mode rpc"]);
    assert_eq!(running_agents(&scratch), 1);
    // The same old idle session becomes eligible once the setting is on.
    assert_idle_timeout(&client, Some(1), 1);
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_stops_a_headless_agent_and_keeps_its_conversation() {
    let scratch = Scratch::new("ish");
    let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
    let client = scratch.client();
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    let command = relay::request(
        &session,
        "first",
        json!({"type": "prompt", "message": "hi"}),
    );
    assert_eq!(run_request(&client, &command)["record"]["success"], true);
    let pid = agent_pids(&scratch).remove(0);
    assert_idle_timeout(&client, Some(1), 1);
    drop(client);
    assert!(gone(&pid), "the idle headless agent still runs");

    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    let entry = entry_where(&client, &session, |entry| entry["hibernated"] == true);
    assert_eq!(entry["cwd"], project.to_str().unwrap());
    assert_eq!(entry["state"], "idle");
    assert_eq!(
        attach_for_sweep(&client, &session)["messages"][0]["content"],
        format!("resumed {}", project.join("conversation.jsonl").display())
    );
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_retains_an_attachment_and_a_prompt_resumes_the_conversation() {
    let scratch = Scratch::new("isa");
    let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
    let client = scratch.client();
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    let pid = agent_pids(&scratch).remove(0);
    assert_idle_timeout(&client, Some(1), 1);
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
    // Off, or it could sleep again before what follows is read.
    assert_idle_timeout(&client, Some(0), 0);
    let reply = run_request(
        &client,
        &relay::request(
            &session,
            "wake",
            json!({"type": "prompt", "message": "again"}),
        ),
    );
    assert_eq!(reply["type"], "response", "{reply}");
    assert_eq!(reply["record"]["success"], true);
    awake_for_sweep(&client, &session, "idle");
    assert!(gone(&pid), "the old agent still runs");
    assert_eq!(
        agents_started(&scratch),
        [
            "--mode rpc".to_owned(),
            format!(
                "--mode rpc --session {}",
                project.join("conversation.jsonl").display()
            )
        ]
    );
}

/// A session a client holds is left awake by the idle sweep while that
/// client is connected, held though not attached or held by the client
/// attached to it; the hold released (`detach`), the next sweep sleeps it.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_leaves_a_held_session_awake_until_its_client_lets_go() {
    let scratch = Scratch::new("ishold");
    let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
    let client = scratch.client();
    let holder = scratch.client();
    assert_idle_timeout(&client, Some(1), 1);

    // Held by a client that isn't attached to it.
    let held = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &held);
    client.send(&relay::detach(&held)).unwrap();
    next(&client, "detached");
    let pid = agent_pids(&scratch)
        .last()
        .cloned()
        .expect("an agent started");
    holder.send(&relay::hold(&held)).unwrap();
    sweeps();
    awake_for_sweep(&client, &held, "idle");
    assert!(running(&pid), "the held session's agent stopped");

    // Its hold gone, the next sweep sleeps it.
    holder.send(&relay::detach(&held)).unwrap();
    let asleep = entry_where(&client, &held, |entry| entry["hibernated"] == true);
    assert_eq!(asleep["id"], held.as_str());
    assert!(gone(&pid), "the released session's agent still runs");
    client.send(&relay::close(&held)).unwrap();
    until_listed(&client, &[]);

    // Held by the client attached to it.
    let attached = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &attached);
    let pid = agent_pids(&scratch)
        .last()
        .cloned()
        .expect("an agent started");
    client.send(&relay::hold(&attached)).unwrap();
    sweeps();
    awake_for_sweep(&client, &attached, "idle");
    assert!(running(&pid), "the attached held session's agent stopped");

    // One detach lets go of both, idle now and attached to nobody: the sweep
    // sleeps it.
    client.send(&relay::detach(&attached)).unwrap();
    next(&client, "detached");
    let asleep = entry_where(&client, &attached, |entry| entry["hibernated"] == true);
    assert_eq!(asleep["id"], attached.as_str());
    assert!(gone(&pid), "the detached session's agent still runs");
}

/// Attaching a session the client holds does not let go of the hold: the
/// sweep still leaves it awake. Once its `detach` releases both, the sweep
/// sleeps it as an attached or idle session always could.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn attaching_a_held_session_keeps_its_hold() {
    let scratch = Scratch::new("iholdattach");
    let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
    let client = scratch.client();
    assert_idle_timeout(&client, Some(1), 1);
    let session = open_for_sweep(&client, &project);
    client.send(&relay::hold(&session)).unwrap();
    attach_for_sweep(&client, &session);
    let pid = agent_pids(&scratch)
        .last()
        .cloned()
        .expect("an agent started");
    sweeps();
    awake_for_sweep(&client, &session, "idle");
    assert!(running(&pid), "attaching cleared its hold");

    client.send(&relay::detach(&session)).unwrap();
    next(&client, "detached");
    let asleep = entry_where(&client, &session, |entry| entry["hibernated"] == true);
    assert_eq!(asleep["id"], session.as_str());
    assert!(gone(&pid), "the detached session's agent still runs");
}

/// An explicit `hibernate` still puts a held session to sleep.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn an_explicit_hibernate_puts_a_held_session_to_sleep() {
    let scratch = Scratch::new("iholdx");
    let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
    let client = scratch.client();
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    let pid = agent_pids(&scratch)
        .last()
        .cloned()
        .expect("an agent started");
    client.send(&relay::hold(&session)).unwrap();
    quiet();
    let entry = hibernated(&client, &session);
    assert_eq!(entry["id"], session.as_str());
    assert!(gone(&pid), "the explicit hibernate stopped nothing");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_skips_a_timed_out_agent_on_the_next_pass() {
    let scratch = Scratch::new("isretry");
    let client = scratch.client();
    let stalled = scratch.0.join("project");
    let stalled_session = open_for_sweep(&client, &stalled);
    waiting_for_its_file(&scratch);
    std::fs::write(stalled.join("stall-state"), "").unwrap();
    let probes = stalled.join("state-probes");
    assert_idle_timeout(&client, Some(1), 1);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !probes.exists() {
        assert!(std::time::Instant::now() < deadline, "no probe started");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Open a healthy session during the first probe's wait. It can only
    // sleep on a later pass, and should not have to wait for another probe.
    let healthy = scratch.0.join("healthy");
    std::fs::create_dir(&healthy).unwrap();
    std::fs::write(healthy.join("log-sleep"), "").unwrap();
    let healthy_session = open_for_sweep(&client, &healthy);
    entry_where(&client, &healthy_session, |entry| {
        entry["hibernated"] == true
    });
    assert!(gone(agent_pids(&scratch).last().unwrap()));
    let order = std::fs::read_to_string(probes).unwrap();
    assert!(order.starts_with("probe\nhealthy\n"), "{order}");
    awake_for_sweep(&client, &stalled_session, "idle");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_is_not_postponed_by_relay_or_agent_reads() {
    let scratch = Scratch::new("isp");
    let client = scratch.client();
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    let first = awake_for_sweep(&client, &session, "idle");
    assert_idle_timeout(&client, Some(1), 1);
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    let (send, received) = std::sync::mpsc::channel();
    let incoming = client.incoming().clone();
    let reader = std::thread::spawn(move || {
        while let Ok(message) = incoming.recv_blocking() {
            if send.send(message).is_err() {
                break;
            }
        }
    });
    loop {
        for (id, command) in [("state", "get_state"), ("messages", "get_messages")] {
            client
                .send(&relay::request(&session, id, json!({"type": command})))
                .unwrap();
        }
        client
            .send(&relay::desktop(
                &session,
                "desktop",
                &json!({
                    "requestId": "read", "method": "get_snapshot", "params": {}
                })
                .to_string(),
            ))
            .unwrap();
        client.send(&json!({"type": "list"})).unwrap();
        let next_poll = std::time::Instant::now() + Duration::from_millis(150);
        while let Ok(message) =
            received.recv_timeout(next_poll.saturating_duration_since(std::time::Instant::now()))
        {
            if message["type"] != "sessions" {
                continue;
            }
            let entry = &message["sessions"][0];
            if entry["hibernated"] == true {
                // A poll can already be in flight and wake it. The ordered
                // asleep announcement proves it was idle long enough.
                drop(received);
                drop(client);
                reader.join().unwrap();
                return;
            }
            assert_eq!(entry["since"], first["since"], "a read counted as activity");
        }
        assert!(
            std::time::Instant::now() < deadline,
            "polling kept the session awake"
        );
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_wakes_a_never_used_session_fresh_in_the_same_folder() {
    let scratch = Scratch::new("isf");
    let project = std::fs::canonicalize(scratch.0.join("project")).unwrap();
    std::fs::write(project.join("no-file"), "").unwrap();
    let client = scratch.client();
    let session = open_for_sweep(&client, &project);
    assert_eq!(
        attach_for_sweep(&client, &session)["state"],
        json!({"isStreaming": false})
    );
    assert_idle_timeout(&client, Some(1), 1);
    let entry = entry_where(&client, &session, |entry| entry["hibernated"] == true);
    assert_eq!(entry["cwd"], project.to_str().unwrap());
    // Off, or it could sleep again before what follows is read.
    assert_idle_timeout(&client, Some(0), 0);
    let reply = run_request(
        &client,
        &relay::request(&session, "show", json!({"type": "get_state"})),
    );
    assert_eq!(reply["record"]["data"], json!({"isStreaming": false}));
    awake_for_sweep(&client, &session, "idle");
    assert_eq!(agents_started(&scratch), ["--mode rpc", "--mode rpc"]);
    assert_idle_timeout(&client, Some(1), 1);
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_does_not_stop_a_prompt_with_a_slow_ack() {
    let scratch = Scratch::new("iss");
    let client = scratch.client();
    let project = scratch.0.join("project");
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    client
        .send(&relay::request(
            &session,
            "prompt",
            json!({"type": "prompt", "message": "late-continuation"}),
        ))
        .unwrap();
    let barrier = relay::request(&session, "barrier", json!({"type": "get_state"}));
    assert_eq!(run_request(&client, &barrier)["record"]["success"], true);
    let sent_at = awake_for_sweep(&client, &session, "idle")["since"]
        .as_u64()
        .unwrap();
    // Only now, with the prompt written: an idle session may sleep before it.
    sweeps_an_idle_one(&client, &scratch);
    awake_for_sweep(&client, &session, "idle");
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session is running a turn");
    // Off, or it could sleep between the ack and the start.
    assert_idle_timeout(&client, Some(0), 0);
    std::fs::write(project.join("release-ack"), "").unwrap();
    let ack = next(&client, "response");
    assert_eq!(ack["id"], "prompt");
    assert_eq!(ack["record"]["success"], true);
    // It is quiet since the ack, not since the prompt.
    let entry = awake_for_sweep(&client, &session, "idle");
    assert!(
        entry["since"].as_u64().unwrap() >= sent_at + 1_000,
        "{entry}"
    );
    std::fs::write(project.join("release-start"), "").unwrap();
    entry_where(&client, &session, |entry| entry["state"] == "working");
    assert_eq!(agents_started(&scratch), ["--mode rpc", "--mode rpc"]);
    sent(
        &client,
        &session,
        "settle",
        json!({"type": "settle"}),
        "idle",
    );
    assert_idle_timeout(&client, Some(1), 1);
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_keeps_a_slow_prompt_after_its_sender_disconnects() {
    let scratch = Scratch::new("isdrop");
    let sender = scratch.client();
    let observer = scratch.client();
    let project = scratch.0.join("project");
    let session = open_for_sweep(&sender, &project);
    attach_for_sweep(&sender, &session);
    sender
        .send(&relay::request(
            &session,
            "prompt",
            json!({"type": "prompt", "message": "late-continuation"}),
        ))
        .unwrap();
    let barrier = relay::request(&session, "barrier", json!({"type": "get_state"}));
    assert_eq!(run_request(&sender, &barrier)["record"]["success"], true);
    let pid = agent_pids(&scratch).remove(0);
    drop(sender);
    sweeps_an_idle_one(&observer, &scratch);
    awake_for_sweep(&observer, &session, "idle");
    assert!(running(&pid));
    // Off, or it could sleep between the ack and the start.
    assert_idle_timeout(&observer, Some(0), 0);
    for release in ["release-ack", "release-start"] {
        std::fs::write(project.join(release), "").unwrap();
    }
    entry_where(&observer, &session, |entry| entry["state"] == "working");
    assert!(running(&pid));
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_keeps_an_acked_prompt_until_its_turn_finishes() {
    let scratch = Scratch::new("isheld");
    let client = scratch.client();
    // Far above QUIET until the turn runs.
    assert_idle_timeout(&client, Some(3600), 3600);
    let project = scratch.0.join("project");
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    let prompt = relay::request(
        &session,
        "prompt",
        json!({"type": "prompt", "message": "held-turn"}),
    );
    assert_eq!(run_request(&client, &prompt)["record"]["success"], true);
    let pid = agent_pids(&scratch).remove(0);
    quiet();
    awake_for_sweep(&client, &session, "idle");
    assert!(running(&pid));
    let run = relay::request(&session, "start", json!({"type": "run"}));
    assert_eq!(run_request(&client, &run)["record"]["success"], true);
    awake_for_sweep(&client, &session, "working");
    assert_idle_timeout(&client, Some(1), 1);
    let end = relay::request(&session, "end", json!({"type": "settle"}));
    assert_eq!(run_request(&client, &end)["record"]["success"], true);
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
    assert!(gone(&pid));
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_keeps_a_bot_assignment_after_its_ack_deadline() {
    let scratch = Scratch::new("islatebot");
    bot_launcher(&scratch);
    let project = scratch.0.join("project");
    std::fs::write(project.join("slow-assignment"), "").unwrap();
    let client = scratch.client();
    assert_idle_timeout(&client, Some(1), 1);
    let bot = assignment_bot(&scratch, &client);
    let assignment = submitted_assignment(
        &client,
        &assignment_submit(&bot, "sub", "one", "keep working"),
    );
    let run = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    assert_eq!(run["state"], "unconfirmed", "{run}");
    let session = run["sessionId"].as_str().unwrap();
    let pids = std::fs::read_to_string(project.join("bot-pids")).unwrap();
    let pid = pids.lines().next().unwrap();
    client.send(&json!({"type": "list"})).unwrap();
    let entry = entry_where(&client, session, |entry| {
        entry["hibernated"] == true || entry["state"] == "working"
    });
    assert_eq!(entry["state"], "working", "{entry}");
    assert!(running(pid));
    let status = run_request(
        &client,
        &bot_run("bot_assignment_status", &bot, &assignment),
    );
    assert_eq!(status["state"], "unconfirmed", "{status}");
    assert_eq!(status["sessionId"], session);
}

fn assert_work_refuses_hibernation(client: &Connection, session: &str) {
    client.send(&relay::hibernate(session)).unwrap();
    loop {
        let reply = plain::first_message(client, Duration::from_secs(10)).unwrap();
        if reply["type"] == "error" {
            assert_eq!(reply["message"], "that session is running a turn");
            assert_eq!(reply["session"], session);
            break;
        }
        if reply["type"] == "sessions" {
            assert_ne!(reply["sessions"][0]["hibernated"], true, "{reply}");
        }
    }
}

#[test]
fn a_model_change_keeps_its_quiet_window_even_with_the_sweep_disabled() {
    let scratch = Scratch::new("ism");
    let client = scratch.client();
    assert_idle_timeout(&client, Some(0), 0);
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    let change = relay::request(
        &session,
        "model",
        json!({"type": "set_model", "provider": "mock", "modelId": "mock-1"}),
    );
    assert_eq!(run_request(&client, &change)["record"]["success"], true);
    assert_work_refuses_hibernation(&client, &session);
    quiet();
    hibernated(&client, &session);
}

#[test]
fn an_unknown_desktop_method_counts_as_activity_but_a_known_read_does_not() {
    let scratch = Scratch::new("isdesk");
    let client = scratch.client();
    assert_idle_timeout(&client, Some(0), 0);
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    let request = |method| {
        relay::desktop(
            &session,
            method,
            &json!({"requestId": method, "method": method}).to_string(),
        )
    };
    assert_eq!(
        run_request(&client, &request("future_method"))["record"]["success"],
        true
    );
    assert_work_refuses_hibernation(&client, &session);
    quiet();
    assert_eq!(
        run_request(&client, &request("get_config"))["record"]["success"],
        true
    );
    hibernated(&client, &session);
}

#[test]
fn out_of_order_preflight_does_not_leave_a_finished_turn_busy() {
    let scratch = Scratch::new("order");
    let client = scratch.client();
    assert_idle_timeout(&client, Some(0), 0);
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    client
        .send(&relay::request(
            &session,
            "a",
            json!({"type": "prompt", "message": "park-older"}),
        ))
        .unwrap();
    let newer = relay::request(
        &session,
        "b",
        json!({"type": "prompt", "message": "fast-newer"}),
    );
    assert_eq!(run_request(&client, &newer)["record"]["success"], true);
    client
        .send(&relay::request(
            &session,
            "release",
            json!({"type": "fail-older"}),
        ))
        .unwrap();
    let failed = next(&client, "response");
    assert_eq!(failed["id"], "a");
    assert_eq!(failed["record"]["success"], false);
    assert_eq!(next(&client, "response")["id"], "release");
    quiet();
    hibernated(&client, &session);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_keeps_an_update_refresh_after_its_sender_disconnects() {
    let scratch = Scratch::new("isrefresh");
    let sender = scratch.client();
    let observer = scratch.client();
    let project = scratch.0.join("project");
    let session = open_for_sweep(&sender, &project);
    attach_for_sweep(&sender, &session);
    let pid = agent_pids(&scratch).remove(0);
    let payload =
        json!({"requestId": "refresh", "method": "get_update_status", "params": {"refresh": true}})
            .to_string();
    sender
        .send(&relay::desktop(&session, "refresh", &payload))
        .unwrap();
    let barrier = relay::request(&session, "barrier", json!({"type": "get_state"}));
    assert_eq!(run_request(&sender, &barrier)["record"]["success"], true);
    drop(sender);
    sweeps_an_idle_one(&observer, &scratch);
    awake_for_sweep(&observer, &session, "idle");
    assert!(running(&pid));
    std::fs::write(project.join("release-refresh"), "").unwrap();
    entry_where(&observer, &session, |entry| entry["hibernated"] == true);
    assert!(gone(&pid));
}

#[test]
fn idle_sweep_keeps_a_continuation_that_acknowledges_after_the_prior_turn() {
    let scratch = Scratch::new("iscont");
    // Keep the production floor: after the ack, the floor (not a promise
    // to match a future turn to this request) protects the gap to start.
    let client = client_with_production_idle_floor(&scratch);
    assert_idle_timeout(&client, Some(1), 1);
    let project = scratch.0.join("project");
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    sent(&client, &session, "run", json!({"type": "run"}), "working");
    client.send(&relay::request(&session, "continuation", json!({"type": "prompt", "streamingBehavior": "followUp", "message": "late-continuation"}))).unwrap();
    sent(
        &client,
        &session,
        "settle",
        json!({"type": "settle"}),
        "idle",
    );
    let pid = agent_pids(&scratch).remove(0);
    std::thread::sleep(Duration::from_secs(3));
    awake_for_sweep(&client, &session, "idle");
    assert!(running(&pid));
    // With no ack yet, even explicit hibernation must refuse after QUIET.
    assert_work_refuses_hibernation(&client, &session);
    std::fs::write(project.join("release-ack"), "").unwrap();
    let ack = next(&client, "response");
    assert_eq!(ack["id"], "continuation");
    assert_eq!(ack["record"]["success"], true);
    std::thread::sleep(Duration::from_secs(3));
    awake_for_sweep(&client, &session, "idle");
    std::fs::write(project.join("release-start"), "").unwrap();
    entry_where(&client, &session, |entry| entry["state"] == "working");
    assert_eq!(agent_pids(&scratch), std::slice::from_ref(&pid));
    assert!(running(&pid));
}

#[test]
fn idle_sweep_does_not_run_below_the_production_floor() {
    let scratch = Scratch::new("isfloor");
    let client = client_with_production_idle_floor(&scratch);
    assert_idle_timeout(&client, Some(1), 1);
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    let pid = agent_pids(&scratch).remove(0);
    std::thread::sleep(Duration::from_secs(3));
    awake_for_sweep(&client, &session, "idle");
    assert!(running(&pid));
    assert_idle_timeout(&client, None, 1);
}

const DAY: u64 = 24 * 60 * 60;

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn close_asleep(client: &Connection, seconds: Option<u64>) -> Value {
    run_request(client, &relay::close_asleep("close", seconds))
}

fn assert_close_asleep(client: &Connection, set: Option<u64>, expected: u64) {
    assert_eq!(
        close_asleep(client, set),
        json!({"type": "close_asleep", "id": "close", "seconds": expected})
    );
}

/// Session `id` as a server saved it asleep, in a folder of its own, with a
/// conversation last written `ago` seconds ago; `since` is when it went to
/// sleep, which a server from before `asleepSince` doesn't say.
fn saved_asleep(scratch: &Scratch, id: &str, ago: u64, since: Option<u64>) -> Value {
    let folder = scratch.0.join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let folder = std::fs::canonicalize(folder).unwrap();
    let file = folder.join("conversation.jsonl");
    std::fs::write(&file, format!("{id} said\n")).unwrap();
    let written = std::time::SystemTime::now() - Duration::from_secs(ago);
    let opened = std::fs::File::options().write(true).open(&file).unwrap();
    opened.set_modified(written).unwrap();
    let mut entry = json!({"id": id, "title": id, "cwd": folder,
        "sessionFile": file, "launch": null, "hibernated": true});
    if let Some(since) = since {
        entry["asleepSince"] = json!(since);
    }
    entry
}

/// What the server finds saved when it starts.
fn save_sessions(scratch: &Scratch, entries: &[Value]) {
    std::fs::create_dir_all(state_dir(scratch)).unwrap();
    std::fs::write(
        state_dir(scratch).join("sessions.json"),
        json!(entries).to_string(),
    )
    .unwrap();
}

/// The listed ids now, sorted.
fn listed_ids(client: &Connection) -> Vec<String> {
    client.send(&json!({"type": "list"})).unwrap();
    ids_of(&next(client, "sessions"))
}

fn ids_of(sessions: &Value) -> Vec<String> {
    let entries = sessions["sessions"].as_array().unwrap();
    let mut ids: Vec<_> = entries
        .iter()
        .map(|entry| entry["id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    ids
}

/// Wait for the lists the server sends `client` on its own to name `ids` only.
fn until_listed(client: &Connection, ids: &[&str]) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut now = listed_ids(client);
    while now != ids {
        assert!(
            std::time::Instant::now() < deadline,
            "still listed: {now:?}"
        );
        now = ids_of(&next(client, "sessions"));
    }
}

/// Long enough for several sweeps past the test floor.
fn sweeps() {
    std::thread::sleep(Duration::from_millis(3_500));
}

#[test]
fn close_asleep_setting_is_off_by_default_and_survives_a_restart() {
    let scratch = Scratch::new("cas");
    let mut command = scratch.command("stdio");
    command.env_remove("GENTLE_SHELL_SERVER_TEST_IDLE_FLOOR_SECS");
    let (client, hello) = Scratch::greet(command);
    assert!(relay::supports_close_asleep(&hello), "{hello}");
    assert!(relay::supports_hold(&hello), "{hello}");
    assert_close_asleep(&client, None, 0);
    assert_close_asleep(&client, Some(DAY), DAY);
    assert_eq!(
        run_request(
            &client,
            &json!({"type": "close_asleep", "id": "invalid", "seconds": -1})
        ),
        json!({"type": "error", "id": "invalid", "message": "seconds must be a non-negative integer"})
    );
    // The two settings are apart.
    assert_idle_timeout(&client, None, 1800);
    stop_server(&scratch, client);
    let client = client_with_production_idle_floor(&scratch);
    assert_close_asleep(&client, None, DAY);
    assert_idle_timeout(&client, None, 1800);
    assert_close_asleep(&client, Some(0), 0);
}

/// The sessions a bot left asleep on a machine from before `asleepSince`:
/// turned on, they close at once for every client; the ones a tab is on, or
/// that slept for less, stay, and nothing of the closed ones is lost.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_closes_twenty_old_sessions_and_keeps_the_one_with_a_tab() {
    let scratch = Scratch::new("ca20");
    let old: Vec<_> = (0..20).map(|n| format!("old{n:02}")).collect();
    let mut entries: Vec<_> = old
        .iter()
        .map(|id| saved_asleep(&scratch, id, 3 * DAY, None))
        .collect();
    entries.push(saved_asleep(&scratch, "tab", 3 * DAY, None));
    // Quiet for days, but put to sleep an hour ago.
    let hour_ago = now_ms() - 3_600_000;
    entries.push(saved_asleep(&scratch, "recent", 3 * DAY, Some(hour_ago)));
    save_sessions(&scratch, &entries);
    let app = scratch.client();
    let other = scratch.client();
    app.send(&relay::hold("tab")).unwrap();
    // Off, nothing closes.
    assert_close_asleep(&app, None, 0);
    sweeps();
    assert_eq!(listed_ids(&other).len(), 22);

    assert_close_asleep(&app, Some(DAY), DAY);
    until_listed(&other, &["recent", "tab"]);
    until_listed(&app, &["recent", "tab"]);
    sweeps();
    assert_eq!(listed_ids(&other), ["recent", "tab"]);
    assert!(agents_started(&scratch).is_empty(), "an agent started");

    // Its conversation is as it was, and opens again.
    let file = std::fs::canonicalize(scratch.0.join("old07/conversation.jsonl")).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old07 said\n");
    let folder = file.parent().unwrap().to_str().unwrap();
    let open = json!({"type": "open", "id": "again", "cwd": folder, "resume": file});
    let again = run_request(&other, &open)["session"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        attach_for_sweep(&other, &again)["messages"][0]["content"],
        format!("resumed {}", file.display())
    );
    other.send(&relay::close(&again)).unwrap();
    until_listed(&other, &["recent", "tab"]);

    // Its tab closed, nothing keeps it.
    app.send(&relay::detach("tab")).unwrap();
    until_listed(&other, &["recent"]);
    stop_server(&scratch, app);
    drop(other);
    assert_eq!(listed_ids(&scratch.client()), ["recent"]);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_counts_from_the_sleep_across_a_restart_and_a_hold_ends_with_its_connection() {
    let scratch = Scratch::new("car");
    let client = scratch.client();
    let project = scratch.0.join("project");
    let session = open_for_sweep(&client, &project);
    waiting_for_its_file(&scratch);
    hibernated(&client, &session);
    let since = |scratch: &Scratch| {
        let saved: Value = serde_json::from_str(&saved_sessions(scratch)).unwrap();
        saved[0]["asleepSince"].as_u64().expect("when it slept")
    };
    let first = since(&scratch);
    assert!(now_ms() - first < 10_000, "{first}");
    assert_close_asleep(&client, Some(8), 8);
    stop_server(&scratch, client);
    let client = scratch.client();
    assert_eq!(listed_ids(&client), [session.as_str()]);
    assert_eq!(since(&scratch), first);
    until_listed(&client, &[]);
    let after = now_ms() - first;
    assert!(after > 8_000, "closed early: {after} ms");

    // A hold lasts as long as the connection that said it.
    let app = scratch.client();
    let held = open_for_sweep(&client, &project);
    hibernated(&client, &held);
    app.send(&relay::hold(&held)).unwrap();
    assert_close_asleep(&app, Some(1), 1);
    sweeps();
    assert_eq!(listed_ids(&client), [held.as_str()]);
    drop(app);
    until_listed(&client, &[]);
}

/// Two days asleep by what the list says, though its conversation was written
/// and the server started just now: counted from either, a day would not have
/// passed.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_does_not_count_anew_from_the_start_or_the_conversation() {
    let scratch = Scratch::new("can");
    let two_days_ago = now_ms() - 2 * DAY * 1000;
    save_sessions(
        &scratch,
        &[saved_asleep(&scratch, "past", 0, Some(two_days_ago))],
    );
    let client = scratch.client();
    assert_close_asleep(&client, Some(DAY), DAY);
    until_listed(&client, &[]);
}

/// The two settings are apart: sessions are never put to sleep on their own,
/// and the ones asleep still close, also after a restart.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_works_with_the_idle_timeout_off() {
    let scratch = Scratch::new("caz");
    let client = scratch.client();
    assert_idle_timeout(&client, Some(0), 0);
    assert_close_asleep(&client, Some(1), 1);
    let project = scratch.0.join("project");
    let awake = open_for_sweep(&client, &project);
    let asleep = open_for_sweep(&client, &project);
    client.send(&relay::hibernate(&asleep)).unwrap();
    until_listed(&client, &[&awake]);
    sweeps();
    awake_for_sweep(&client, &awake, "idle");
    stop_server(&scratch, client);
    let client = scratch.client();
    let asleep = open_for_sweep(&client, &project);
    client.send(&relay::hibernate(&asleep)).unwrap();
    until_listed(&client, &[&awake]);
}

/// A `hold` from a client attached is registered too, and one `detach` lets go
/// of both the hold and the attachment.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn a_hold_of_an_attached_session_ends_with_its_detach() {
    let scratch = Scratch::new("cad");
    let client = scratch.client();
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    client.send(&relay::hold(&session)).unwrap();
    client.send(&relay::detach(&session)).unwrap();
    assert_eq!(next(&client, "detached")["session"], session.as_str());
    assert_eq!(
        refused(&client, &relay::detach(&session))["message"],
        "this client is not attached to that session"
    );
    quiet();
    hibernated(&client, &session);
    assert_close_asleep(&client, Some(1), 1);
    until_listed(&client, &[]);
}

/// A list from before `asleepSince`, of a session with no conversation: all
/// that is known is that it slept when the server started.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_without_evidence_counts_from_the_restart() {
    let scratch = Scratch::new("cae");
    let mut entry = saved_asleep(&scratch, "bare", 0, None);
    entry["sessionFile"] = Value::Null;
    save_sessions(&scratch, &[entry]);
    std::fs::write(state_dir(&scratch).join("close-asleep.json"), "6").unwrap();
    let client = scratch.client();
    let started = std::time::Instant::now();
    until_listed(&client, &[]);
    let after = started.elapsed();
    assert!(after > Duration::from_secs(4), "closed early: {after:?}");
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_leaves_the_sessions_in_use() {
    let scratch = Scratch::new("cau");
    let client = scratch.client();
    let project = scratch.0.join("project");
    let working = ["run", "job", "ask"].map(|command| {
        let session = open_for_sweep(&client, &project);
        attach_for_sweep(&client, &session);
        let message = json!({"type": command, "tag": "question"});
        run_request(&client, &relay::request(&session, command, message));
        client.send(&relay::detach(&session)).unwrap();
        next(&client, "detached");
        session
    });
    let idle = open_for_sweep(&client, &project);
    // Attached when it went to sleep, as an open tab is.
    let followed = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &followed);
    quiet();
    let left = open_for_sweep(&client, &project);
    for asleep in [&followed, &left] {
        client.send(&relay::hibernate(asleep)).unwrap();
        entry_where(&client, asleep, |entry| entry["hibernated"] == true);
    }
    assert_close_asleep(&client, Some(1), 1);
    let mut kept: Vec<_> = working.iter().chain([&idle, &followed]).collect();
    kept.sort();
    let kept: Vec<_> = kept.into_iter().map(String::as_str).collect();
    until_listed(&client, &kept);
    sweeps();
    assert_eq!(listed_ids(&client), kept);

    // A message wakes it on its conversation; awake, it stays when its tab
    // goes too.
    let wake = relay::request(&followed, "w", json!({"type": "prompt", "message": "hi"}));
    assert_eq!(run_request(&client, &wake)["record"]["success"], true);
    client.send(&relay::detach(&followed)).unwrap();
    sweeps();
    assert_eq!(listed_ids(&client), kept);
}

/// An app from before `hold` reads the idle timeout and nothing else: which
/// tabs it left asleep can't be told, so nothing closes while it is connected.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_waits_while_an_older_app_is_connected() {
    let scratch = Scratch::new("cao");
    save_sessions(&scratch, &[saved_asleep(&scratch, "old", 3 * DAY, None)]);
    let older = scratch.client();
    assert_idle_timeout(&older, None, 1800);
    let client = scratch.client();
    let told = || {
        let log = std::fs::read_to_string(scratch.0.join("state/server.log")).unwrap();
        log.matches("an older desktop app is connected").count()
    };
    // Nothing is due yet: nothing is held back.
    assert_close_asleep(&client, Some(7 * DAY), 7 * DAY);
    sweeps();
    assert_eq!(told(), 0);
    assert_close_asleep(&client, Some(DAY), DAY);
    sweeps();
    assert_eq!(listed_ids(&client), ["old"]);
    assert_eq!(told(), 1);
    drop(older);
    until_listed(&client, &[]);
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn close_asleep_closes_a_finished_bot_session_and_keeps_its_conversation() {
    let scratch = Scratch::new("cab");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let run = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    let session = run["sessionId"].as_str().unwrap().to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    let answer = relay::answer_to(&session, "consent", &pi_rpc::UiAnswer::Confirmed(true));
    client.send(&answer).unwrap();
    next(&client, "resolved");
    client.send(&relay::detach(&session)).unwrap();
    next(&client, "detached");
    quiet();
    let file = hibernated(&client, &session)["sessionFile"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_close_asleep(&client, Some(1), 1);
    until_listed(&client, &[]);
    assert!(Path::new(&file).is_file(), "{file} is gone");
    let status = run_request(
        &client,
        &bot_run("bot_assignment_status", &bot, &assignment),
    );
    assert_eq!(status["state"], "delivered", "{status}");
    assert_eq!(status["sessionAvailable"], false, "{status}");
}

#[test]
fn pure_reads_do_not_renew_activity_but_an_agent_event_does() {
    let scratch = Scratch::new("isevt");
    let client = scratch.client();
    assert_idle_timeout(&client, Some(0), 0);
    let project = scratch.0.join("project");
    let session = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &session);
    let before = awake_for_sweep(&client, &session, "idle");
    for params in [json!({}), json!({"refresh": false})] {
        let payload = json!({"requestId": "read", "method": "get_update_status", "params": params});
        let read = relay::desktop(&session, "read", &payload.to_string());
        assert_eq!(run_request(&client, &read)["record"]["success"], true);
    }
    let read = relay::request(&session, "commands", json!({"type": "get_commands"}));
    assert_eq!(run_request(&client, &read)["record"]["success"], true);
    assert_eq!(
        awake_for_sweep(&client, &session, "idle")["since"],
        before["since"]
    );
    quiet();
    let marker = project.join("emit-activity");
    std::fs::write(&marker, "").unwrap();
    let read = relay::request(&session, "state-with-event", json!({"type": "get_state"}));
    assert_eq!(run_request(&client, &read)["record"]["success"], true);
    std::fs::remove_file(marker).unwrap();
    let after = awake_for_sweep(&client, &session, "idle");
    assert!(
        after["since"].as_u64().unwrap() > before["since"].as_u64().unwrap(),
        "{after}"
    );
    assert_work_refuses_hibernation(&client, &session);
    quiet();
    hibernated(&client, &session);
}

#[test]
fn final_agent_state_blocks_hibernation_while_streaming_or_compacting() {
    for (name, flag) in [("isstream", "isStreaming"), ("iscompact", "isCompacting")] {
        let scratch = Scratch::new(name);
        let client = scratch.client();
        let project = scratch.0.join("project");
        let marker = project.join("agent-busy");
        std::fs::write(&marker, format!("{flag}\n")).unwrap();
        let session = open_for_sweep(&client, &project);
        assert_eq!(attach_for_sweep(&client, &session)["state"][flag], true);
        let pid = agent_pids(&scratch).remove(0);
        assert_work_refuses_hibernation(&client, &session);
        assert!(running(&pid));
        std::fs::write(marker, "\n").unwrap();
        hibernated(&client, &session);
        assert!(gone(&pid));
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_skips_turns_questions_background_work_pending_closes_ended_and_sleeping() {
    let scratch = Scratch::new("isb");
    let client = scratch.client();
    let project = scratch.0.join("project");
    let working = [
        ("run", "working"),
        ("job", "working"),
        ("subagent", "working"),
        ("ask", "waiting"),
    ]
    .map(|(command, state)| {
        let session = open_for_sweep(&client, &project);
        attach_for_sweep(&client, &session);
        let reply = run_request(
            &client,
            &relay::request(
                &session,
                command,
                json!({"type": command, "tag": "question"}),
            ),
        );
        assert_eq!(reply["record"]["success"], true);
        awake_for_sweep(&client, &session, state);
        (session, state)
    });
    let closing = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &closing);
    client.send(&relay::close_undoable(&closing, 300)).unwrap();
    entry_where(&client, &closing, |entry| entry["closed"] == true);
    let ended = open_for_sweep(&client, &project);
    attach_for_sweep(&client, &ended);
    client
        .send(&relay::request(&ended, "end", json!({"type": "crash"})))
        .unwrap();
    entry_where(&client, &ended, |entry| entry["state"] == "error");
    let asleep = open_for_sweep(&client, &project);
    client.send(&relay::hibernate(&asleep)).unwrap();
    let slept = entry_where(&client, &asleep, |entry| entry["hibernated"] == true);
    let idle = open_for_sweep(&client, &project);
    assert_idle_timeout(&client, Some(1), 1);
    entry_where(&client, &idle, |entry| entry["hibernated"] == true);
    for (session, activity) in working {
        awake_for_sweep(&client, &session, activity);
    }
    assert_eq!(awake_for_sweep(&client, &closing, "idle")["closed"], true);
    assert_eq!(
        awake_for_sweep(&client, &ended, "error")["error"],
        "the agent exited with code 3"
    );
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(
        entry_where(&client, &asleep, |entry| entry["hibernated"] == true),
        slept
    );
    for pid in agent_pids(&scratch).into_iter().take(5) {
        assert!(running(&pid), "the blocked agent {pid} no longer runs");
    }
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "debug-only idle floor")]
fn idle_sweep_skips_a_live_bot_assignment() {
    let scratch = Scratch::new("isi");
    bot_launcher(&scratch);
    let project = scratch.0.join("project");
    std::fs::write(project.join("assignment-turn"), "").unwrap();
    let client = scratch.client();
    let bot = assignment_bot(&scratch, &client);
    let assignment = submitted_assignment(
        &client,
        &assignment_submit(&bot, "sub", "one", "keep working"),
    );
    let run = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    assert_eq!(run["state"], "delivered", "{run}");
    let session = run["sessionId"].as_str().unwrap();
    awake_for_sweep(&client, session, "working");
    // An ordinary idle agent provides evidence the sweep ran.
    let idle = open_for_sweep(&client, &project);
    assert_idle_timeout(&client, Some(1), 1);
    entry_where(&client, &idle, |entry| entry["hibernated"] == true);
    awake_for_sweep(&client, session, "working");
    let status = run_request(
        &client,
        &bot_run("bot_assignment_status", &bot, &assignment),
    );
    assert_eq!(status["sessionId"], session);
    assert_eq!(status["sessionAvailable"], true);
    let pids = std::fs::read_to_string(project.join("bot-pids")).unwrap();
    assert!(running(pids.lines().next().unwrap()));
}

#[test]
fn read_requests_do_not_renew_the_explicit_hibernation_quiet_window() {
    let scratch = Scratch::new("irq");
    let client = scratch.client();
    let session = open_for_sweep(&client, &scratch.0.join("project"));
    attach_for_sweep(&client, &session);
    let reply = run_request(
        &client,
        &relay::request(&session, "state", json!({"type": "get_state"})),
    );
    assert_eq!(reply["record"]["success"], true);
    assert_eq!(hibernated(&client, &session)["state"], "idle");
}

#[test]
fn hibernation_is_refused_while_a_turn_runs_or_a_question_waits() {
    let scratch = Scratch::new("hibt");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");

    sent(&client, &session, "1", json!({"type": "run"}), "working");
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["session"], session.as_str());
    assert_eq!(error["message"], "that session is running a turn");
    // The turn goes on, and ends as it would.
    sent(&client, &session, "2", json!({"type": "settle"}), "idle");
    sent(
        &client,
        &session,
        "3",
        json!({"type": "ask", "tag": "q1"}),
        "waiting",
    );
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session is waiting for an answer");
    // Answered, it may sleep.
    client
        .send(&relay::answer_to(
            &session,
            "q1",
            &pi_rpc::UiAnswer::Confirmed(true),
        ))
        .unwrap();
    next(&client, "resolved");
    // Answered, it may sleep: the resolved question is no work of its own.
    quiet();
    hibernated(&client, &session);
}

#[test]
fn hibernation_is_refused_with_background_work() {
    let scratch = Scratch::new("hibj");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");

    sent(&client, &session, "1", json!({"type": "job"}), "working");
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session has background work running");
    sent(&client, &session, "2", json!({"type": "jobend"}), "idle");
    quiet();
    hibernated(&client, &session);
}

/// A subagent that writes to its session, whose cancel call never ran, or
/// that a record outside the Desktop protocol says ended, still runs; one that is cancelled, by the agent's tool or by its owner,
/// ends without a notice.
#[test]
fn a_session_works_until_its_subagent_ends_or_is_cancelled() {
    let scratch = Scratch::new("agc");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");

    for end in ["agentcancel", "agentstopped"] {
        sent(
            &client,
            &session,
            "1",
            json!({"type": "subagent"}),
            "working",
        );
        for (id, still) in [("2", "agentsays"), ("3", "agentkept"), ("5", "agentstray")] {
            let request = relay::request(&session, id, json!({"type": still}));
            assert_eq!(run_request(&client, &request)["record"]["success"], true);
            // The server reads the agent's records in order: once it lists a
            // question asked after this one, it has taken this one.
            let ask = json!({"type": "ask", "tag": "q1"});
            sent(&client, &session, "ask", ask, "waiting");
            let answer = relay::answer_to(&session, "q1", &pi_rpc::UiAnswer::Confirmed(true));
            client.send(&answer).unwrap();
            let state = listed_after(&client, "waiting");
            assert_eq!(state, "working", "{still}");
            let error = refused(&client, &relay::hibernate(&session));
            assert_eq!(
                error["message"], "that session has background work running",
                "{still}"
            );
        }
        sent(&client, &session, "4", json!({"type": end}), "idle");
    }
}

/// What the stopped agent left running is not the new one's.
#[test]
fn a_restarted_agent_does_not_keep_the_previous_ones_subagent() {
    let scratch = Scratch::new("agr");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    sent(
        &client,
        &session,
        "1",
        json!({"type": "subagent"}),
        "working",
    );
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    next(&client, "detached");
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"][0]["state"], "idle");
}

#[test]
fn hibernation_is_refused_with_a_pending_close_or_an_ended_agent() {
    let scratch = Scratch::new("hibc");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    let open = |id: &str| {
        client
            .send(&relay::open(id, project.to_str().unwrap()))
            .unwrap();
        next(&client, "opened")["session"]
            .as_str()
            .unwrap()
            .to_string()
    };
    // A close still undone for five minutes.
    let closed = open("o1");
    client.send(&relay::close_undoable(&closed, 300)).unwrap();
    entry_where(&client, &closed, |entry| entry["closed"] == true);
    let error = refused(&client, &relay::hibernate(&closed));
    assert_eq!(error["message"], "that session is closed");
    // Attaching undoes it, and it may sleep then.
    client.send(&relay::attach(&closed)).unwrap();
    next(&client, "snapshot");
    hibernated(&client, &closed);

    // And one whose agent failed stays listed, and is not put to sleep.
    let failed = open("o2");
    client.send(&relay::attach(&failed)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(&failed, "1", json!({"type": "crash"})))
        .unwrap();
    entry_where(&client, &failed, |entry| entry["state"] == "error");
    let error = refused(&client, &relay::hibernate(&failed));
    assert_eq!(error["message"], "that session has ended");
}

#[test]
fn a_restarted_server_lists_a_hibernated_session_without_starting_it() {
    let scratch = Scratch::new("hibs");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let conversation = project.join("conversation.jsonl");
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);
    assert_eq!(agents_started(&scratch).len(), 1);
    assert!(saved_sessions(&scratch).contains("\"hibernated\":true"));

    assert!(scratch.command("stop").output().unwrap().status.success());
    drop(client);

    // Started again, it is listed asleep, and nothing starts at boot.
    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["sessions"][0]["id"], session.as_str());
    assert_eq!(listed["sessions"][0]["hibernated"], true);
    assert_eq!(listed["sessions"][0]["state"], "idle");
    assert_eq!(
        agents_started(&scratch).len(),
        1,
        "an agent started at boot"
    );

    // Attaching wakes it, resuming its own conversation.
    client.send(&relay::attach(&session)).unwrap();
    let snapshot = next(&client, "snapshot");
    assert_eq!(
        snapshot["messages"][0]["content"],
        format!("resumed {}", conversation.display())
    );
    assert_eq!(agents_started(&scratch).len(), 2);
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0].get("hibernated"), None, "{listed}");
}

#[test]
fn a_hibernated_session_without_a_conversation_wakes_fresh_in_its_folder() {
    let scratch = Scratch::new("hibn");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    std::fs::create_dir_all(state_dir(&scratch)).unwrap();
    std::fs::write(
        state_dir(&scratch).join("sessions.json"),
        json!([{"id": "0123456789abcdef", "title": "project", "cwd": project,
            "sessionFile": null, "launch": null, "hibernated": true}])
        .to_string(),
    )
    .unwrap();

    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0]["hibernated"], true);
    assert_eq!(listed["sessions"][0]["title"], "project");
    assert!(
        agents_started(&scratch).is_empty(),
        "an agent started at boot"
    );

    // A fresh session in the same folder: no conversation to resume.
    client.send(&relay::attach("0123456789abcdef")).unwrap();
    let snapshot = next(&client, "snapshot");
    assert_eq!(snapshot["messages"][0]["content"], "hello");
    assert_eq!(agents_started(&scratch), ["--mode rpc"]);
    assert!(project.join("conversation.jsonl").is_file());
}

#[test]
fn an_old_sessions_file_without_hibernation_loads_and_starts_its_agent() {
    let scratch = Scratch::new("hibo");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let conversation = project.join("conversation.jsonl");
    std::fs::write(&conversation, "{}\n").unwrap();
    std::fs::create_dir_all(state_dir(&scratch)).unwrap();
    std::fs::write(
        state_dir(&scratch).join("sessions.json"),
        json!([{"id": "0123456789abcdef", "title": "project", "cwd": project,
            "sessionFile": conversation, "launch": null}])
        .to_string(),
    )
    .unwrap();

    let client = scratch.client();
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0]["id"], "0123456789abcdef");
    assert_eq!(listed["sessions"][0].get("hibernated"), None, "{listed}");
    assert_eq!(listed["sessions"][0]["restored"], true);
    client.send(&relay::attach("0123456789abcdef")).unwrap();
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        format!("resumed {}", conversation.display())
    );
    // Read once the agent has answered: the stand-in records its arguments
    // as it starts, which a slow runner may not have done when listing.
    assert_eq!(
        agents_started(&scratch),
        [format!("--mode rpc --session {}", conversation.display())]
    );
}

/// S4: a prompt written but not yet started (`agent_start` not come) is
/// work in flight; hibernate must refuse it, not kill the turn.
#[test]
fn hibernation_is_refused_while_a_prompt_is_still_starting() {
    let scratch = Scratch::new("hibp");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "latestart"}),
        ))
        .unwrap();
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session is running a turn");
    // Its turn goes on, and ends as it would.
    sent(&client, &session, "2", json!({"type": "settle"}), "idle");
}

/// S4: a request whose answer has not come back is work in flight too;
/// hibernating it would take the answer with the agent.
#[test]
fn hibernation_is_refused_while_a_request_awaits_its_answer() {
    let scratch = Scratch::new("hiba");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(&session, "p1", json!({"type": "slow"})))
        .unwrap();
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session is running a turn");
    // Its answer comes back as it would have, and then it may sleep.
    let response = next(&client, "response");
    assert_eq!(response["id"], "p1");
    quiet();
    hibernated(&client, &session);
}

#[test]
fn a_request_answered_or_refused_leaves_the_session_able_to_sleep() {
    let scratch = Scratch::new("hibr");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");

    // Answered, nothing of it is in flight.
    client
        .send(&relay::request(&session, "1", json!({"type": "other"})))
        .unwrap();
    next(&client, "response");
    quiet();
    hibernated(&client, &session);

    // Asleep, a request wakes it; its failed answer leaves nothing behind.
    client
        .send(&relay::request(&session, "2", json!({"type": "fails"})))
        .unwrap();
    let failed = next(&client, "response");
    assert_eq!(failed["record"]["success"], false, "{failed}");
    quiet();
    hibernated(&client, &session);

    // A prompt pi refuses is answered too, and leaves nothing behind.
    client
        .send(&relay::request(
            &session,
            "3",
            json!({"type": "prompt", "message": "reject"}),
        ))
        .unwrap();
    let rejected = next(&client, "response");
    assert_eq!(rejected["record"]["success"], false, "{rejected}");
    quiet();
    hibernated(&client, &session);
}

#[test]
fn a_refused_hibernation_leaves_the_saved_sessions_as_they_were() {
    let scratch = Scratch::new("hibd");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    waiting_for_its_file(&scratch);
    let saved = state_dir(&scratch).join("sessions.json");

    // Its turn running: refused, and what a restart would bring back is
    // exactly what it was before the hibernate.
    sent(&client, &session, "1", json!({"type": "run"}), "working");
    let before = std::fs::read(&saved).unwrap();
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session is running a turn");
    assert_eq!(
        std::fs::read(&saved).unwrap(),
        before,
        "a refused hibernate changed the saved sessions"
    );
}

#[test]
fn a_hibernated_session_closed_with_undo_keeps_its_window() {
    let scratch = Scratch::new("hibu");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    waiting_for_its_file(&scratch);
    hibernated(&client, &session);
    let saved = state_dir(&scratch).join("sessions.json");
    assert!(
        std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains("\"hibernated\":true")
    );

    // Closed with a window while it sleeps: it keeps the window an awake
    // session has, listed closed (out of every sidebar) and out of the
    // sessions a restart brings back.
    client.send(&relay::close_undoable(&session, 60)).unwrap();
    let hidden = listed_where(&client, |listed| listed["sessions"][0]["closed"] == true);
    assert_eq!(hidden["sessions"][0]["id"], session.as_str());
    assert_eq!(hidden["sessions"][0]["state"], "idle");
    assert!(
        !std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains(&session)
    );

    // Attached within the window: the close is undone, and it wakes as
    // attaching to a hibernated session does, on its own conversation. The
    // list and the snapshot come from threads of their own.
    client.send(&relay::attach(&session)).unwrap();
    let (mut snapshot, mut listed) = (None, None);
    while snapshot.is_none() || listed.is_none() {
        let message = plain::first_message(&client, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("attached: {snapshot:?}, {listed:?}"));
        match message["type"].as_str() {
            Some("snapshot") => snapshot = Some(message),
            Some("sessions") if message["sessions"][0].get("closed").is_none() => {
                listed = Some(message);
            }
            _ => {}
        }
    }
    assert_eq!(
        snapshot.unwrap()["messages"][0]["content"],
        format!("resumed {}", project.join("conversation.jsonl").display())
    );
    assert_eq!(listed.unwrap()["sessions"][0]["id"], session.as_str());
    assert!(
        std::fs::read_to_string(&saved)
            .unwrap_or_default()
            .contains(&session)
    );

    // Closed again and left alone, asleep this time: it keeps the window,
    // and past it it is unlisted, as there is no agent to stop.
    client.send(&relay::detach(&session)).unwrap();
    next(&client, "detached");
    hibernated(&client, &session);
    client.send(&relay::close_undoable(&session, 1)).unwrap();
    listed_where(&client, |listed| listed["sessions"][0]["closed"] == true);
    listed_where(&client, |listed| listed["sessions"] == json!([]));
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "error")["message"],
        "there is no such session"
    );
}

#[test]
fn a_hibernated_bot_session_still_counts_as_available_and_wakes_on_its_conversation() {
    let scratch = Scratch::new("br-hib");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let run = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    assert_eq!(run["state"], "delivered", "{run}");
    let session = run["sessionId"].as_str().unwrap().to_string();
    // Its ask approved, it has nothing to do and may sleep.
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    let answer = relay::answer_to(&session, "consent", &pi_rpc::UiAnswer::Confirmed(true));
    client.send(&answer).unwrap();
    next(&client, "resolved");
    client.send(&relay::detach(&session)).unwrap();
    next(&client, "detached");
    quiet();
    hibernated(&client, &session);
    let pid = std::fs::read_to_string(project.join("bot-pids"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    assert!(gone(&pid), "the bot's agent still runs");
    // Its work is not done with: a listed session that wakes is available.
    let status = run_request(
        &client,
        &bot_run("bot_assignment_status", &bot, &assignment),
    );
    assert_eq!(status["sessionAvailable"], true, "{status}");

    // Attaching wakes it: the same bot conversation, resumed.
    client.send(&relay::attach(&session)).unwrap();
    assert_eq!(
        next(&client, "snapshot")["messages"][0]["content"],
        "normal snapshot"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\nlaunch\nresume\n"
    );
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0].get("hibernated"), None, "{listed}");
}

#[test]
fn two_clients_waking_a_hibernated_session_start_one_agent() {
    let scratch = Scratch::new("hibw");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    next(&client, "response");
    waiting_for_its_file(&scratch);
    quiet();
    hibernated(&client, &session);

    // Two clients attach at the same time: one agent starts, both follow it.
    let first = scratch.client();
    let second = scratch.client();
    std::thread::scope(|scope| {
        for connection in [&first, &second] {
            let session = session.clone();
            scope.spawn(move || connection.send(&relay::attach(&session)).unwrap());
        }
    });
    let resume = format!("resumed {}", project.join("conversation.jsonl").display());
    assert_eq!(next(&first, "snapshot")["messages"][0]["content"], resume);
    assert_eq!(next(&second, "snapshot")["messages"][0]["content"], resume);
    assert_eq!(
        agents_started(&scratch).len(),
        2,
        "{:?}",
        agents_started(&scratch)
    );
    assert_eq!(agent_pids(&scratch).len(), 2);
}

/// R3/R4: a session that hibernated is not woken by a message the server
/// refuses: no agent starts for it, and it stays asleep, saved as it was.
#[test]
fn a_refused_request_does_not_wake_a_hibernated_session() {
    let scratch = Scratch::new("hibrv");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    waiting_for_its_file(&scratch);
    hibernated(&client, &session);
    let started = agents_started(&scratch);
    let pids = agent_pids(&scratch);
    let saved = std::fs::read(state_dir(&scratch).join("sessions.json")).unwrap();

    // An Agent UI event the host can't tag is refused, and nothing wakes for
    // it: the refusal comes from the server, not from the agent.
    let error = refused(
        &client,
        &relay::request(
            &session,
            "ui1",
            json!({"type": "prompt", "message": "/gentle-ui:event not-an-object"}),
        ),
    );
    assert_eq!(error["session"], session.as_str());
    assert_eq!(error["message"], "an Agent UI event must be a JSON object");
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0]["hibernated"], true, "{listed}");
    assert_eq!(
        agents_started(&scratch),
        started,
        "a refused request started an agent"
    );
    assert_eq!(agent_pids(&scratch), pids);
    assert_eq!(
        std::fs::read(state_dir(&scratch).join("sessions.json")).unwrap(),
        saved,
        "a refused request changed the saved sessions"
    );
}

/// R3/R4: the same for an answer that fits no open question.
#[test]
fn an_answer_that_fits_no_open_question_does_not_wake_a_hibernated_session() {
    let scratch = Scratch::new("hibav");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    waiting_for_its_file(&scratch);
    hibernated(&client, &session);
    let started = agents_started(&scratch);
    let pids = agent_pids(&scratch);

    // No question of that id was ever open, so the answer goes nowhere.
    let error = refused(
        &client,
        &relay::answer_to(&session, "ghost", &pi_rpc::UiAnswer::Confirmed(true)),
    );
    assert_eq!(error["session"], session.as_str());
    assert_eq!(
        error["message"],
        "that question was already answered, or it expired"
    );
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0]["hibernated"], true, "{listed}");
    assert_eq!(
        agents_started(&scratch),
        started,
        "a refused answer started an agent"
    );
    assert_eq!(agent_pids(&scratch), pids);
}

/// R1/R3: between a prompt's answer and its `agent_start` a session looks
/// idle for an instant. An explicit hibernate that recent is refused, so a
/// turn that is on its way is not slept on; once it is quiet again, it may
/// sleep.
#[test]
fn hibernation_is_refused_right_after_a_prompt_until_it_goes_quiet() {
    let scratch = Scratch::new("hibq");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");

    // Hold agent_start until the refusal so this checks the quiet window,
    // not the running-turn guard.
    client
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "held-turn"}),
        ))
        .unwrap();
    next(&client, "response");
    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(error["message"], "that session is running a turn");
    assert_eq!(
        agents_started(&scratch).len(),
        1,
        "the refused hibernate started an agent"
    );

    // Release the turn only now; once it settles it may sleep.
    sent(
        &client,
        &session,
        "start",
        json!({"type": "run"}),
        "working",
    );
    sent(&client, &session, "2", json!({"type": "settle"}), "idle");
    quiet();
    hibernated(&client, &session);
    assert_eq!(agents_started(&scratch).len(), 1);
}

/// R3: a Desktop request wakes a hibernated session, as the docs say, and
/// its answer comes back to the client that asked, its `requestId` as sent.
#[test]
fn a_desktop_request_wakes_a_hibernated_session() {
    let scratch = Scratch::new("hibdesk");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    waiting_for_its_file(&scratch);
    hibernated(&client, &session);

    let payload = json!({"requestId": "desktop-7", "method": "get_config",
        "params": {"store": "profiles"}})
    .to_string();
    client
        .send(&relay::desktop(&session, "d1", &payload))
        .unwrap();
    // Its answer and the widget that carries it come from threads of their
    // own, in either order.
    let (mut answered, mut widget) = (None, None);
    while answered.is_none() || widget.is_none() {
        let message = plain::first_message(&client, Duration::from_secs(10))
            .unwrap_or_else(|| panic!("answered: {answered:?}, widget: {widget:?}"));
        match message["type"].as_str() {
            Some("response") if message["id"] == "d1" => answered = Some(message),
            Some("event") if message["record"]["widgetKey"] == "gentle-desktop-rpc" => {
                widget = Some(message)
            }
            _ => {}
        }
    }
    assert_eq!(answered.unwrap()["record"]["success"], true);
    let lines = widget.unwrap()["record"]["widgetLines"].clone();
    let line: Value = serde_json::from_str(lines[0].as_str().unwrap()).unwrap();
    assert_eq!(line["requestId"], "desktop-7", "{line}");
    // It woke: one more agent, and the list says awake.
    assert_eq!(
        agents_started(&scratch).len(),
        2,
        "{:?}",
        agents_started(&scratch)
    );
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0].get("hibernated"), None, "{listed}");
}

/// R1: a conversation file that can't be read is never slept on: hibernation
/// is refused with why, and the session stays awake as it was.
#[test]
fn hibernation_is_refused_when_its_conversation_file_cannot_be_read() {
    let scratch = Scratch::new("hibread");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    // Its agent answers `get_state` with a failure from now on.
    client
        .send(&relay::request(&session, "s1", json!({"type": "no-state"})))
        .unwrap();
    assert_eq!(next(&client, "response")["id"], "s1");
    quiet();

    let error = refused(&client, &relay::hibernate(&session));
    assert_eq!(
        error["message"],
        "could not read its conversation file; it was not put to sleep"
    );
    // Awake, as it was: nothing stopped for a file that may be stale.
    client.send(&json!({"type": "list"})).unwrap();
    let listed = next(&client, "sessions");
    assert_eq!(listed["sessions"][0].get("hibernated"), None, "{listed}");
    let pid = agent_pids(&scratch).first().cloned().unwrap();
    assert!(running(&pid), "{pid} was stopped by a refused hibernate");
}

/// R4: the hibernate reads its conversation file under the session's wake
/// gate, so a client's message written meanwhile waits for the sleep and is
/// then delivered to the agent that wakes it: nothing is lost, one agent is
/// left running and the session ends awake.
#[test]
fn a_client_message_during_a_hibernate_is_delivered_and_wakes_it() {
    let scratch = Scratch::new("hibrace");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    let writer = scratch.client();
    writer.send(&relay::attach(&session)).unwrap();
    next(&writer, "snapshot");
    // Its next `get_state` is answered two seconds later, from a subshell, so
    // the agent reads commands meanwhile.
    client
        .send(&relay::request(
            &session,
            "s1",
            json!({"type": "slow-state"}),
        ))
        .unwrap();
    assert_eq!(next(&client, "response")["id"], "s1");
    quiet();
    let first = agent_pids(&scratch);
    assert_eq!(first.len(), 1, "{first:?}");

    // It goes to sleep while its file is read.
    client.send(&relay::hibernate(&session)).unwrap();
    // Until the agent is asked for its conversation file: from here the
    // hibernate holds the session's wake gate.
    let reading = state_dir(&scratch).join("slow-state-read");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !reading.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the hibernate never read its conversation file"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    // Another client writes meanwhile: the write waits for the sleep.
    writer
        .send(&relay::request(
            &session,
            "p1",
            json!({"type": "prompt", "message": "hi"}),
        ))
        .unwrap();
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
    // Then it reaches the agent its wake starts, and is answered as usual.
    assert_eq!(next(&writer, "response")["id"], "p1");
    listed_where(&client, |listed| {
        listed["sessions"][0].get("hibernated").is_none()
    });
    // One agent at the end, the woken one, with the message delivered to it.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let pids = agent_pids(&scratch);
        if pids.len() == 2 && gone_now(&first[0]) && running(&pids[1]) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "agents: {pids:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(running_agents(&scratch), 1, "{:?}", agent_pids(&scratch));
}

/// R3: an asleep bot whose conversation file is gone comes back the way an
/// awake one does: not listed, kept for a later run, and its assignment says
/// why it isn't available.
#[test]
fn a_hibernated_bot_whose_conversation_is_gone_is_not_restored() {
    let scratch = Scratch::new("br-hib-gone");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    drop(client);
    assert!(scratch.command("stop").output().unwrap().status.success());
    let state = dunce::canonicalize(scratch.0.join("state")).unwrap();
    let bot_id = bot.as_str().unwrap();
    let sid = "0123456789abcdef";
    let gone = scratch
        .0
        .join("account/agent/sessions/--project--/gone.jsonl");
    // Hand-written: it was asleep when the server stopped, and its
    // conversation file is gone when the server starts again.
    std::fs::write(
        state.join("sessions.json"),
        json!([{"id":sid, "title":"Notes", "cwd":project, "sessionFile":gone,
            "launch":null, "botId":bot, "hibernated": true}])
        .to_string(),
    )
    .unwrap();
    let aid = assignment["id"].as_str().unwrap();
    std::fs::write(
        state.join(format!("bot-{bot_id}-assignments.{aid}.run.json")),
        json!({"sessionId": sid, "state":"delivered", "reason":null}).to_string(),
    )
    .unwrap();
    assert!(!gone.exists());

    let offline = scratch.client();
    offline.send(&json!({"type": "list"})).unwrap();
    assert_eq!(
        next(&offline, "sessions")["sessions"],
        json!([]),
        "an asleep bot without its conversation is listed"
    );
    let status = bot_run("bot_assignment_status", &bot, &assignment);
    let unavailable = run_request(&offline, &status);
    assert_eq!(unavailable["state"], "delivered");
    assert_eq!(unavailable["sessionAvailable"], false, "{unavailable}");
    assert_eq!(
        unavailable["unavailableReason"],
        "could not restore the bot session; its saved conversation was retained"
    );
    // Nothing starts at boot, and it stays saved for a later run.
    assert!(!project.join("bot-pids").exists());
    assert!(saved_sessions(&scratch).contains(sid));
}

/// R3/R4 (verifier probe): a Desktop request the server refuses does not wake
/// a hibernated session either. A payload without a `requestId` is refused as
/// the message is read, before any session is touched, so nothing wakes.
#[test]
fn a_refused_desktop_request_does_not_wake_a_hibernated_session() {
    let scratch = Scratch::new("hibdeskv");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    waiting_for_its_file(&scratch);
    hibernated(&client, &session);
    let started = agents_started(&scratch);
    let pids = agent_pids(&scratch);

    let error = refused(
        &client,
        &relay::desktop(&session, "d1", "{\"method\":\"x\"}"),
    );
    assert_eq!(error["session"], session.as_str());
    assert_eq!(
        error["message"],
        "a desktop payload's requestId must be text of 1 to 64 bytes"
    );
    assert_eq!(
        agents_started(&scratch),
        started,
        "a refused desktop request started an agent"
    );
    assert_eq!(agent_pids(&scratch), pids);
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"][0]["hibernated"], true);
}

/// A restart holds the same per-session wake lock as hibernate and wake, so a
/// restart that lands while a hibernate reads its conversation file waits for
/// it: the sleep completes, the restart then starts one agent, and no session
/// is left with two agents or following one nobody owns.
#[test]
fn a_restart_during_a_hibernate_leaves_one_agent_and_awake() {
    let scratch = Scratch::new("hibrestart");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let client = scratch.client();
    client
        .send(&relay::open("o1", project.to_str().unwrap()))
        .unwrap();
    let session = next(&client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string();
    client.send(&relay::attach(&session)).unwrap();
    next(&client, "snapshot");
    // Its `get_state` is answered two seconds later, so the hibernate's read
    // is in flight while another client restarts it.
    client
        .send(&relay::request(
            &session,
            "s1",
            json!({"type": "slow-state"}),
        ))
        .unwrap();
    assert_eq!(next(&client, "response")["id"], "s1");
    quiet();
    let first = agent_pids(&scratch);
    assert_eq!(first.len(), 1, "{first:?}");
    let restarting = scratch.client();

    client.send(&relay::hibernate(&session)).unwrap();
    // Until the agent is asked for its conversation file, so the restart lands
    // inside that read rather than before it.
    let reading = state_dir(&scratch).join("slow-state-read");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !reading.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the hibernate never read its conversation file"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    restarting
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();

    // The hibernate took the gate before its read, so the restart waited for
    // both: the sleep completes, and the restart follows it.
    entry_where(&client, &session, |entry| entry["hibernated"] == true);
    // One agent, the restarted one: nothing was orphaned and nothing slept it.
    // The stand-in writes its pid once it is up, so this waits for it.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let pids = agent_pids(&scratch);
        if pids.len() == 2 && gone_now(&first[0]) && running(&pids[1]) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "agents: {pids:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(running_agents(&scratch), 1, "{:?}", agent_pids(&scratch));
    // The restart registered its agent: the list says the session is awake.
    let listed = listed_where(&client, |listed| {
        listed["sessions"][0].get("hibernated").is_none()
    });
    assert_eq!(listed["sessions"][0]["id"], session.as_str());
    assert!(!saved_sessions(&scratch).contains("\"hibernated\":true"));
}

#[test]
fn phone_private_bot_create_is_owner_only_and_forwards_to_the_relay() {
    let scratch = Scratch::new("webcreate");
    let tailscale = stand_in_tailscale(&scratch);
    tailnet_status(&scratch, json!(null));
    let port = free_port();
    let started = scratch
        .command("start")
        .arg(format!("--web={port}"))
        .env("GENTLE_SHELL_TAILSCALE", &tailscale)
        .output()
        .unwrap();
    assert!(started.status.success(), "{started:?}");
    let relay = scratch.client();
    let existing = assignment_bot(&scratch, &relay);
    relay.send(&relay::make_host(&[])).unwrap();
    let web = web_of(&relay);
    assert_eq!(web.error, None);
    let phone = (port, web.prefix.as_str());
    let owner = Some("me@example.com");
    let mut events = Events::open_with_login(phone, "/api/events", owner);
    while events.next_of("machines")[0]["status"] != "connected" {}

    let route = "/api/bot-create";
    let request = bot_create(&scratch, "create-phone");
    let mut create = request["bot"].clone();
    create["machine"] = json!("this");
    let unchanged = listed_bots(&relay);
    let other_login = Some("user8@example.com");
    assert_eq!(
        http(phone, "POST", route, other_login, Some(&create)),
        (
            403,
            json!({"error": "user8@example.com is not this machine's owner in Tailscale"})
        )
    );
    assert_eq!(listed_bots(&relay), unchanged);
    let mut extra = create.clone();
    extra["force"] = json!(true);
    assert_eq!(
        http(phone, "POST", route, owner, Some(&extra)),
        (
            400,
            json!({"error": "expected only machine, name, cwd and instructions"})
        )
    );
    assert_eq!(
        http(phone, "GET", route, owner, None),
        (405, json!({"error": "that method is not served there"}))
    );
    let mut unnamed = create.clone();
    unnamed["name"] = json!("   ");
    assert_eq!(
        http(phone, "POST", route, owner, Some(&unnamed)),
        (
            400,
            json!({"error": "name must be nonblank text of up to 128 bytes without control characters"})
        )
    );
    let mut instructionless = create.clone();
    instructionless["instructions"] = json!("");
    assert_eq!(
        http(phone, "POST", route, owner, Some(&instructionless)),
        (
            400,
            json!({"error": "instructions must be nonblank text of up to 8192 bytes without NUL"})
        )
    );
    let mut unknown = create.clone();
    unknown["machine"] = json!("nope");
    assert_eq!(
        http(phone, "POST", route, owner, Some(&unknown)),
        (404, json!({"error": "there is no machine \"nope\""}))
    );
    assert_eq!(listed_bots(&relay), unchanged);

    let (status, answer) = http(phone, "POST", route, owner, Some(&create));
    assert_eq!(status, 200, "{answer}");
    let mut bot = request["bot"].clone();
    let id = answer["bot"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{answer}"));
    assert_eq!(id.len(), 16);
    assert!(
        id.bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    );
    bot["id"] = json!(id);
    bot["cwd"] = json!(dunce::canonicalize(bot["cwd"].as_str().unwrap()).unwrap());
    assert_eq!(answer, json!({"machine": "this", "bot": bot}));
    let listed = listed_bots(&relay);
    assert_eq!(listed.len(), unchanged.len() + 1, "{listed:?}");
    assert!(listed.contains(&json!(id)), "{listed:?}");
    assert!(listed.contains(&existing), "{listed:?}");
}

/// A session on Claude or Antigravity: `open` names it.
fn open_agent(client: &Connection, project: &Path, agent: &str) -> String {
    client
        .send(&json!({"type": "open", "id": "o1", "cwd": project, "agent": agent}))
        .unwrap();
    next(client, "opened")["session"]
        .as_str()
        .unwrap()
        .to_string()
}

/// How the server starts `agent` (`claude` or `agy`), with `resume` after it.
fn translator_args(scratch: &Scratch, agent: &str, resume: &str) -> String {
    let state = state_dir(scratch);
    format!(
        "agent-rpc {agent} --mode rpc --sessions {} --harness {}{resume}",
        state.join("agent-sessions").display(),
        state.join("harness").display()
    )
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_claude_session_stays_claude_through_restart_sleep_and_a_new_server() {
    let scratch = Scratch::new("agent");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let (client, hello) = scratch.client_greeted();
    assert_eq!(hello["agents"], true, "{hello}");
    let session = open_agent(&client, &project, "claude");
    let fresh = translator_args(&scratch, "claude", "");
    let resumed = translator_args(
        &scratch,
        "claude",
        &format!(
            " --session {}",
            project.join("conversation.jsonl").display()
        ),
    );
    client.send(&json!({"type": "list"})).unwrap();
    entry_where(&client, &session, |entry| entry["agent"] == "claude");
    attach_for_sweep(&client, &session);
    waiting_for_its_file(&scratch);
    assert_eq!(agents_started(&scratch).last(), Some(&fresh));

    // A client that doesn't say the agent restarts the one it has.
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            Some(project.join("conversation.jsonl").to_str().unwrap()),
        ))
        .unwrap();
    next(&client, "detached");
    attach_for_sweep(&client, &session);
    assert_eq!(agents_started(&scratch).last(), Some(&resumed));

    quiet();
    assert_eq!(hibernated(&client, &session)["agent"], "claude");
    attach_for_sweep(&client, &session);
    assert_eq!(agents_started(&scratch).last(), Some(&resumed));

    // Brought back awake, then asleep.
    let (client, _) = restart_activation_server(&scratch, client);
    client.send(&json!({"type": "list"})).unwrap();
    entry_where(&client, &session, |entry| entry["agent"] == "claude");
    assert_eq!(agents_started(&scratch).last(), Some(&resumed));
    attach_for_sweep(&client, &session);
    quiet();
    hibernated(&client, &session);
    let (client, _) = restart_activation_server(&scratch, client);
    client.send(&json!({"type": "list"})).unwrap();
    entry_where(&client, &session, |entry| {
        entry["agent"] == "claude" && entry["hibernated"] == true
    });
    attach_for_sweep(&client, &session);
    let again = || resumed.clone();
    assert_eq!(
        agents_started(&scratch),
        [fresh, again(), again(), again(), again()]
    );
}

/// An update puts another program in the running server's place, as
/// `install.sh` does: the agents it opens from then on run that one.
#[test]
fn an_agent_opens_after_the_servers_program_was_replaced() {
    let scratch = Scratch::new("agent-new");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let program = std::fs::canonicalize(&scratch.0).unwrap().join("server");
    std::fs::copy(SERVER, &program).unwrap();
    let usual = scratch.command("stdio");
    let mut command = Command::new(&program);
    command.arg("stdio");
    for (key, value) in usual.get_envs() {
        match value {
            Some(value) => command.env(key, value),
            None => command.env_remove(key),
        };
    }
    command.env_remove("GENTLE_SHELL_SERVER_TEST_TRANSLATOR");
    let (client, _) = Scratch::greet(command);
    std::fs::rename(scratch.0.join("translator"), &program).unwrap();
    let session = open_agent(&client, &project, "claude");
    attach_for_sweep(&client, &session);
    assert_eq!(
        agents_started(&scratch),
        [translator_args(&scratch, "claude", "")]
    );
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_restart_changes_the_agent_only_when_it_says_so() {
    let scratch = Scratch::new("agent-to");
    let client = scratch.client();
    let (session, project) = open_attached(&scratch, &client);
    // Gentle Shell runs as before, and nothing says another agent.
    assert_eq!(agents_started(&scratch), ["--mode rpc"]);
    assert!(!saved_sessions(&scratch).contains("\"agent\""));
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"][0].get("agent"), None);
    waiting_for_its_file(&scratch);
    quiet();

    // As it is, or not at all.
    let conversation = project.join("conversation.jsonl");
    let mut idle = relay::restart_if_idle(
        &session,
        project.to_str().unwrap(),
        conversation.to_str().unwrap(),
    );
    idle["agent"] = json!("antigravity");
    assert_eq!(
        refused(&client, &idle)["message"],
        "the session's folder or conversation changed; it was not restarted"
    );
    assert_eq!(agents_started(&scratch).len(), 1);

    let mut restart = relay::restart(&session, project.to_str().unwrap(), None, None);
    restart["agent"] = json!("antigravity");
    client.send(&restart).unwrap();
    entry_where(&client, &session, |entry| entry["agent"] == "antigravity");
    attach_for_sweep(&client, &session);
    assert_eq!(
        agents_started(&scratch)[1..],
        [translator_args(&scratch, "agy", "")]
    );
}

#[test]
fn an_agent_the_server_does_not_know_is_refused_and_nothing_starts() {
    let scratch = Scratch::new("agent-no");
    let project = scratch.project().join("project");
    let client = scratch.client();
    for agent in [json!("gemini"), json!(""), json!("Claude"), json!(7)] {
        let open = json!({"type": "open", "id": "o1", "cwd": project, "agent": agent});
        assert_eq!(
            refused(&client, &open)["message"],
            "this server does not know that agent"
        );
    }
    client.send(&json!({"type": "list"})).unwrap();
    assert_eq!(next(&client, "sessions")["sessions"], json!([]));
    assert!(agents_started(&scratch).is_empty());

    let (session, _) = open_attached(&scratch, &client);
    let mut restart = relay::restart(&session, project.to_str().unwrap(), None, None);
    restart["agent"] = json!("gemini");
    assert_eq!(
        refused(&client, &restart)["message"],
        "this server does not know that agent"
    );
    assert_eq!(running_agents(&scratch), 1);
}

#[test]
fn a_bot_session_refuses_another_agent() {
    let scratch = Scratch::new("agent-bot");
    let project = scratch.0.join("project");
    let (client, bot, assignment) = prepare_bot_run(&scratch);
    let started = run_request(&client, &bot_run("bot_assignment_start", &bot, &assignment));
    let session = started["sessionId"].as_str().unwrap();
    let mut restart = relay::restart(session, project.to_str().unwrap(), None, None);
    restart["agent"] = json!("claude");
    assert_eq!(
        refused(&client, &restart)["message"],
        "a bot session runs only on Gentle Shell"
    );
    assert_eq!(
        std::fs::read_to_string(project.join("bot-launches")).unwrap(),
        "launch\n"
    );
}

/// The phone scrolls back through an agent's conversation, kept in the
/// server's folder and not in Gentle Shell's.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn an_agents_conversation_is_read_back_from_the_servers_own_folder() {
    let scratch = Scratch::new("agent-back");
    let project = std::fs::canonicalize(scratch.project().join("project")).unwrap();
    let kept = state_dir(&scratch).join("agent-sessions");
    std::fs::create_dir_all(&kept).unwrap();
    compacted_conversation(&project, 60, |n| json!(n.to_string()));
    std::fs::rename(project.join("conversation.jsonl"), kept.join("c.jsonl")).unwrap();
    std::fs::write(project.join("file-name"), "../state/agent-sessions/c").unwrap();
    let client = scratch.client();
    let session = open_agent(&client, &project, "claude");
    let snapshot = attach_for_sweep(&client, &session);
    assert_eq!(snapshot["historyBefore"], "m59");
    let page = earlier_page(&client, &session, &json!("m59"));
    assert_eq!(
        page["messages"].as_array().unwrap().last().unwrap()["content"],
        "58"
    );
}

/// Programs `claude` and `agy` for the server to find, in a folder of its
/// own search PATH, and the login shell that says it.
fn agent_programs(scratch: &Scratch, programs: &[&str]) -> (String, PathBuf) {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = scratch.0.join("agents-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let shell = bin.join("login-shell");
    std::fs::write(
        &shell,
        format!("#!/bin/sh\nprintf '__GENTLE_PATH_START__%s__GENTLE_PATH_END__' '{path}'\n"),
    )
    .unwrap();
    for program in programs {
        std::fs::write(bin.join(program), "#!/bin/sh\n").unwrap();
    }
    for file in std::fs::read_dir(&bin).unwrap() {
        let file = file.unwrap().path();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (path, shell)
}

#[test]
fn the_server_says_which_agents_its_machine_has_now() {
    let scratch = Scratch::new("agent-has");
    let (path, shell) = agent_programs(&scratch, &["agy"]);
    let mut command = scratch.command("stdio");
    // Not the programs of who runs the tests.
    command.env("HOME", scratch.0.join("home"));
    command.env("PATH", &path).env("SHELL", &shell);
    let (client, _) = Scratch::greet(command);
    let asked = json!({"type": "agents", "id": "a1"});
    client.send(&asked).unwrap();
    assert_eq!(
        next(&client, "agents"),
        json!({"type": "agents", "id": "a1", "agents": ["antigravity"]})
    );
    // Installed meanwhile.
    agent_programs(&scratch, &["agy", "claude"]);
    client.send(&asked).unwrap();
    assert_eq!(
        next(&client, "agents")["agents"],
        json!(["claude", "antigravity"])
    );
}

#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn the_phone_opens_a_session_on_an_agent_its_machine_has() {
    let scratch = Scratch::new("agent-web");
    let (path, shell) = agent_programs(&scratch, &["claude"]);
    let (_client, port, prefix) = phone_host(&scratch, &[], |start| {
        start.env("PATH", &path).env("SHELL", &shell);
        // Not the programs of who runs the tests.
        start.env("HOME", scratch.0.join("home"));
    });
    let port = (port, prefix.as_str());
    let mut events = Events::open(port, "/api/events");
    while events.next_of("machines")[0]["status"] != "connected" {}
    assert_eq!(
        http(port, "GET", "/api/agents?machine=this", None, None),
        (200, json!({"agents": ["claude"]}))
    );
    let project = scratch.project().join("project");
    let open = |agent: Value| {
        let mut body = json!({"machine": "this", "cwd": project});
        body["agent"] = agent;
        http(port, "POST", "/api/open", None, Some(&body))
    };
    for unknown in [json!("gemini"), json!(3)] {
        assert_eq!(
            open(unknown),
            (
                400,
                json!({"error": "this server does not know that agent"})
            )
        );
    }
    let (status, opened) = open(json!("claude"));
    assert_eq!(status, 200, "{opened}");
    while events.next_of("machines")[0]["sessions"][0]["agent"] != "claude" {}
    // An agent notes its start a moment after its session opened.
    let started = |count: usize| {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while agents_started(&scratch).len() < count && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        agents_started(&scratch)
    };
    assert_eq!(started(1), [translator_args(&scratch, "claude", "")]);
    // One that names none is Gentle Shell's, as before.
    assert_eq!(open(Value::Null).0, 200);
    assert_eq!(started(2)[1..], ["--mode rpc"]);
}

/// A server too old to know agents would open Gentle Shell instead: it is
/// never asked.
#[test]
fn the_phone_never_asks_an_older_server_for_another_agent() {
    let scratch = Scratch::new("agent-old");
    let log = scratch.0.join("opens.log");
    let does = format!(
        r#"*'"type":"open"'*|*'"type":"agents"'*) echo "$line" >> '{}'; printf '{{"type":"opened","id":"%s","session":"s2"}}\n' "$id" ;;"#,
        log.display()
    );
    let (_client, port, prefix) =
        host_over_ssh(&scratch, r#""closeUndo":true"#, r#""state":"idle""#, &does);
    let port = (port, prefix.as_str());
    listed_idle(port, 1);
    let old = json!({"error": "that machine's server is too old to run other agents; update it"});
    assert_eq!(
        http(port, "GET", "/api/agents?machine=ssh://me@old", None, None),
        (501, old.clone())
    );
    let mut body = json!({"machine": "ssh://me@old", "cwd": "/work", "agent": "claude"});
    assert_eq!(
        http(port, "POST", "/api/open", None, Some(&body)),
        (501, old)
    );
    assert!(!log.exists(), "it was asked");
    // Gentle Shell opens there as before.
    body.as_object_mut().unwrap().remove("agent");
    assert_eq!(
        http(port, "POST", "/api/open", None, Some(&body)),
        (200, json!({"session": "s2"}))
    );
}

/// The widget of the agents `run_agent` started, as its extension writes it.
fn run_agents_say(agents: &[(&str, &str, &str)]) -> Value {
    let tasks: Vec<Value> = agents
        .iter()
        .map(|(id, agent, status)| subagent(id, agent, status, 5, json!({})))
        .collect();
    let mut told = subagents_say(json!(tasks));
    let list = subagents_update(agents)["widgetLines"][0].clone();
    told["widgetKey"] = json!("gentle-run-agents");
    told["widgetLines"].as_array_mut().unwrap().push(list);
    told
}

/// An agent of `run_agent` at work when the server stops was cut, also when
/// its session says so on its way out; one that ended by then wasn't.
#[test]
fn a_stop_says_that_it_cut_a_run_agent() {
    let scratch = Scratch::new("runagent-stop");
    let ends = ["cancelled", "completed"];
    for end in ends {
        let folder = scratch.0.join(end);
        std::fs::create_dir_all(&folder).unwrap();
        let say = |status| run_agents_say(&[("r1", "worker", status)]).to_string();
        std::fs::write(folder.join("running"), say("running") + "\n").unwrap();
        std::fs::write(folder.join("end"), say(end) + "\n").unwrap();
        let startup = "cat running\ntrap 'cat end; exit 0' TERM\n";
        std::fs::write(folder.join("startup"), startup).unwrap();
    }
    let client = scratch.client();
    let ids = ends.map(|end| {
        let folder = scratch.0.join(end).to_string_lossy().into_owned();
        client.send(&relay::open("o", &folder)).unwrap();
        let id = next(&client, "opened")["session"].clone();
        let id = id.as_str().unwrap().to_owned();
        client.send(&json!({"type": "list"})).unwrap();
        entry_where(&client, &id, |entry| entry["state"] == "working");
        id
    });
    let stopped = scratch.command("stop").output().unwrap();
    assert!(stopped.status.success(), "{stopped:?}");
    let saved = std::fs::read(scratch.0.join("state/sessions.json")).unwrap();
    let saved: Value = serde_json::from_slice(&saved).unwrap();
    let cut = ids.map(|id| {
        let mut entries = saved.as_array().unwrap().iter();
        entries.find(|entry| entry["id"] == id).unwrap()["interrupted"] == true
    });
    assert_eq!(cut, [true, false]);
}

/// Every Gentle Shell session loads the extension, whoever opens it, with the
/// folders the Claude and Antigravity sessions of this server have.
#[test]
fn every_gentle_shell_session_gets_run_agent() {
    let scratch = Scratch::new("runagent");
    let project = scratch.project().join("project");
    std::fs::write(
        project.join("startup"),
        "env | grep '^GENTLE_SHELL_AGENTS_' | sort > agents.env\n",
    )
    .unwrap();
    let client = scratch.client();
    let (session, project) = open_attached(&scratch, &client);
    let state = state_dir(&scratch);
    let started = || std::fs::read_to_string(state.join("agents.args")).unwrap();
    let given = run_agent_args(&scratch);
    assert_eq!(started(), format!("--mode rpc{given}\n"));
    assert_eq!(
        std::fs::read_to_string(state.join("extensions/run-agent.mjs")).unwrap(),
        include_str!("../../pi-rpc/src/extensions/run-agent.mjs")
    );
    let env = std::fs::read_to_string(project.join("agents.env")).unwrap();
    let vars: Vec<&str> = env.lines().collect();
    let harness = state.join("harness");
    let sessions = state.join("agent-sessions");
    assert_eq!(
        vars[0],
        format!("GENTLE_SHELL_AGENTS_HARNESS={}", harness.display())
    );
    assert!(
        vars[1].starts_with("GENTLE_SHELL_AGENTS_PROGRAM=/"),
        "{env}"
    );
    assert_eq!(
        vars[2],
        format!("GENTLE_SHELL_AGENTS_SESSIONS={}", sessions.display())
    );

    // A session that can't have it opens as it did before there was one.
    std::fs::remove_dir_all(state.join("extensions")).unwrap();
    std::fs::write(state.join("extensions"), "").unwrap();
    client
        .send(&relay::restart(
            &session,
            project.to_str().unwrap(),
            None,
            None,
        ))
        .unwrap();
    next(&client, "detached");
    attach_for_sweep(&client, &session);
    assert_eq!(started().lines().last(), Some("--mode rpc"));
}

/// The agents of `run_agent` are listed beside Gentle Shell's own, whose list
/// is whole each time and never has them, and the session works while one does.
#[test]
fn phone_access_lists_the_agents_of_run_agent_beside_the_sessions_own() {
    let mut told = Told::new("webrunagents");
    let states = |session: &Value| {
        let shown = session["subagents"]["shown"].as_array().cloned();
        let shown = shown.unwrap_or_default().into_iter();
        shown
            .map(|one| {
                format!(
                    "{} {}",
                    one["id"].as_str().unwrap(),
                    one["state"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
    };
    told.emit(&[
        json!({"type": "agent_start"}),
        subagents_update(&[("w", "worker", "completed")]),
        subagents_say(json!([subagent("w", "worker", "completed", 1, json!({}))])),
        run_agents_say(&[("agent-1", "reviewer", "running")]),
    ]);
    told.listed(|session| states(session) == ["agent-1 running", "w finished"]);
    // Gentle Shell says all of its own again, and its turn ends.
    told.emit(&[
        subagents_update(&[("w", "worker", "completed")]),
        subagents_say(json!([])),
        json!({"type": "session_info_changed", "name": "Told again"}),
    ]);
    told.does(json!({"type": "settle"}));
    told.emit(&[json!({"type": "session_info_changed", "name": "Settled"})]);
    let settled = told.listed(|session| session["title"] == "Settled");
    assert_eq!(states(&settled), ["agent-1 running", "w finished"]);
    assert_eq!(settled["state"], "working");
    let path = format!(
        "/api/session-details?machine=this&session={}&subagent=agent-1",
        told.session
    );
    let about = http((told.port, told.prefix.as_str()), "GET", &path, None, None).1;
    let about = &about["subagent"];
    assert_eq!(
        (&about["name"], &about["task"], &about["tokens"]),
        (&json!("Reviewer"), &json!("Task agent-1"), &json!(2))
    );

    told.emit(&[run_agents_say(&[("agent-1", "reviewer", "failed")])]);
    let idle = told.listed(|session| session["state"] == "idle");
    assert_eq!(states(&idle), ["agent-1 failed", "w finished"]);
    // Its engine ended with the conversation.
    let mut cleared = run_agents_say(&[]);
    cleared.as_object_mut().unwrap().remove("widgetLines");
    told.emit(&[cleared]);
    told.listed(|session| states(session) == ["w finished"]);
}

/// Nobody can ask for them: who attaches later is told the last ones.
#[test]
fn who_attaches_later_is_told_the_agents_of_run_agent() {
    let told = Told::new("runagentslate");
    let last = run_agents_say(&[("agent-1", "reviewer", "completed")]);
    told.emit(&[
        run_agents_say(&[("agent-1", "reviewer", "running")]),
        last.clone(),
    ]);
    let later = |has: Option<&Value>| {
        let client = told.scratch.client();
        client.send(&relay::attach(&told.session)).unwrap();
        next(&client, "snapshot");
        let mark = json!({"type": "session_info_changed", "name": "Mark"});
        told.emit(std::slice::from_ref(&mark));
        let mut events = Vec::new();
        while events.last() != Some(&mark) {
            events.push(next(&client, "event")["record"].clone());
        }
        let widgets: Vec<&Value> = events
            .iter()
            .filter(|record| record["widgetKey"] == "gentle-run-agents")
            .collect();
        assert_eq!(widgets, Vec::from_iter(has));
    };
    later(Some(&last));
    let mut cleared = last.clone();
    cleared.as_object_mut().unwrap().remove("widgetLines");
    told.emit(&[cleared]);
    later(None);
}
