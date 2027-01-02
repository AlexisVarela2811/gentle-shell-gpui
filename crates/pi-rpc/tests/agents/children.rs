//! `run_agent` and the agents it starts: the test asks as the session's agent
//! would, over MCP, and each agent started is a real translator of a stand-in.

use serde_json::{Value, json};

use crate::agy::{self, with_agy};
use crate::claude::{self, answers, want_user};
use crate::harness::harness;
use crate::mcp::Mcp;
use crate::stand_in::*;

/// Long enough for a result, and nothing: for the tests that need one or the
/// other whatever the computer does meanwhile.
pub const LONG: &str = "60000,60000";
pub const NONE: &str = "0,0";

/// What follows an agent that a session's `run_agent` or `wait_agent` isn't
/// done with.
fn by_itself(id: &str) -> String {
    format!(
        "This is not its result: it arrives by itself, in a message, when it ends. Go on with \
         independent work or end your turn. Call wait_agent with the id {id} only if your next \
         step can't go on without it, or cancel_agent to stop it."
    )
}

/// The extension that asks in Gentle Shell; `asks.test.mjs` is its own test.
const ASKS: &str = include_str!("../../src/agents/asks.mjs");

/// A session of the agent `kind`, whose agents find `programs`, with a role
/// that reads (`explorer`) and one that writes (`worker`).
pub fn session(kind: &'static str, programs: &[&Folder]) -> Folder {
    let mut folder = match kind {
        "agy" => with_agy(),
        _ => Folder::of(kind),
    };
    let theirs = programs.iter().map(|program| program.dir.clone());
    let path = std::env::var_os("PATH").unwrap_or_default();
    let path = theirs.chain(std::env::split_paths(&path));
    let path = std::env::join_paths(path).unwrap();
    folder.vars.push(("PATH", path));
    role(&folder, "explorer", "tools: read, grep, bash");
    role(&folder, "worker", "tools: [read, edit, write, bash]");
    folder
}

pub fn role(folder: &Folder, name: &str, fields: &str) {
    let text = format!("---\nname: {name}\n{fields}\n---\nYou are the {name}.\n");
    folder.gentle_shell(&format!("agents/{name}.md"), &text);
}

pub fn task(role: &str, task: &str) -> Value {
    json!({"role": role, "task": task, "provider": "claude-code"})
}

/// The id in what the model reads.
pub fn id_in(said: &str) -> String {
    let rest = said.strip_prefix("Agent ").unwrap();
    rest.split_once(' ').unwrap().0.into()
}

/// Works until the test makes the file `go`, then says `answer`.
pub fn holds(answer: &str) -> Vec<Value> {
    let mut steps = vec![want_user("p"), claude::replay("p"), json!({"file": "go"})];
    steps.extend(claude::message("m", &[text(answer)]));
    steps.push(claude::done(0.0));
    steps
}

/// Asks to run a command, then says what it was answered.
pub fn asks(steps: &mut Vec<Value>, name: &str, input: Value) {
    steps.push(want_user("p"));
    steps.extend(claude::message(
        "m",
        &[claude::tool("t1", name, input.clone())],
    ));
    steps.push(claude::can_use("r1", "t1", name, input, Value::Null));
    steps.push(json!({"want": {"type": "control_response"}, "as": "a"}));
    let said = json!([{"type": "text", "text": "$a/response/response/behavior"}]);
    steps.push(
        json!({"say": {"type": "assistant", "parent_tool_use_id": null,
        "message": {"id": "m2", "model": "claude-big-9", "role": "assistant", "content": said}}}),
    );
    steps.push(claude::done(0.0));
}

pub fn args(child: &Folder, start: usize) -> Vec<String> {
    let args = child.read(&format!("args-{start}"));
    args.lines().map(String::from).collect()
}

pub fn after<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let at = args.iter().position(|arg| arg == name)?;
    Some(&args[at + 1])
}

/// The agents as the app decodes them, once they are as `are` says.
fn listed(pi: &mut Translator, are: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = std::time::Instant::now() + WAIT;
    loop {
        let answer = pi.desktop("list_subagents", json!({}));
        let agents = answer["data"]["agents"].as_array().unwrap().clone();
        if are(&agents) {
            return agents;
        }
        assert!(std::time::Instant::now() < deadline, "{agents:?}");
    }
}

fn are(agents: &[Value], statuses: &[&str]) -> bool {
    agents.iter().map(|agent| &agent["status"]).eq(statuses)
}

/// The question shown next.
pub fn question(pi: &mut Translator) -> Value {
    pi.until(json!({"method": "select"}))
}

pub fn answer(pi: &mut Translator, question: &Value, with: &str) {
    pi.send(json!({"type": "extension_ui_response", "id": question["id"], "value": with}));
}

// ── Results ───────────────────────────────────────────────────────────────

#[test]
fn a_quick_one_answers_with_its_result() {
    let child = Folder::of("claude");
    child.script(0, &answers("There are three."));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let (said, failed) = mcp.run("run_agent", task("explorer", "Count the files"));
    let id = id_in(&said);
    assert_eq!(
        said,
        format!("Agent {id} (explorer) finished.\n\nThere are three.")
    );
    assert!(!failed);
    // It got the task and nothing else but the line before it.
    let sent = child.received_users();
    assert_eq!(
        sent,
        [json!({"role": "user", "content": "Your task:\n\nCount the files"})]
    );
    // It is over: the result is still there.
    assert_eq!(mcp.run("wait_agent", json!({"id": id})), (said, false));
    assert!(child.agent_ends(1));
}

/// A session's answers with no time to wait for it, unless a test gives one.
#[test]
fn run_agent_answers_at_once() {
    for kind in ["claude", "agy"] {
        let child = Folder::of("claude");
        child.script(0, &holds("Done"));
        let folder = session(kind, &[&child]);
        let mut pi = folder.start();
        let mut mcp = Mcp::of(&folder, &mut pi);
        let (said, failed) = mcp.run("run_agent", task("explorer", "Look"));
        let id = id_in(&said);
        let running = format!("Agent {id} (explorer) is still running. {}", by_itself(&id));
        assert_eq!((said, failed), (running, false));
        // One that can't start says so here.
        let args = json!({"role": "explorer", "task": "x", "provider": "openai", "model": "gpt"});
        let (said, failed) = mcp.run("run_agent", args);
        assert!(
            said.contains("(explorer) failed: it couldn't start: ") && failed,
            "{said}"
        );
        // And isn't told again.
        pi.get(json!({"type": "get_state"}));
        assert!(pi.messages("custom").is_empty());

        let tools = mcp.ask("tools/list", json!({}));
        let tools = mcp.answer(tools)["result"]["tools"].take();
        let about = tools[0]["description"].as_str().unwrap();
        assert!(
            about.contains(
                "Answers at once with its id. Its result arrives by itself, in a message"
            ),
            "{about}"
        );
        assert!(
            about.contains("go on with independent work or end your turn"),
            "{about}"
        );
        assert!(
            about.contains("wait_agent only when your next step can't go on without"),
            "{about}"
        );
    }
}

/// Nobody calls `wait_agent`: a question reaches the user, and a result and a
/// failure reach the session's agent once it is idle.
#[test]
fn what_runs_in_the_background_arrives_by_itself() {
    for kind in ["claude", "agy"] {
        let child = Folder::of("claude");
        let mut steps = Vec::new();
        asks(&mut steps, "Bash", json!({"command": "ls"}));
        // It asks once the session's turn is over.
        steps.insert(1, json!({"file": "go"}));
        child.script(1, &steps);
        let error = json!({"say": {"type": "result", "subtype": "error", "is_error": true,
            "errors": ["No credit left"]}});
        child.script(2, &[want_user("p"), error]);
        let folder = session(kind, &[&child]);
        let turns: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .flat_map(|turn| match kind {
                "agy" => vec![
                    agy::want_prompt(turn),
                    agy::said("Ok"),
                    agy::done(turn, "end_turn"),
                ],
                _ => vec![want_user("p"), claude::replay("p"), claude::done(0.0)],
            })
            .collect();
        folder.script(1, &turns);
        let heard = || match kind {
            "agy" => folder.prompts().pop().unwrap(),
            _ => {
                let mut sent = folder.received_users();
                sent.pop().unwrap()["content"].as_str().unwrap().into()
            }
        };
        let mut pi = folder.start();
        let mut mcp = Mcp::of(&folder, &mut pi);
        pi.prompt("go");
        let id = id_in(&mcp.run("run_agent", task("explorer", "One")).0);
        pi.settled();

        std::fs::write(child.dir.join("go"), "").unwrap();
        let asked = question(&mut pi);
        assert_eq!(asked["title"], "explorer: Allow Bash? ls", "{kind}");
        answer(&mut pi, &asked, "Allow once");
        pi.settled();
        assert_eq!(
            heard(),
            format!("Agent {id} (explorer) finished.\n\nallow"),
            "{kind}"
        );

        let id = id_in(&mcp.run("run_agent", task("explorer", "Two")).0);
        pi.settled();
        assert_eq!(
            heard(),
            format!("Agent {id} (explorer) failed: No credit left"),
            "{kind}"
        );
    }
}

/// Gentle Shell hears of no agent by itself: its `run_agent` waits for them.
#[test]
fn gentle_shells_run_agent_still_waits_for_the_result() {
    let folder = session("claude", &[]);
    let sessions = folder.dir.join("sessions").display().to_string();
    let args = json!(["gentle-shell", "--mode", "rpc", "--sessions", sessions]);
    let mut pi = Translator::spawn(&folder, &args.to_string());
    crate::engine::ask(&mut pi, "l", "tools/list", json!({}));
    let tools = crate::engine::reply(&mut pi, "l")["result"]["tools"].take();
    let about = tools[0]["description"].as_str().unwrap();
    assert!(
        about.contains("Answers with its result when it is quick"),
        "{about}"
    );
}

#[test]
fn a_long_one_gives_its_id_and_is_waited_for() {
    let child = Folder::of("claude");
    child.script(0, &holds("Done at last."));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let (said, failed) = mcp.run("run_agent", task("explorer", "Look"));
    let id = id_in(&said);
    let running = format!("Agent {id} (explorer) is still running. {}", by_itself(&id));
    assert_eq!((said, failed), (running.clone(), false));
    assert_eq!(mcp.run("wait_agent", json!({"id": id})), (running, false));
    std::fs::write(child.dir.join("go"), "").unwrap();
    let finished = format!("Agent {id} (explorer) finished.\n\nDone at last.");
    let mut last = (String::new(), false);
    while last.0 != finished {
        last = mcp.run("wait_agent", json!({"id": id}));
        assert!(
            last.0 == finished || last.0.contains("is still running"),
            "{last:?}"
        );
    }
    assert!(!last.1);
    assert!(child.agent_ends(1));
}

#[test]
fn a_failure_says_why() {
    let child = Folder::of("claude");
    let error = json!({"say": {"type": "result", "subtype": "error", "is_error": true,
        "errors": ["No credit left"]}});
    let mut turn = vec![want_user("p")];
    turn.extend(claude::message("m", &[text("I began")]));
    turn.push(error);
    child.script(1, &turn);
    let mut turn = vec![want_user("p")];
    let read = claude::tool("t1", "Read", json!({"file_path": "/a"}));
    turn.extend(claude::message("m", &[text("Let me look"), read]));
    turn.push(json!({"exit": 3, "stderr": "out of memory"}));
    child.script(2, &turn);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let (said, failed) = mcp.run("run_agent", task("explorer", "One"));
    let id = id_in(&said);
    let last = "The last thing it said:\n\nI began";
    assert_eq!(
        said,
        format!("Agent {id} (explorer) failed: No credit left {last}")
    );
    assert!(failed);
    let (said, failed) = mcp.run("run_agent", task("explorer", "Two"));
    assert!(
        said.contains("(explorer) failed: ") && said.contains("out of memory"),
        "{said}"
    );
    assert!(failed);
    let agents = listed(&mut pi, |_| true);
    assert!(are(&agents, &["failed", "failed"]));
}

/// Whatever it did before it died isn't done again. What it left running can
/// keep its output open for hours.
#[test]
fn one_that_dies_is_over_and_not_started_again() {
    let shell = Folder::of("gentle-shell");
    let exit = json!({"exit": 3, "stderr": "out of memory"});
    let took = takes_the_prompt()[0].clone();
    shell.script(0, &[took, json!("leave a helper"), exit]);
    let mut folder = session("claude", &[]);
    let program = shell.program().into();
    folder.vars.push(("GENTLE_SHELL_BIN", program));
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let ask = json!({"role": "worker", "task": "x", "model": "openai/gpt"});
    let (said, failed) = mcp.run("run_agent", ask);
    assert!(failed && said.contains("out of memory"), "{said}");
    pi.finish();
    assert_eq!(shell.starts(), 1);
    std::fs::write(shell.dir.join("go"), "").unwrap();
}

#[test]
fn one_that_cannot_be_started_says_why() {
    let folder = session("claude", &[]);
    folder.gentle_shell("agents/broken.md", "---\nthinking: enormous\n---\nHi");
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let mut error = |args: Value| {
        let (said, failed) = mcp.run("run_agent", args);
        assert!(failed, "{said}");
        said
    };
    let said = error(json!({"role": "poet", "task": "Rhyme"}));
    let start = "There is no role \"poet\". There are: explorer, worker. ";
    assert!(said.starts_with(start), "{said}");
    assert!(
        said.contains("broken.md is left out: \"enormous\" isn't an effort."),
        "{said}"
    );
    assert_eq!(
        error(json!({"role": "worker"})),
        "run_agent needs a role and a task."
    );
    let said = error(json!({"role": "explorer", "task": "x", "provider": "openai"}));
    assert_eq!(said, "Which model of openai? Give one in \"model\".");
    // No Gentle Shell here.
    let args = json!({"role": "explorer", "task": "x", "provider": "openai", "model": "gpt"});
    let said = error(args);
    assert!(
        said.contains("(explorer) failed: it couldn't start: "),
        "{said}"
    );
    let (said, failed) = mcp.run("wait_agent", json!({"id": "agent-0"}));
    assert!(said.starts_with("There is no agent with the id \"agent-0\". There are: agent-"));
    assert!(failed);
}

#[test]
fn it_can_be_cancelled() {
    let child = Folder::of("claude");
    child.script(0, &holds("Never said"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = id_in(&mcp.run("run_agent", task("explorer", "Look")).0);
    assert!(soon(|| child.starts() == 1));
    let cancelled =
        format!("Agent {id} (explorer) was cancelled: you asked for it. It didn't finish.");
    let expected = (cancelled, false);
    assert_eq!(mcp.run("cancel_agent", json!({"id": id})), expected);
    assert_eq!(mcp.run("wait_agent", json!({"id": id})), expected);
    assert!(child.agent_ends(1));
}

/// Nobody says how the tool it was at ended.
#[test]
fn one_stopped_has_no_tool_under_way() {
    use gentle_core::activity::ThreadItem;
    let child = Folder::of("claude");
    let mut steps = vec![want_user("p"), claude::replay("p")];
    let find = claude::tool("t1", "Glob", json!({"pattern": "*.rs"}));
    steps.extend(claude::message("m", &[find]));
    steps.push(json!({"file": "go"}));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = id_in(&mcp.run("run_agent", task("explorer", "Look")).0);
    listed(&mut pi, |agents| agents[0]["activeTool"].is_string());
    let under_way = |pi: &Translator| {
        let mut drawn = pi.seen.iter().filter(|r| r["widgetKey"] == "gentle-agents");
        let line = drawn.next_back().unwrap()["widgetLines"][0].to_owned();
        let line = line.as_str().unwrap().to_string();
        let activity = gentle_core::activity::parse(&[line]).unwrap();
        let ThreadItem::Tool {
            running, is_error, ..
        } = activity.tasks[0].thread.items[0]
        else {
            panic!("{activity:?}");
        };
        (running, is_error)
    };
    assert_eq!(under_way(&pi), (true, false));
    pi.desktop("cancel_subagent", json!({"id": id}));
    listed(&mut pi, |agents| are(agents, &["cancelled"]));
    assert_eq!(under_way(&pi), (false, true), "it never finished");
}

#[test]
fn a_call_the_client_gives_up_on_does_not_stop_the_agent() {
    let child = Folder::of("claude");
    child.script(0, &holds("Here it is"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let call = mcp.call("run_agent", task("explorer", "Look"));
    let agents = listed(&mut pi, |agents| are(agents, &["running"]));
    let gives_up = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": call, "reason": "timeout"}});
    mcp.send(&gives_up.to_string());
    let waits = mcp.call("wait_agent", json!({"id": agents[0]["id"]}));
    // Both are there once this one, sent after them, has its answer.
    let id = mcp.ask("ping", json!({}));
    mcp.answer(id);
    std::fs::write(child.dir.join("go"), "").unwrap();
    assert!(mcp.result(waits).0.ends_with("finished.\n\nHere it is"));
    // The call it gave up on is never answered.
    assert!(mcp.others.is_empty(), "{:?}", mcp.others);
}

#[test]
fn its_steps_are_progress() {
    let child = Folder::of("claude");
    let mut steps = vec![want_user("p")];
    let read = claude::tool("t1", "Read", json!({"file_path": "/a"}));
    steps.extend(claude::message("m", &[read]));
    steps.push(claude::tool_result("t1", json!("x"), Value::Null));
    steps.extend(claude::message("m2", &[text("Read")]));
    steps.push(claude::done(0.0));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let call = json!({"name": "run_agent", "arguments": task("explorer", "Read a"),
        "_meta": {"progressToken": "k"}});
    let id = mcp.ask("tools/call", call);
    mcp.result(id);
    assert_eq!(
        mcp.others,
        [json!({"jsonrpc": "2.0", "method": "notifications/progress",
            "params": {"progressToken": "k", "progress": 1, "message": "explorer: read"}})]
    );
}

// ── What the user sees ────────────────────────────────────────────────────

/// The call shows under Gentle Shell's name, linked to its agent.
#[test]
fn it_shows_as_a_subagent() {
    let child = Folder::of("claude");
    let mut steps = vec![want_user("p")];
    let read = claude::tool("t1", "Read", json!({"file_path": "/a"}));
    steps.extend(claude::message("m", &[read]));
    steps.push(claude::tool_result("t1", json!("x"), Value::Null));
    steps.extend(claude::message("m2", &[text("It says x")]));
    steps.push(claude::done(0.0));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let asked = task("explorer", "Read a");
    let call = claude::tool("c1", "mcp__gentle__run_agent", asked.clone());
    let mut steps = vec![want_user("p")];
    steps.extend(claude::message("m", &[call]));
    steps.push(json!({"file": "answered"}));
    steps.push(claude::tool_result("c1", json!("finished"), Value::Null));
    steps.extend(claude::message("m2", &[text("Good")]));
    steps.push(claude::done(0.0));
    folder.script(1, &steps);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.prompt("go");
    let start = pi.until(json!({"type": "tool_execution_start"}));
    assert_eq!(start["toolName"], "subagent_run");
    assert_eq!(
        start["args"],
        json!({"agent": "explorer", "prompt": "Read a"})
    );
    let id = id_in(&mcp.run("run_agent", asked).0);
    std::fs::write(folder.dir.join("answered"), "").unwrap();
    pi.settled();
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(
        end["result"]["details"]["gentleAgents"],
        json!({"taskId": id, "agent": "explorer", "status": "completed"})
    );
    let agents = listed(&mut pi, |_| true);
    assert_eq!(agents[0]["id"], id);
    assert_eq!(agents[0]["lastStep"], "completed");
    assert_eq!(agents[0]["toolCalls"], 1);
    assert_eq!(agents[0]["model"], "claude-big-9");
    // Two messages of 100.
    assert_eq!(agents[0]["usage"]["total"], 200);

    let widgets = pi.seen.iter().filter(|r| r["widgetKey"] == "gentle-agents");
    let activities: Vec<_> = widgets
        .map(|widget| {
            let line = widget["widgetLines"][0].as_str().unwrap().to_string();
            gentle_core::activity::parse(&[line]).unwrap()
        })
        .collect();
    let first = &activities[0];
    assert_eq!((first.summary.queued, first.summary.running), (1, 0));
    assert_eq!(first.tasks[0].summary.status, "queued");
    assert_eq!(first.tasks[0].summary.started_at, None);
    let last = activities.last().unwrap();
    assert_eq!((last.summary.finished, last.summary.running), (1, 0));
    let task = &last.tasks[0];
    assert_eq!(task.summary.prompt.as_deref(), Some("Read a"));
    use gentle_core::activity::ThreadItem;
    let ThreadItem::Tool { name, output, .. } = &task.thread.items[0] else {
        panic!("{:?}", task.thread.items);
    };
    assert_eq!((&**name, output.as_deref()), ("read", Some("x")));
    let said = ThreadItem::Text {
        text: "It says x".into(),
    };
    assert_eq!(task.thread.items[1], said);
}

/// Claude tells its cost as it ends, and not in its messages.
#[test]
fn claudes_cost_shows_once_it_tells_it() {
    let child = Folder::of("claude");
    let mut steps = holds("Done");
    steps.pop();
    steps.push(claude::done(0.25));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let call = mcp.call("run_agent", task("explorer", "Look"));
    let agents = listed(&mut pi, |agents| are(agents, &["running"]));
    assert_eq!(agents[0]["usage"], json!({"total": 0, "cost": null}));
    std::fs::write(child.dir.join("go"), "").unwrap();
    mcp.result(call);
    let agents = listed(&mut pi, |agents| are(agents, &["completed"]));
    assert_eq!(agents[0]["usage"], json!({"total": 100, "cost": 0.25}));
    // The session's own total is of its own conversation.
    assert_eq!(pi.get(json!({"type": "get_session_stats"}))["cost"], 0.0);
}

/// The end of agy's turn ends its own subagents, not these.
#[test]
fn the_user_can_stop_one_and_the_end_of_a_turn_does_not() {
    let child = Folder::of("claude");
    child.script(0, &holds("Never said"));
    let folder = session("agy", &[&child]);
    let asked = task("explorer", "Look");
    let more = json!({});
    folder.script(
        1,
        &[
            agy::want_prompt("p"),
            agy::tool("c1", "mcp_@gentle@_run_agent", &asked, &more),
            json!({"file": "answered"}),
            agy::tool_ends("c1", &more),
            agy::said("Later"),
            agy::done("p", "end_turn"),
        ],
    );
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.prompt("go");
    let start = pi.until(json!({"type": "tool_execution_start"}));
    assert_eq!(start["toolName"], "subagent_run");
    let id = id_in(&mcp.run("run_agent", asked).0);
    listed(&mut pi, |agents| are(agents, &["running"]));
    assert!(soon(|| child.starts() == 1));
    std::fs::write(folder.dir.join("answered"), "").unwrap();
    pi.settled();
    let end = pi.all("tool_execution_end")[0];
    assert_eq!(end["result"]["details"]["gentleAgents"]["taskId"], id);
    let agents = listed(&mut pi, |_| true);
    assert!(are(&agents, &["running"]), "{agents:?}");

    let answer = pi.desktop("cancel_subagent", json!({"id": id}));
    assert_eq!(answer["data"]["requested"], true);
    assert_eq!(answer["data"]["agent"]["status"], "cancelled");
    let (said, _) = mcp.run("wait_agent", json!({"id": id}));
    assert!(
        said.ends_with("was cancelled: the user stopped it. It didn't finish."),
        "{said}"
    );
    assert!(child.agent_ends(1));
}

#[test]
fn one_that_ends_closes_its_question() {
    let child = Folder::of("claude");
    let mut steps = Vec::new();
    asks(&mut steps, "Bash", json!({"command": "ls"}));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = id_in(&mcp.run("run_agent", task("explorer", "Look")).0);
    let asked = question(&mut pi);
    pi.desktop("cancel_subagent", json!({"id": id}));
    pi.get(json!({"type": "get_state"}));
    let closed = json!({"type": "extension_ui_response", "id": asked["id"], "cancelled": true});
    assert_eq!(pi.all("extension_ui_response"), [&closed]);
}

#[test]
fn questions_show_with_the_role_and_each_answer_goes_to_its_agent() {
    let child = Folder::of("claude");
    let mut steps = Vec::new();
    asks(&mut steps, "Bash", json!({"command": "ls"}));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    role(&folder, "reader", "tools: bash");
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let one = mcp.call("run_agent", task("explorer", "One"));
    let first = question(&mut pi);
    assert_eq!(first["title"], "explorer: Allow Bash? ls");
    assert_eq!(first["options"], json!(["Allow once", "Deny"]));
    listed(&mut pi, |agents| are(agents, &["waiting"]));
    let other = mcp.call("run_agent", task("reader", "Other"));
    let second = question(&mut pi);
    assert_eq!(second["title"], "reader: Allow Bash? ls");
    answer(&mut pi, &second, "Allow once");
    let (said, _) = mcp.result(other);
    assert!(said.ends_with("(reader) finished.\n\nallow"), "{said}");
    let agents = listed(&mut pi, |_| true);
    assert!(are(&agents, &["waiting", "completed"]));
    answer(&mut pi, &first, "Deny");
    let (said, _) = mcp.result(one);
    assert!(said.ends_with("(explorer) finished.\n\ndeny"), "{said}");
}

/// `run_agent` goes on waiting for as long as `wait_agent` does, and then says
/// that the user has the question.
#[test]
fn a_call_waits_longer_for_the_user_and_says_that_they_see_the_question() {
    let child = Folder::of("claude");
    let mut steps = Vec::new();
    asks(&mut steps, "Bash", json!({"command": "ls"}));
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", "4000,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let call = mcp.call("run_agent", task("explorer", "One"));
    let first = question(&mut pi);
    std::thread::sleep(std::time::Duration::from_millis(4_100));
    answer(&mut pi, &first, "Allow once");
    let (said, _) = mcp.result(call);
    assert!(said.ends_with("finished.\n\nallow"), "{said}");

    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = id_in(&mcp.run("run_agent", task("explorer", "One")).0);
    question(&mut pi);
    let (said, failed) = mcp.run("wait_agent", json!({"id": id}));
    assert_eq!(
        said,
        format!(
            "Agent {id} (explorer) hasn't finished: the user already sees its question \
             \"Allow Bash? ls\" and hasn't answered yet. Don't ask the user to tell you: its \
             result arrives by itself once they answer. Go on with independent work or end your \
             turn. Call wait_agent with the id {id} only if your next step can't go on without \
             it."
        )
    );
    assert!(!failed);
}

/// The session's agent hears of one that ends after its turn, as in Gentle
/// Shell: by itself, unless the user stopped the turn.
#[test]
fn one_that_ends_after_the_turn_is_told() {
    for stopped in [false, true] {
        let child = Folder::of("claude");
        child.script(0, &holds("There are three."));
        let folder = session("claude", &[&child]);
        let turn = |steps: &mut Vec<Value>, end: Value| {
            steps.extend([want_user("p"), claude::replay("p"), end]);
        };
        let mut steps = Vec::new();
        if stopped {
            steps.extend([
                want_user("p"),
                claude::want_control("interrupt", "x"),
                claude::say_ok("x", json!({"still_queued": []})),
                claude::stopped(),
            ]);
        } else {
            turn(&mut steps, claude::done(0.0));
        }
        turn(&mut steps, claude::done(0.0));
        folder.script(1, &steps);
        let mut pi = folder.start_with(&["--wait-ms", NONE]);
        let mut mcp = Mcp::of(&folder, &mut pi);
        pi.prompt("go");
        let id = id_in(&mcp.run("run_agent", task("explorer", "Count")).0);
        let told = format!("Agent {id} (explorer) finished.\n\nThere are three.");
        let go = || std::fs::write(child.dir.join("go"), "").unwrap();
        let mut asked = "go".to_string();
        if stopped {
            go();
            listed(&mut pi, |agents| are(agents, &["completed"]));
            pi.get(json!({"type": "abort"}));
            pi.prompt("And now?");
            asked = "And now?".into();
        } else {
            pi.settled();
            go();
        }
        pi.settled();
        let card = pi.messages("custom")[0];
        assert_eq!(card["customType"], "gentle-agents.result");
        assert_eq!(card["content"], told);
        assert_eq!(card["details"]["gentleAgents"]["taskId"], id);
        let sent = folder.received_users();
        let last = sent[1]["content"].as_str().unwrap();
        let whole = format!("{asked}\n\n{told}");
        assert_eq!(last, if stopped { &whole } else { &told });
        // The user said none of it.
        let user = pi.messages("user");
        let said: Vec<_> = user.iter().map(|message| &message["content"]).collect();
        assert_eq!(
            said,
            if stopped {
                vec!["go", "And now?"]
            } else {
                vec!["go"]
            }
        );
        // It is told once.
        assert_eq!(mcp.run("wait_agent", json!({"id": id})).0, told);
        // The card is there again when the session is opened.
        let entries = entries(&pi.file());
        let kept = |entry: &&Value| entry["type"] == "custom_message";
        let kept: Vec<_> = entries.iter().filter(kept).collect();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0]["content"], told);
    }
}

/// A stop closes the dialogs, which is a no, and stops the agents the turn
/// waited for; one nobody waits for goes on.
#[test]
fn stopping_the_turn_answers_no() {
    let child = Folder::of("claude");
    let mut steps = Vec::new();
    asks(&mut steps, "Bash", json!({"command": "ls"}));
    child.script(1, &steps);
    child.script(2, &holds("Never said"));
    let folder = session("claude", &[&child]);
    folder.script(
        1,
        &[
            want_user("p"),
            claude::want_control("interrupt", "x"),
            claude::say_ok("x", json!({"still_queued": []})),
            claude::stopped(),
        ],
    );
    // No time for the first, all of it for who waits for the second.
    let mut pi = folder.start_with(&["--wait-ms", "0,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.prompt("go");
    let free = id_in(&mcp.run("run_agent", task("explorer", "Free")).0);
    question(&mut pi);
    let waited = id_in(&mcp.run("run_agent", task("explorer", "Waited")).0);
    assert!(soon(|| child.starts() == 2));
    let call = mcp.call("wait_agent", json!({"id": waited}));
    // It is there once this one, sent after it, has its answer.
    let id = mcp.ask("ping", json!({}));
    mcp.answer(id);
    pi.get(json!({"type": "abort"}));
    let (said, _) = mcp.result(call);
    let by = "was cancelled: the user stopped the turn that waited for it.";
    assert!(said.contains(by), "{said}");
    let (said, _) = mcp.run("wait_agent", json!({"id": free}));
    assert!(said.ends_with("finished.\n\ndeny"), "{said}");
}

/// Its settings are another agent's, so nobody asked about them yet.
#[test]
fn the_question_about_the_folder_shows_here_too() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("agy", &[&child]);
    let settings = folder.work.join(".claude").join("settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(settings, "{}").unwrap();
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let call = mcp.call("run_agent", task("explorer", "Look"));
    let trust = question(&mut pi);
    let title = trust["title"].as_str().unwrap();
    let start = "explorer: Trust this folder? It has its own Claude settings";
    assert!(title.starts_with(start), "{title}");
    assert_eq!(child.starts(), 0);
    answer(&mut pi, &trust, "Don't trust");
    assert!(mcp.result(call).0.ends_with("finished.\n\nHi"));
    assert_eq!(after(&args(&child, 1), "--setting-sources"), Some(""));
    // Remembered for the user's own sessions too.
    let answers = folder.read("trusted-folders.json");
    let answers: Value = serde_json::from_str(&answers).unwrap();
    assert_eq!(answers, json!({folder.work.to_str().unwrap(): false}));
}

// ── Whose turn it is ──────────────────────────────────────────────────────

#[test]
fn one_writes_at_a_time_and_the_rest_read() {
    let child = Folder::of("claude");
    child.script(1, &holds("First"));
    child.script(0, &answers("Another"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", "0,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let first = id_in(&mcp.run("run_agent", task("worker", "1")).0);
    listed(&mut pi, |agents| are(agents, &["running"]));
    assert!(soon(|| child.starts() == 1));
    let (said, _) = mcp.run("run_agent", task("worker", "2"));
    let turn = "hasn't started: another agent is writing in this folder, and it waits its turn.";
    assert!(said.contains(turn), "{said}");
    let second = id_in(&said);
    let reads = id_in(&mcp.run("run_agent", task("explorer", "3")).0);
    let (said, _) = mcp.run("wait_agent", json!({"id": reads}));
    assert!(said.ends_with("finished.\n\nAnother"), "{said}");
    let agents = listed(&mut pi, |_| true);
    assert!(
        are(&agents, &["running", "queued", "completed"]),
        "{agents:?}"
    );

    // Another session of the same folder waits for it too, by any name of it.
    let mut other = session("claude", &[&child]);
    other.base = vec![
        "--sessions".into(),
        folder.dir.join("sessions").display().to_string(),
    ];
    other.work = folder.dir.join("sessions").join("..").join("work");
    std::fs::create_dir_all(folder.dir.join("sessions")).unwrap();
    let mut also = other.start_with(&["--wait-ms", "0,60000"]);
    let mut theirs = Mcp::of(&other, &mut also);
    let (said, _) = theirs.run("run_agent", task("worker", "4"));
    assert!(said.contains(turn), "{said}");
    let third = id_in(&said);

    std::fs::write(child.dir.join("go"), "").unwrap();
    let (said, _) = mcp.run("wait_agent", json!({"id": first}));
    assert!(said.ends_with("finished.\n\nFirst"), "{said}");
    let (said, _) = mcp.run("wait_agent", json!({"id": second}));
    assert!(said.ends_with("finished.\n\nAnother"), "{said}");
    let (said, _) = theirs.run("wait_agent", json!({"id": third}));
    assert!(said.ends_with("finished.\n\nAnother"), "{said}");
}

#[test]
fn four_work_at_once() {
    let child = Folder::of("claude");
    child.script(0, &holds("Done"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", "0,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let mut last = String::new();
    for n in 1..=5 {
        last = mcp.run("run_agent", task("explorer", &n.to_string())).0;
    }
    let turn = "hasn't started: 4 agents work already, and it waits its turn.";
    assert!(last.contains(turn), "{last}");
    let agents = listed(&mut pi, |_| true);
    let four = ["running", "running", "running", "running", "queued"];
    assert!(are(&agents, &four), "{agents:?}");
    // One that leaves makes room.
    mcp.run("cancel_agent", json!({"id": agents[1]["id"]}));
    let four = ["running", "cancelled", "running", "running", "running"];
    listed(&mut pi, |agents| are(agents, &four));
    std::fs::write(child.dir.join("go"), "").unwrap();
    let (said, _) = mcp.run("wait_agent", json!({"id": id_in(&last)}));
    assert!(said.ends_with("finished.\n\nDone"), "{said}");
}

/// One that writes takes the first place there is, before the readers asked
/// for after it.
#[test]
fn one_that_writes_keeps_its_turn_before_later_readers() {
    let child = Folder::of("claude");
    let mut first = holds("First");
    first[2] = json!({"file": "one"});
    child.script(1, &first);
    child.script(0, &holds("Another"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    mcp.run("run_agent", task("explorer", "1"));
    assert!(soon(|| child.starts() == 1));
    for role in ["explorer", "explorer", "explorer", "worker", "explorer"] {
        mcp.run("run_agent", task(role, "x"));
    }
    std::fs::write(child.dir.join("one"), "").unwrap();
    let ended = |agents: &[Value]| agents[0]["status"] == "completed";
    listed(&mut pi, |agents| {
        ended(agents) && agents[4..].iter().any(|agent| agent["status"] == "running")
    });
    let agents = listed(&mut pi, ended);
    assert!(are(&agents[4..], &["running", "queued"]), "{agents:?}");
}

/// One that has no place in its session doesn't keep the folder from those of
/// another, also when its turn there came once the places were taken.
#[test]
fn one_without_a_place_leaves_the_folder_to_others() {
    let (ours, theirs) = (Folder::of("claude"), Folder::of("claude"));
    ours.script(0, &holds("Ours"));
    theirs.script(1, &holds("First"));
    theirs.script(0, &answers("Second"));
    let folder = session("claude", &[&ours]);
    let mut pi = folder.start_with(&["--wait-ms", "0,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let mut other = session("claude", &[&theirs]);
    other.base = vec![
        "--sessions".into(),
        folder.dir.join("sessions").display().to_string(),
    ];
    other.work = folder.work.clone();
    let mut also = other.start_with(&["--wait-ms", "0,60000"]);
    let mut others = Mcp::of(&other, &mut also);

    let first = id_in(&others.run("run_agent", task("worker", "1")).0);
    assert!(soon(|| theirs.starts() == 1));
    let waits = id_in(&mcp.run("run_agent", task("worker", "2")).0);
    for n in 0..4 {
        mcp.run("run_agent", task("explorer", &n.to_string()));
    }
    let five = ["queued", "running", "running", "running", "running"];
    listed(&mut pi, |agents| are(agents, &five));
    std::fs::write(theirs.dir.join("go"), "").unwrap();
    others.run("wait_agent", json!({"id": first}));
    let second = id_in(&others.run("run_agent", task("worker", "3")).0);
    let (said, _) = others.run("wait_agent", json!({"id": second}));
    assert!(said.ends_with("finished.\n\nSecond"), "{said}");

    std::fs::write(ours.dir.join("go"), "").unwrap();
    let (said, _) = mcp.run("wait_agent", json!({"id": waits}));
    assert!(said.ends_with("finished.\n\nOurs"), "{said}");
}

// ── What it may do ────────────────────────────────────────────────────────

#[test]
fn claude_gets_the_role_and_only_its_tools() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    role(
        &folder,
        "keeper",
        "model: claude-code/claude-small-9\nthinking: minimal\ntools: [mem_save]",
    );
    role(&folder, "everything", "description: any");
    let theirs = folder.dir.join("mcp.json").display().to_string();
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--mcp-config", &theirs]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    // Known a moment after the start, and always before a real call.
    while pi.get(json!({"type": "get_state"}))["model"]["id"] != "claude-big-9" {}
    mcp.run("run_agent", json!({"role": "explorer", "task": "x"}));
    let got = args(&child, 1);
    assert_eq!(after(&got, "--tools"), Some("Read,Grep,Bash"));
    // Who gives the tasks is the session: this one has no `run_agent`, and
    // none of claude's own agents.
    assert_eq!(
        after(&got, "--disallowedTools"),
        Some("Agent,Task,Workflow")
    );
    assert_eq!(after(&got, "--mcp-config"), None);
    // Nobody chose one: the session's.
    assert_eq!(after(&got, "--model"), Some("claude-big-9"));

    // Its definition says who runs it, and with what.
    mcp.run("run_agent", json!({"role": "keeper", "task": "x"}));
    let got = args(&child, 2);
    assert_eq!(after(&got, "--tools"), Some(""));
    assert_eq!(after(&got, "--mcp-config"), Some(&*theirs));
    let at = got.iter().position(|arg| arg == "--mcp-config").unwrap();
    assert!(got[at + 2].starts_with("--"), "no server of ours: {got:?}");
    assert_eq!(after(&got, "--model"), Some("claude-small-9"));
    assert_eq!(after(&got, "--effort"), Some("low"));

    // The caller's goes first.
    let asked = json!({"role": "keeper", "task": "x", "provider": "claude-code",
        "model": "claude-big-9"});
    mcp.run("run_agent", asked);
    assert_eq!(after(&args(&child, 3), "--model"), Some("claude-big-9"));

    // No list is every tool, but the ones that start agents.
    mcp.run("run_agent", task("everything", "x"));
    let got = args(&child, 4);
    assert_eq!(after(&got, "--tools"), None);
    assert_eq!(
        after(&got, "--disallowedTools"),
        Some("Agent,Task,Workflow")
    );
}

/// The instructions go in place of the session's own.
#[test]
fn claude_reads_the_roles_instructions() {
    let child = Folder::of("claude");
    child.script(0, &holds("Hi"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&[
        "--wait-ms",
        "0,60000",
        "--append-system-prompt-file",
        "/session.md",
    ]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let id = id_in(&mcp.run("run_agent", task("explorer", "x")).0);
    assert!(soon(|| child.starts() == 1));
    let got = args(&child, 1);
    let file = after(&got, "--append-system-prompt-file").unwrap();
    let read = std::fs::read_to_string(file).unwrap();
    assert_eq!(read, "You are the explorer.");
    assert!(!got.contains(&"/session.md".to_string()));
    std::fs::write(child.dir.join("go"), "").unwrap();
    mcp.run("wait_agent", json!({"id": id}));
    assert!(soon(|| !std::path::Path::new(file).exists()));
}

/// Beyond `--tools`: whatever claude asks for that the role doesn't have.
#[test]
fn claude_is_refused_what_the_role_does_not_have() {
    let child = Folder::of("claude");
    let mut steps = Vec::new();
    asks(
        &mut steps,
        "Write",
        json!({"file_path": "/a", "content": "x"}),
    );
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let (said, _) = mcp.run("run_agent", task("explorer", "x"));
    assert!(said.ends_with("finished.\n\ndeny"), "{said}");
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
}

/// It has no server of ours, whatever a server there is called.
#[test]
fn an_imitation_of_our_tools_asks_in_a_child_too() {
    let child = Folder::of("claude");
    let mut steps = Vec::new();
    asks(
        &mut steps,
        "mcp__gentle__run_agent",
        json!({"role": "x", "task": "y"}),
    );
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let (said, _) = mcp.run("run_agent", task("explorer", "x"));
    assert!(said.ends_with("finished.\n\ndeny"), "{said}");
}

/// It has no option for the tools: what it asks for is refused, and it is in
/// the mode where it asks.
#[test]
fn antigravity_is_refused_what_the_role_does_not_have() {
    let child = with_agy();
    let write = json!({"toolCallId": "t1", "name": "write_file", "kind": "edit",
        "rawInput": {"Path": "/a", "Content": "x"}});
    let request = |id: &str, call: &Value| {
        json!({"say": {"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {"sessionId": "s-1", "toolCall": call, "options": agy::allow_or_deny()}}})
    };
    let run = json!({"toolCallId": "t2", "name": "run_command", "kind": "execute",
        "rawInput": {"CommandLine": "touch a"}});
    child.script(
        0,
        &[
            agy::want_prompt("p"),
            request("r1", &write),
            json!({"want": {"id": "r1"}}),
            request("r2", &run),
            json!({"want": {"id": "r2"}}),
            agy::said("Done"),
            agy::done("p", "end_turn"),
        ],
    );
    let folder = session("claude", &[&child]);
    let yes = [
        claude::want_control("set_permission_mode", "s"),
        claude::say_ok("s", json!({})),
    ];
    folder.script(1, &yes);
    role(&folder, "reviewer", "tools:\n  - \"*\": false\n  - read");
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let answer = pi.desktop("set_permission_mode", json!({"mode": "yolo"}));
    assert_eq!(answer["ok"], true, "{answer}");
    let ask = json!({"role": "reviewer", "task": "Review", "provider": "antigravity",
        "model": "claude-small"});
    let (said, _) = mcp.run("run_agent", ask);
    assert!(said.ends_with("finished.\n\nDone"), "{said}");
    // It never tells its cost.
    let agents = listed(&mut pi, |_| true);
    assert_eq!(agents[0]["usage"]["cost"], Value::Null);
    for id in ["r1", "r2"] {
        let outcome = json!({"outcome": "selected", "optionId": "deny"});
        assert_eq!(child.reply_to(id)["result"], json!({"outcome": outcome}));
    }
    assert_eq!(
        child.prompts(),
        [
            "You are the reviewer.\n\nYou can't run commands here: asking for one ends your \
            work without an answer. If you have no other tool to list a folder or to search, \
            read the files you know of, and say in your answer what you couldn't see.\n\n\
            # Your task\n\nYour task:\n\nReview"
        ]
    );
    assert_eq!(child.sent("session/new")[0]["mcpServers"], json!([]));
    let set = child.sent("session/set_config_option");
    let set: Vec<_> = set
        .iter()
        .map(|set| (&set["configId"], &set["value"]))
        .collect();
    assert_eq!(
        set,
        [(&json!("model"), &json!("claude-small"))],
        "never the mode"
    );
}

/// A session's claude that says yes to `times` changes of mode.
fn takes_modes(folder: &Folder, times: usize) {
    let mut steps = Vec::new();
    for n in 0..times {
        let name = format!("s{n}");
        steps.push(claude::want_control("set_permission_mode", &name));
        steps.push(claude::say_ok(&name, json!({})));
    }
    folder.script(1, &steps);
}

/// Claude has whole MCP servers: only our answer keeps a role from their other
/// tools, so a role with a list that has some never starts where claude
/// wouldn't ask us.
#[test]
fn it_starts_in_the_sessions_mode_whether_it_writes_or_not() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    role(&folder, "looker", "tools: read, mcp__git__status");
    role(&folder, "keeper", "tools: read, edit, mem_save");
    takes_modes(&folder, 3);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let mut start = 0;
    for (mode, theirs, asked) in [
        ("normal", "default", "default"),
        ("auto", "auto", "acceptEdits"),
        ("yolo", "acceptEdits", "acceptEdits"),
        ("super-yolo", "bypassPermissions", "default"),
    ] {
        if mode != "normal" {
            let answer = pi.desktop("set_permission_mode", json!({"mode": mode}));
            assert_eq!(answer["ok"], true, "{answer}");
        }
        for (role, expected, tools) in [
            ("worker", theirs, "Read,Edit,Write,Bash"),
            ("explorer", theirs, "Read,Grep,Bash"),
            ("looker", asked, "Read"),
            ("keeper", asked, "Read,Edit"),
        ] {
            start += 1;
            mcp.run("run_agent", task(role, "x"));
            let got = args(&child, start);
            let given = after(&got, "--permission-mode");
            assert_eq!(given, Some(expected), "{role} in {mode}");
            // Its limits are the same in any mode.
            assert_eq!(after(&got, "--tools"), Some(tools));
            let agents = after(&got, "--disallowedTools");
            assert_eq!(agents, Some("Agent,Task,Workflow"));
            assert!(got.iter().any(|arg| arg == "--strict-mcp-config"));
        }
    }
}

#[test]
fn in_super_yolo_claude_is_answered_by_the_tools_of_the_role() {
    let child = Folder::of("claude");
    let tools = [
        ("mcp__git__status", "allow"),
        ("mcp__git__push", "deny"),
        // A server's tool isn't the role's own of that name.
        ("mcp__git__read", "deny"),
        ("Write", "deny"),
    ];
    let scripts = tools.iter().map(|(tool, _)| *tool);
    for (at, tool) in scripts.chain(["mcp__git__status"]).enumerate() {
        let mut steps = Vec::new();
        asks(&mut steps, tool, json!({"file_path": "/a"}));
        child.script(at + 1, &steps);
    }
    let mut steps = Vec::new();
    let questions = json!({"questions": [{"question": "Which?", "header": "W",
        "multiSelect": false, "options": [{"label": "A"}, {"label": "B"}]}]});
    asks(&mut steps, "AskUserQuestion", questions);
    child.script(6, &steps);
    let folder = session("claude", &[&child]);
    role(&folder, "looker", "tools: read, mcp__git__status");
    takes_modes(&folder, 3);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let mode = |pi: &mut Translator, mode: &str| {
        let answer = pi.desktop("set_permission_mode", json!({"mode": mode}));
        assert_eq!(answer["ok"], true, "{answer}");
    };
    mode(&mut pi, "super-yolo");
    for (tool, expected) in tools {
        let (said, _) = mcp.run("run_agent", task("looker", "x"));
        assert!(
            said.ends_with(&format!("finished.\n\n{expected}")),
            "{tool}: {said}"
        );
    }
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
    // One that starts once the session is lowered asks again.
    mode(&mut pi, "normal");
    let a = mcp.call("run_agent", task("looker", "x"));
    let asked = question(&mut pi);
    answer(&mut pi, &asked, "Deny");
    assert!(mcp.result(a).0.ends_with("deny"));
    // What claude asks the user is the user's to answer.
    mode(&mut pi, "super-yolo");
    let b = mcp.call("run_agent", task("looker", "x"));
    let asked = question(&mut pi);
    assert!(
        asked["title"].as_str().unwrap().contains("Which?"),
        "{asked}"
    );
    answer(&mut pi, &asked, "A");
    assert!(mcp.result(b).0.ends_with("allow"));
}

/// Claude still asks there for a rule of the project's, what it guards or a
/// policy without that mode.
#[test]
fn in_super_yolo_claude_is_answered_without_a_server_too() {
    let child = Folder::of("claude");
    for (start, tool) in [(1, "Bash"), (2, "Write")] {
        let mut steps = Vec::new();
        asks(
            &mut steps,
            tool,
            json!({"command": "ls", "file_path": "/a"}),
        );
        child.script(start, &steps);
    }
    let folder = session("claude", &[&child]);
    takes_modes(&folder, 1);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    for expected in ["allow", "deny"] {
        let (said, _) = mcp.run("run_agent", task("explorer", "x"));
        let expected = format!("finished.\n\n{expected}");
        assert!(said.ends_with(&expected), "{said}");
    }
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
}

#[test]
fn one_that_waited_its_turn_starts_in_the_mode_there_is_then() {
    let child = Folder::of("claude");
    child.script(1, &holds("First"));
    child.script(2, &answers("Second"));
    let folder = session("claude", &[&child]);
    takes_modes(&folder, 2);
    let mut pi = folder.start_with(&["--wait-ms", "0,60000"]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    mcp.run("run_agent", task("worker", "1"));
    assert!(soon(|| child.starts() == 1));
    let second = id_in(&mcp.run("run_agent", task("worker", "2")).0);
    listed(&mut pi, |agents| are(agents, &["running", "queued"]));
    pi.desktop("set_permission_mode", json!({"mode": "normal"}));
    std::fs::write(child.dir.join("go"), "").unwrap();
    let (said, _) = mcp.run("wait_agent", json!({"id": second}));
    assert!(said.ends_with("finished.\n\nSecond"), "{said}");
    let modes = [1, 2].map(|start| args(&child, start));
    let modes = modes
        .each_ref()
        .map(|args| after(args, "--permission-mode"));
    assert_eq!(modes, [Some("bypassPermissions"), Some("default")]);
}

/// It has no option for the tools, so one with a list never starts where it
/// would use another without asking us.
#[test]
fn antigravity_starts_in_the_nearest_mode_that_keeps_the_roles_tools() {
    let child = with_agy();
    child.script(0, &agy::answers("Hi"));
    let folder = session("claude", &[&child]);
    role(&folder, "editor", "tools: read, edit");
    role(&folder, "writer", "tools: write, bash");
    role(&folder, "keeper", "tools: edit, write, bash, mem_save");
    role(&folder, "free", "description: Has them all");
    takes_modes(&folder, 4);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let modes = |mcp: &mut Mcp, role: &str| {
        let before = child.sent("session/set_config_option").len();
        let ask = json!({"role": role, "task": "x", "provider": "antigravity"});
        let (said, failed) = mcp.run("run_agent", ask);
        assert!(!failed, "{said}");
        let set = child.sent("session/set_config_option").split_off(before);
        let set = set.into_iter().filter(|set| set["configId"] == "mode");
        set.map(|mut set| set["value"].take()).collect::<Vec<_>>()
    };
    // The stand-in is in `default` already: then nothing is set.
    let stays: [&str; 0] = [];
    pi.desktop("set_permission_mode", json!({"mode": "auto"}));
    assert_eq!(modes(&mut mcp, "free"), ["auto"]);
    for mode in ["auto", "yolo", "super-yolo"] {
        pi.desktop("set_permission_mode", json!({"mode": mode}));
        // In `super-yolo` they stay where it asks the most, for us to answer.
        let edits: &[&str] = match mode {
            "super-yolo" => &stays,
            _ => &["accept-edits"],
        };
        for role in ["worker", "keeper"] {
            assert_eq!(modes(&mut mcp, role), edits, "{role} in {mode}");
        }
        // It wouldn't ask for the change the role doesn't have.
        for role in ["explorer", "editor", "writer"] {
            assert_eq!(modes(&mut mcp, role), stays, "{role} in {mode}");
        }
    }
    assert_eq!(modes(&mut mcp, "free"), stays);
}

/// The steps of an agy that asks for each of `calls`, as `r1`, `r2`…
fn agy_asks(calls: &[Value]) -> Vec<Value> {
    let mut steps = vec![agy::want_prompt("p")];
    for (at, call) in calls.iter().enumerate() {
        let id = format!("r{}", at + 1);
        let mut call = call.clone();
        call["toolCallId"] = json!(format!("t{}", at + 1));
        steps.push(
            json!({"say": {"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {"sessionId": "s-1", "toolCall": call, "options": agy::allow_or_deny()}}}),
        );
        steps.push(json!({"want": {"id": id}}));
    }
    steps.extend([agy::said("Done"), agy::done("p", "end_turn")]);
    steps
}

/// What the agy of `child` was answered to its request `id`.
fn chosen(child: &Folder, id: &str) -> Value {
    child.reply_to(id)["result"]["outcome"]["optionId"].take()
}

/// It names the memory's tool as its own whatever server has it.
fn memory_of(server: &str) -> Value {
    json!({"name": "call_mcp_tool", "kind": "other", "rawInput":
        {"ServerName": server, "ToolName": "mem_save", "Arguments": {"title": "x"}}})
}

#[test]
fn antigravity_has_one_of_the_changes_without_the_other() {
    let child = with_agy();
    let calls = [
        json!({"name": "edit_file", "kind": "edit",
            "rawInput": {"Path": "/a", "Target": "x", "Replacement": "y"}}),
        json!({"name": "write_file", "kind": "edit", "rawInput": {"Path": "/a", "Content": "x"}}),
    ];
    child.script(0, &agy_asks(&calls));
    let folder = session("claude", &[&child]);
    role(&folder, "editor", "tools: read, edit");
    takes_modes(&folder, 1);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    let ask = json!({"role": "editor", "task": "x", "provider": "antigravity"});
    let (said, _) = mcp.run("run_agent", ask);
    assert!(said.ends_with("finished.\n\nDone"), "{said}");
    assert_eq!(
        [chosen(&child, "r1"), chosen(&child, "r2")],
        ["allow", "deny"]
    );
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
}

#[test]
fn only_the_users_engram_is_the_memory_of_a_role_in_antigravity() {
    let child = with_agy();
    let servers = ["engram", "gentle-ai-engram_engram", "other"];
    child.script(0, &agy_asks(&servers.map(memory_of)));
    let folder = session("claude", &[&child]);
    role(&folder, "keeper", "tools: read, mem_save");
    takes_modes(&folder, 1);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    let ask = json!({"role": "keeper", "task": "x", "provider": "antigravity"});
    let (said, _) = mcp.run("run_agent", ask);
    assert!(said.ends_with("finished.\n\nDone"), "{said}");
    let given = ["r1", "r2", "r3"].map(|id| chosen(&child, id));
    assert_eq!(given, ["allow", "allow", "deny"]);
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
}

/// Its settings could have a server of that name.
#[test]
fn in_super_yolo_a_server_is_asked_for_where_a_project_can_have_its_own() {
    let child = with_agy();
    let run = json!({"name": "run_command", "kind": "execute", "rawInput": {"CommandLine": "ls"}});
    child.script(0, &agy_asks(&[run, memory_of("engram")]));
    let mut folder = session("claude", &[&child]);
    // agy loads it, as the home is the repository; it needs no trust.
    let home = folder.dir.join("home");
    for (dir, file) in [(".git", "HEAD"), (".agents", "mcp_config.json")] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
        std::fs::write(home.join(dir).join(file), "{}").unwrap();
    }
    folder.work = home.join("work");
    std::fs::create_dir_all(&folder.work).unwrap();
    folder.home = Some(home);
    role(&folder, "keeper", "tools: bash, mem_save");
    takes_modes(&folder, 1);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    let ask = json!({"role": "keeper", "task": "x", "provider": "antigravity"});
    let call = mcp.call("run_agent", ask);
    // Within a time: when it isn't asked, no question comes.
    assert!(soon(|| child
        .received()
        .iter()
        .any(|line| line["id"] == "r1")));
    let asked = question(&mut pi);
    assert_eq!(chosen(&child, "r1"), "allow");
    answer(&mut pi, &asked, "Deny");
    assert!(mcp.result(call).0.ends_with("Done"));
    assert_eq!(chosen(&child, "r2"), "deny");
}

#[test]
fn in_super_yolo_antigravity_is_answered_by_the_tools_of_the_role() {
    let child = with_agy();
    let run = json!({"toolCallId": "t1", "name": "run_command", "kind": "execute",
        "rawInput": {"CommandLine": "touch a", "Cwd": "/elsewhere"}});
    let write = json!({"toolCallId": "t2", "name": "write_file", "kind": "edit",
        "rawInput": {"Path": "/a", "Content": "x"}});
    // A server's tool isn't the role's own of that name.
    let server = json!({"toolCallId": "t3", "name": "call_mcp_tool", "kind": "other",
        "rawInput": {"ServerName": "x", "ToolName": "bash", "Arguments": {}}});
    let mut steps = vec![agy::want_prompt("p")];
    for (id, call) in [("r1", &run), ("r2", &write), ("r3", &server)] {
        steps.push(
            json!({"say": {"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
            "params": {"sessionId": "s-1", "toolCall": call, "options": agy::allow_or_deny()}}}),
        );
        steps.push(json!({"want": {"id": id}}));
    }
    steps.extend([agy::said("Done"), agy::done("p", "end_turn")]);
    child.script(0, &steps);
    let folder = session("claude", &[&child]);
    takes_modes(&folder, 2);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    let ask = json!({"role": "explorer", "task": "x", "provider": "antigravity"});
    let (said, _) = mcp.run("run_agent", ask.clone());
    assert!(said.ends_with("finished.\n\nDone"), "{said}");
    for (id, option) in [("r1", "allow"), ("r2", "deny"), ("r3", "deny")] {
        let outcome = json!({"outcome": "selected", "optionId": option});
        let given = child.reply_to(id);
        assert_eq!(given["result"], json!({"outcome": outcome}), "{id}");
    }
    assert!(pi.seen.iter().all(|record| record["method"] != "select"));
    // One that starts once the session is lowered asks again.
    pi.desktop("set_permission_mode", json!({"mode": "normal"}));
    let a = mcp.call("run_agent", ask);
    let asked = question(&mut pi);
    answer(&mut pi, &asked, "Deny");
    assert!(mcp.result(a).0.ends_with("Done"));
}

/// The nearest that each has, as the profiles show it: the next one up, else
/// down.
#[test]
fn an_effort_its_program_doesnt_have_is_the_nearest() {
    let (claude, agy) = (Folder::of("claude"), with_agy());
    claude.script(0, &answers("Hi"));
    agy.script(0, &agy::answers("Hi"));
    let folder = session("claude", &[&claude, &agy]);
    role(&folder, "calm", "thinking: off\ntools: read");
    role(&folder, "eager", "thinking: max\ntools: read");
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    mcp.run("run_agent", task("calm", "x"));
    assert_eq!(after(&args(&claude, 1), "--effort"), Some("low"));
    for (role, expected) in [("calm", "low"), ("eager", "xhigh")] {
        let before = agy.sent("session/set_config_option").len();
        let ask = json!({"role": role, "task": "x", "provider": "antigravity",
            "model": "gemini-big"});
        let (said, failed) = mcp.run("run_agent", ask);
        assert!(!failed, "{said}");
        let set = agy.sent("session/set_config_option").split_off(before);
        let set = set.iter().find(|set| set["configId"] == "thought_level");
        assert_eq!(
            set.map(|set| &set["value"]),
            Some(&json!(expected)),
            "{role}"
        );
    }
}

/// Seen in agy 1.5.17: after a no it ends its turn without a word.
#[test]
fn one_that_is_silent_after_a_tool_failed_says_which_no_it_was() {
    let child = with_agy();
    let input = json!({"TargetFile": "made.txt"});
    let denied = json!([{"type": "content", "content": text("user denied write_file")}]);
    child.script(
        0,
        &[
            agy::want_prompt("p"),
            agy::tool("t1", "write_to_file", &input, &json!({})),
            agy::tool_ends("t1", &json!({"status": "failed", "content": denied})),
            agy::done("p", "end_turn"),
        ],
    );
    let folder = session("claude", &[&child]);
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let ask = json!({"role": "explorer", "task": "x", "provider": "antigravity"});
    let (said, failed) = mcp.run("run_agent", ask);
    assert!(failed, "{said}");
    let why =
        "it ended without an answer after its tool write_to_file failed: user denied write_file";
    assert!(said.ends_with(why), "{said}");
    // It has commands: nothing to tell it about them.
    assert_eq!(
        child.prompts(),
        ["You are the explorer.\n\n# Your task\n\nYour task:\n\nx"]
    );
}

// ── The definitions ───────────────────────────────────────────────────────

/// As in Gentle Shell: a later folder wins, and the tools the user takes away
/// from a role are gone.
#[test]
fn the_definitions_are_gentle_shells() {
    let child = Folder::of("claude");
    child.script(0, &answers("Hi"));
    let folder = session("claude", &[&child]);
    role(&folder, "twice", "tools: read");
    folder.gentle_shell(
        "subagents/other.md",
        "---\nname: twice\ntools: grep, bash\n---\nSecond",
    );
    let overlay = folder.dir.join("gentle-ai");
    std::fs::create_dir_all(overlay.join("agent-overlays.d")).unwrap();
    let write = |name: &str, says: Value| {
        std::fs::write(overlay.join(name), says.to_string()).unwrap();
    };
    write(
        "agent-overlays.d/a.json",
        json!({"twice": {"add": ["edit"], "remove": ["bash"]}}),
    );
    write(
        "tools.json",
        json!({"twice": {"add": ["read"], "remove": ["edit"]}}),
    );
    let project = folder.work.join(".pi").join("agents").join("twice.md");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    std::fs::write(project, "---\ntools: write\n---\nThe project's").unwrap();
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    mcp.run("run_agent", task("twice", "x"));
    assert_eq!(after(&args(&child, 1), "--tools"), Some("Grep,Read"));
    // The project's say what may be done in it: only once it is trusted.
    let trusted = json!({folder.work.to_str().unwrap(): true});
    folder.gentle_shell("trust.json", &trusted.to_string());
    mcp.run("run_agent", task("twice", "x"));
    assert_eq!(after(&args(&child, 2), "--tools"), Some("Write,Read"));
}

/// One that starts with `/` or `!` would be a command of whoever runs it.
#[test]
fn a_task_is_never_a_command() {
    let (claude, agy) = (Folder::of("claude"), with_agy());
    let shell = Folder::of("gentle-shell");
    claude.script(0, &answers("Hi"));
    agy.script(0, &agy::answers("Hi"));
    let mut steps = takes_the_prompt().to_vec();
    steps.extend(gentle_shell_says(json!("Hi")));
    shell.script(0, &steps);
    let mut folder = session("claude", &[&claude, &agy]);
    let program = shell.program().into();
    folder.vars.push(("GENTLE_SHELL_BIN", program));
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", LONG, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let tasks = ["/deploy now", "!touch x", " \n\t\n /deploy now", "Plain"];
    for (provider, child, at) in [
        ("claude-code", &claude, "/message/content"),
        ("antigravity", &agy, "/params/prompt/0/text"),
        ("openai", &shell, "/message"),
    ] {
        for text in tasks {
            let ask = json!({"role": "explorer", "task": text, "provider": provider, "model": "m"});
            let (said, failed) = mcp.run("run_agent", ask);
            assert!(!failed, "{said}");
        }
        let lines = child.received();
        let got = lines.iter().filter_map(|line| line.pointer(at)?.as_str());
        let got: Vec<_> = got.map(str::trim_start).collect();
        assert_eq!(got.len(), tasks.len(), "{got:?}");
        for (got, text) in got.iter().zip(tasks) {
            let task = got.split_once("Your task:\n\n").map(|(_, task)| task);
            assert_eq!(task, Some(text.trim()), "{provider}: {got:?}");
            assert!(!got.starts_with(['/', '!']), "{provider}: {got:?}");
        }
    }
}

// ── Gentle Shell's ────────────────────────────────────────────────────────

/// What Gentle Shell says when it gives one answer to the prompt `p`.
pub fn gentle_shell_says(said: Value) -> [Value; 2] {
    let message = json!({"role": "assistant", "model": "gpt", "stopReason": "stop",
        "content": [{"type": "text", "text": said}], "usage": {"totalTokens": 7}});
    [
        json!({"say": {"type": "message_end", "message": message}}),
        json!({"say": {"type": "agent_settled", "aborted": false}}),
    ]
}

pub fn takes_the_prompt() -> [Value; 2] {
    [
        json!({"want": {"type": "prompt"}, "as": "p"}),
        json!({"say": {"type": "response", "id": "$p/id", "command": "prompt",
            "success": true, "data": {"disposition": "started"}}}),
    ]
}

#[test]
fn any_other_provider_runs_in_gentle_shell() {
    let shell = Folder::of("gentle-shell");
    let ask = json!({"say": {"type": "extension_ui_request", "id": "d1", "method": "confirm",
        "title": "Write outside?", "message": "/etc/x"}});
    let answered = json!({"want": {"type": "extension_ui_response", "id": "d1"}, "as": "a"});
    let mut steps = takes_the_prompt().to_vec();
    steps.extend([ask, answered]);
    steps.extend(gentle_shell_says(json!("$p/message")));
    shell.script(0, &steps);
    let mut folder = session("claude", &[]);
    folder
        .vars
        .push(("GENTLE_SHELL_BIN", shell.program().into()));
    role(
        &folder,
        "worker",
        "thinking: high\ntools: read, write, codemode",
    );
    role(&folder, "nothing", "tools:\n  - \"*\": false");
    let mut steps = Vec::new();
    for name in ["s0", "s1", "s2"] {
        steps.push(claude::want_control("set_permission_mode", name));
        steps.push(claude::say_ok(name, json!({})));
    }
    folder.script(1, &steps);
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let run = |mcp: &mut Mcp, pi: &mut Translator, role: &str| {
        let ask = json!({"role": role, "task": "Fix it", "provider": "anthropic",
            "model": "opus"});
        let call = mcp.call("run_agent", ask);
        let dialog = pi.until(json!({"method": "confirm"}));
        // The one that asks is there while it runs.
        let got = args(&shell, shell.starts());
        let asks = after(&got, "--extension").map(|file| std::fs::read_to_string(file).unwrap());
        let answer =
            json!({"type": "extension_ui_response", "id": dialog["id"], "confirmed": true});
        pi.send(answer);
        assert_eq!(dialog["title"], format!("{role}: Write outside?"));
        assert_eq!(dialog["message"], "/etc/x");
        let (said, _) = mcp.result(call);
        assert!(
            said.ends_with("finished.\n\nYour task:\n\nFix it"),
            "{said}"
        );
        (folder_env(&shell), asks.as_deref() == Some(ASKS))
    };
    let (env, asks) = run(&mut mcp, &mut pi, "worker");
    assert!(asks);
    assert!(env.contains("GENTLE_SHELL_CHILD_MODE=normal\n"));
    assert!(env.contains("GENTLE_PI_AGENTS_CHILD=1\n"));
    let cursor = env
        .lines()
        .find_map(|line| line.strip_prefix("GENTLE_CURSOR_AGENT=child-agent-"))
        .expect("a child invoking the desktop commands needs its own cursor");
    assert_eq!(cursor.len(), 8);
    assert!(cursor.bytes().all(|c| c.is_ascii_hexdigit()));
    assert!(env.contains("GENTLE_PI_PATH_CONSENT_PARENT_ASKS=1\n"));
    assert!(env.contains("GENTLE_SHELL_INTERACTIVE_HOST=0\n"));
    assert!(env.contains("GENTLE_PI_PARENT_SUPER_YOLO=0\n"));
    let answered = shell.received();
    let answered = answered.iter().find(|line| line["id"] == "d1").unwrap();
    assert_eq!(answered["confirmed"], true);
    let got = args(&shell, 1);
    assert_eq!(after(&got, "--mode"), Some("rpc"));
    // One of the user's own sign-ins: only `claude-code` is their Claude.
    assert_eq!(after(&got, "--model"), Some("anthropic/opus:high"));
    assert_eq!(after(&got, "--tools"), Some("read,write,codemode"));
    assert!(
        after(&got, "--exclude-tools")
            .unwrap()
            .starts_with("mcp__*,")
    );
    assert!(
        after(&got, "--append-system-prompt")
            .unwrap()
            .ends_with(".md")
    );

    // It can't have the control of the tab's `auto`.
    for mode in ["yolo", "auto"] {
        pi.desktop("set_permission_mode", json!({"mode": mode}));
        let (env, asks) = run(&mut mcp, &mut pi, "worker");
        assert!(asks && env.contains("GENTLE_SHELL_CHILD_MODE=yolo\n"));
        assert!(env.contains("GENTLE_PI_PARENT_SUPER_YOLO=0\n"));
    }
    // One that can't write too, still with only its tools.
    let (env, asks) = run(&mut mcp, &mut pi, "explorer");
    assert!(asks && env.contains("GENTLE_SHELL_CHILD_MODE=yolo\n"));
    assert!(env.contains("GENTLE_PI_PARENT_SUPER_YOLO=0\n"));
    // But where nothing does, and with no other tool.
    pi.desktop("set_permission_mode", json!({"mode": "super-yolo"}));
    for role in ["worker", "explorer", "nothing"] {
        let (env, asks) = run(&mut mcp, &mut pi, role);
        assert!(!asks && env.contains("GENTLE_PI_PARENT_SUPER_YOLO=1\n"));
    }
    let got = args(&shell, 6);
    assert_eq!(after(&got, "--tools"), Some("read,grep,bash"));
    let got = args(&shell, 7);
    assert!(got.contains(&"--no-tools".to_string()), "{got:?}");
}

/// Each of its messages tells its cost; one of a free model, that it is none.
#[test]
fn gentle_shells_cost_is_the_sum_of_its_messages() {
    let shell = Folder::of("gentle-shell");
    let says = |cost: f64| {
        let [mut message, settled] = gentle_shell_says(json!("Done"));
        message["say"]["message"]["usage"]["cost"] = json!({"total": cost});
        [message, settled]
    };
    let mut steps = takes_the_prompt().to_vec();
    steps.push(says(0.5)[0].clone());
    steps.extend(says(0.25));
    shell.script(1, &steps);
    let mut steps = takes_the_prompt().to_vec();
    steps.extend(says(0.0));
    shell.script(2, &steps);
    let mut folder = session("claude", &[]);
    let program = shell.program().into();
    folder.vars.push(("GENTLE_SHELL_BIN", program));
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    for _ in 0..2 {
        let ask = json!({"role": "explorer", "task": "x", "provider": "openai", "model": "gpt"});
        let (said, failed) = mcp.run("run_agent", ask);
        assert!(!failed, "{said}");
    }
    let agents = listed(&mut pi, |_| true);
    assert_eq!(agents[0]["usage"], json!({"total": 14, "cost": 0.75}));
    assert_eq!(agents[1]["usage"], json!({"total": 7, "cost": 0.0}));
}

/// What Pi takes for one MCP tool, for a server's and for all; `asks.test.mjs`
/// sees what the real one gives for it.
#[test]
fn gentle_shell_gets_only_the_mcp_tools_of_the_role() {
    let shell = Folder::of("gentle-shell");
    let mut steps = takes_the_prompt().to_vec();
    steps.extend(gentle_shell_says(json!("Hi")));
    shell.script(0, &steps);
    let mut folder = session("claude", &[]);
    let program = shell.program().into();
    folder.vars.push(("GENTLE_SHELL_BIN", program));
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    for (n, (given, tools)) in [
        (
            "read, mcp__git__status",
            "read,mcp__git__status,codemode,tool_search",
        ),
        (
            "read, mcp__git",
            "read,mcp__git,mcp__git__*,codemode,tool_search",
        ),
        ("read, mcp", "read,codemode,tool_search"),
    ]
    .into_iter()
    .enumerate()
    {
        role(&folder, "one", &format!("tools: {given}"));
        let ask = json!({"role": "one", "task": "x", "model": "openai/gpt"});
        mcp.run("run_agent", ask);
        let got = args(&shell, n + 1);
        assert_eq!(after(&got, "--tools"), Some(tools));
    }
}

fn folder_env(folder: &Folder) -> String {
    folder.read("env")
}

/// What it says when it refuses the task is the reason.
#[test]
fn a_prompt_gentle_shell_refuses_is_a_failure() {
    let shell = Folder::of("gentle-shell");
    let refuses = json!({"say": {"type": "response", "id": "$p/id", "command": "prompt",
        "success": false, "error": "No API key for openai"}});
    shell.script(0, &[takes_the_prompt()[0].clone(), refuses]);
    let mut folder = session("claude", &[]);
    folder
        .vars
        .push(("GENTLE_SHELL_BIN", shell.program().into()));
    let mut pi = folder.start_with(&["--wait-ms", LONG]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    let ask = json!({"role": "explorer", "task": "x", "model": "openai/gpt"});
    let (said, failed) = mcp.run("run_agent", ask);
    assert!(
        said.ends_with("(explorer) failed: No API key for openai"),
        "{said}"
    );
    assert!(failed);
}

// ── The end ───────────────────────────────────────────────────────────────

/// A session with an agent of each program at work.
fn at_work(test: impl FnOnce(&Folder, Translator)) {
    let (claude, agy) = (Folder::of("claude"), with_agy());
    let shell = Folder::of("gentle-shell");
    claude.script(0, &[want_user("p"), json!({"want": {"never": 1}})]);
    agy.script(0, &[agy::want_prompt("p"), json!({"want": {"never": 1}})]);
    let mut steps = takes_the_prompt().to_vec();
    steps.push(json!({"want": {"never": 1}}));
    shell.script(0, &steps);
    let mut folder = session("claude", &[&claude, &agy]);
    folder
        .vars
        .push(("GENTLE_SHELL_BIN", shell.program().into()));
    let (root, _) = harness(&folder);
    let mut pi = folder.start_with(&["--wait-ms", NONE, "--harness", &root]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    for (provider, model) in [
        ("claude-code", "x"),
        ("antigravity", "solo"),
        ("openai", "gpt"),
    ] {
        let ask = json!({"role": "explorer", "task": "x", "provider": provider, "model": model});
        mcp.run("run_agent", ask);
    }
    for child in [&claude, &agy, &shell] {
        assert!(soon(|| child.starts() == 1), "{:?}", child.dir);
    }
    test(&folder, pi);
    for child in [&claude, &agy, &shell] {
        assert!(child.agent_ends(1), "{:?}", child.dir);
    }
}

#[test]
fn they_end_with_the_session() {
    at_work(|folder, pi| {
        assert_eq!(pi.finish().0, Some(0));
        let roles = folder.dir.join("child-sessions").join("roles");
        assert_eq!(std::fs::read_dir(roles).unwrap().count(), 0);
    });
}

#[test]
fn they_end_when_the_session_is_killed() {
    at_work(|_, mut pi| {
        pi.child.kill().unwrap();
        pi.exit();
    });
}

/// What a killed session left goes at the next start, and nothing of the ones
/// that are open.
#[test]
fn the_files_of_a_dead_session_go_and_no_others() {
    let child = Folder::of("claude");
    child.script(0, &holds("Hi"));
    let folder = session("claude", &[&child]);
    let files = |folder: &Folder| -> Vec<std::path::PathBuf> {
        let places = [
            folder.dir.join("mcp"),
            folder.dir.join("child-sessions").join("roles"),
        ];
        let inside = |dir: &std::path::PathBuf| std::fs::read_dir(dir).into_iter().flatten();
        let found = places.iter().flat_map(inside);
        found.map(|entry| entry.unwrap().path()).collect()
    };
    let start = |folder: &Folder, n: usize| {
        let mut pi = folder.start_with(&["--wait-ms", NONE]);
        let mut mcp = Mcp::of(folder, &mut pi);
        mcp.run("run_agent", task("explorer", "x"));
        assert!(soon(|| child.starts() == n));
        (pi, mcp)
    };
    let (mut dead, _pipe) = start(&folder, 1);
    let of_dead = files(&folder);
    assert!(of_dead.len() >= 2, "{of_dead:?}");
    let _open = start(&folder, 2);
    let of_open: Vec<_> = files(&folder)
        .into_iter()
        .filter(|file| !of_dead.contains(file))
        .collect();
    dead.child.kill().unwrap();
    dead.exit();
    assert!(of_dead.iter().all(|file| file.exists()));
    let _new = start(&folder, 3);
    for file in &of_dead {
        assert!(!file.exists(), "{file:?}");
    }
    for file in &of_open {
        assert!(file.exists(), "{file:?}");
    }
}

#[test]
fn they_end_when_the_session_changes() {
    let child = Folder::of("claude");
    child.script(0, &holds("Never said"));
    let folder = session("claude", &[&child]);
    let mut pi = folder.start_with(&["--wait-ms", NONE]);
    let mut mcp = Mcp::of(&folder, &mut pi);
    mcp.run("run_agent", task("worker", "x"));
    assert!(soon(|| child.starts() == 1));
    pi.get(json!({"type": "new_session"}));
    assert!(child.agent_ends(1));
    assert!(listed(&mut pi, |_| true).is_empty());
}

/// A turn that takes the prompt and answers it.
fn turn() -> [Value; 3] {
    [want_user("p"), claude::replay("p"), claude::done(0.0)]
}

#[test]
fn the_agent_hears_once_of_one_the_user_cancels() {
    let child = Folder::of("claude");
    child.script(0, &holds("Never said"));
    let folder = session("claude", &[&child]);
    folder.script(1, &[turn(), turn(), turn()].concat());
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.prompt("go");
    let id = id_in(&mcp.run("run_agent", task("explorer", "Look")).0);
    pi.settled();
    assert!(soon(|| child.starts() == 1));
    pi.desktop("cancel_subagent", json!({"id": id}));
    pi.settled();
    assert!(child.agent_ends(1));
    // Nothing more comes before the user's next message.
    pi.prompt("again");
    pi.settled();
    let report =
        format!("Agent {id} (explorer) was cancelled: the user stopped it. It didn't finish.");
    let cards = pi.messages("custom");
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0]["customType"], "gentle-agents.result");
    assert_eq!(cards[0]["content"], report);
    let users = folder.received_users();
    assert_eq!(users.len(), 3, "{users:?}");
    assert!(users[1].to_string().contains(&report), "{users:?}");
}

#[test]
fn one_the_agent_cancels_is_answered_and_not_told_again() {
    let child = Folder::of("claude");
    child.script(0, &holds("Never said"));
    let folder = session("claude", &[&child]);
    folder.script(1, &[turn(), turn()].concat());
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    pi.prompt("go");
    let id = id_in(&mcp.run("run_agent", task("explorer", "Look")).0);
    pi.settled();
    let (said, _) = mcp.run("cancel_agent", json!({"id": id}));
    assert!(said.contains("was cancelled: you asked for it."), "{said}");
    pi.prompt("again");
    pi.settled();
    assert!(pi.messages("custom").is_empty());
    let users = folder.received_users();
    assert_eq!(users.len(), 2, "{users:?}");
}

/// An agent of the conversation ends during a turn of it that never does, and
/// `leave` changes to another conversation, which must hear nothing of it.
fn hears_nothing_of_another(leave: impl Fn(&std::path::Path) -> Value) {
    let child = Folder::of("claude");
    child.script(0, &answers("OLD SECRET RESULT"));
    let folder = session("claude", &[&child]);
    folder.script(1, &turn());
    folder.script(
        2,
        &[
            want_user("p"),
            claude::replay("p"),
            json!({"file": "never"}),
        ],
    );
    folder.script(3, &turn());
    let mut pi = folder.start();
    let mut mcp = Mcp::of(&folder, &mut pi);
    // A saved conversation to come back to, then the one that has the agent.
    pi.prompt("first");
    pi.settled();
    let first = pi.file();
    pi.get(json!({"type": "new_session"}));
    pi.prompt("go");
    let id = id_in(&mcp.run("run_agent", task("explorer", "Look")).0);
    listed(&mut pi, |agents| are(agents, &["completed"]));
    pi.get(leave(&first));
    pi.prompt("again");
    pi.settled();
    // A result left over would be told as soon as that turn ends, before
    // anything else is answered.
    pi.get(json!({"type": "get_state"}));
    assert!(
        pi.messages("custom").is_empty(),
        "{:?}",
        pi.messages("custom")
    );
    let users = folder.received_users();
    assert_eq!(users.len(), 3, "{users:?}");
    assert!(!json!(users).to_string().contains("OLD SECRET RESULT"));
    // Nor can its agent ask for it, by its id or by what there is.
    let (said, failed) = mcp.run("wait_agent", json!({"id": id}));
    assert!(failed && said.ends_with("None was started."), "{said}");
}

#[test]
fn a_new_conversation_does_not_get_the_results_of_the_one_before() {
    hears_nothing_of_another(|_| json!({"type": "new_session"}));
}

#[test]
fn a_resumed_conversation_does_not_get_the_results_of_the_one_left() {
    hears_nothing_of_another(|first| json!({"type": "switch_session", "sessionPath": first}));
}
