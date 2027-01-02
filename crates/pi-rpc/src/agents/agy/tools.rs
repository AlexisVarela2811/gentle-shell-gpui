//! agy's tools under Pi's names, arguments and results.

use serde_json::{Value, json};

use crate::agents::subagents::role;
use crate::agents::tools::{self, ENGRAM, Hunk, diff, gentle, gentle_args, text, todo_details};

/// The lines around a change that a diff shows, as Pi's does.
const AROUND: usize = 4;

/// What agy can call [`ENGRAM`], seen in 1.6.5: the harness's plugin that has
/// it, and its name there.
pub(super) const PLUGINS_ENGRAM: &str = "gentle-ai-engram_engram";

/// The tool of the MCP server `server` that `call` calls, if it does.
fn of_server<'a>(call: &'a Value, server: &str) -> Option<&'a str> {
    let (tool, input) = (call["name"].as_str()?, &call["rawInput"]);
    if tool == "call_mcp_tool" {
        let tool = input["ToolName"].as_str();
        return tool.filter(|_| input["ServerName"] == server);
    }
    let tool = tool.strip_prefix("mcp_")?.strip_prefix(server)?;
    tool.strip_prefix('_')
}

/// The tool of Gentle's that `call` calls, if it does. `server` is the name
/// our server has in this session, when it has one.
fn of_gentle<'a>(call: &'a Value, server: Option<&str>) -> Option<&'a str> {
    of_server(call, server?).filter(|tool| gentle(tool).is_some())
}

/// Whether `call` is of a tool of some MCP server.
pub(super) fn is_of_a_server(call: &Value) -> bool {
    let tool = call["name"].as_str().unwrap_or_default();
    tool == "call_mcp_tool" || tool.starts_with("mcp_")
}

/// The tool of the user's memory that `call` calls, if it does. Only by the
/// whole name of its server: one like it is someone else's.
pub(super) fn of_engram(call: &Value) -> Option<&str> {
    let mut servers = [ENGRAM, PLUGINS_ENGRAM].into_iter();
    servers.find_map(|server| of_server(call, server))
}

/// Whether it is one of those that need no permission.
pub(super) fn is_memory(call: &Value) -> bool {
    let input = &call["rawInput"];
    let args = match call["name"].as_str() {
        Some("call_mcp_tool") => &input["Arguments"],
        _ => input,
    };
    of_engram(call).is_some_and(|tool| tools::is_memory(tool, args))
}

pub(super) fn is_gentles(call: &Value, server: Option<&str>) -> bool {
    of_gentle(call, server).is_some()
}

/// Pi's name and arguments for the tool call `call`. agy names it; one we
/// don't know goes by its kind. `servers` are the MCP servers' names, which
/// agy puts before their tools', and `ours` the one of Gentle's.
pub(super) fn call<'a>(
    call: &'a Value,
    servers: &[String],
    ours: Option<&str>,
) -> (&'a str, Value) {
    let tool = call["name"].as_str().unwrap_or_default();
    let input = &call["rawInput"];
    let path = &input["Path"];
    if let Some(name) = of_gentle(call, ours)
        && let Some(shown) = gentle(name)
    {
        let input = match tool {
            "call_mcp_tool" => input["Arguments"].clone(),
            _ => without_summary(input),
        };
        return (shown, gentle_args(name, &input));
    }
    match tool {
        "read_file" => {
            let mut args = json!({"path": path});
            let line = |key: &str| input[key].as_u64();
            let first = line("StartLine").unwrap_or(1);
            if first > 1 {
                args["offset"] = json!(first);
            }
            if let Some(last) = line("EndLine") {
                args["limit"] = json!((last + 1).saturating_sub(first));
            }
            ("read", args)
        }
        "write_file" => ("write", json!({"path": path, "content": input["Content"]})),
        "edit_file" => {
            let edit = json!({"oldText": input["Target"], "newText": input["Replacement"]});
            ("edit", json!({"path": path, "edits": [edit]}))
        }
        "run_command" => {
            let mut args = json!({"command": input["CommandLine"]});
            if input["toolSummary"].is_string() {
                args["description"] = input["toolSummary"].clone();
            }
            ("bash", args)
        }
        "search_web" => ("web_search", json!({"query": input["query"]})),
        "update_steps" => ("todo", json!({"action": "update"})),
        "invoke_subagent" => (
            "subagent_run",
            json!({"agent": role(input["TypeName"].as_str(), input["Prompt"].as_str()), "prompt": input["Prompt"], "label": input["Role"]}),
        ),
        "ask_question" => {
            let questions = input["questions"].as_array().into_iter().flatten();
            let questions = questions.map(|question| {
                let options = question["options"].as_array().into_iter().flatten();
                let options: Vec<_> = options.map(|label| json!({"label": label})).collect();
                json!({"question": question["question"],
                    "multiSelect": question["is_multi_select"], "options": options})
            });
            let questions: Vec<_> = questions.collect();
            ("ask_user_question", json!({"questions": questions}))
        }
        "call_mcp_tool" => {
            let name = input["ToolName"].as_str().unwrap_or(tool);
            (name, input["Arguments"].clone())
        }
        _ => other(tool, call, servers),
    }
}

fn other<'a>(tool: &'a str, call: &'a Value, servers: &[String]) -> (&'a str, Value) {
    let path = &call["locations"][0]["path"];
    match call["kind"].as_str() {
        Some("read") if path.is_string() => return ("read", json!({"path": path})),
        Some("edit") if path.is_string() => return ("edit", json!({"path": path})),
        Some("execute") => return ("bash", json!({"command": call["title"]})),
        _ => {}
    }
    let args = without_summary(&call["rawInput"]);
    let of_server = |server: &String| {
        let tool = tool.strip_prefix("mcp_")?;
        tool.strip_prefix(server.as_str())?.strip_prefix('_')
    };
    (servers.iter().find_map(of_server).unwrap_or(tool), args)
}

fn without_summary(input: &Value) -> Value {
    let mut args = input.clone();
    if let Some(args) = args.as_object_mut() {
        // Not the tool's: what agy says about the call.
        args.shift_remove("toolSummary");
    }
    args
}

/// Whether the call that ended as `end` failed.
pub(super) fn failed(end: &Value) -> bool {
    let exit = end["rawOutput"]["exit_code"].as_i64();
    end["status"] == "failed" || exit.is_some_and(|code| code != 0)
}

/// The result of the call that ended as `end`, in Pi's blocks.
pub(super) fn content(end: &Value) -> Value {
    let blocks = end["content"].as_array().into_iter().flatten();
    let texts = blocks.filter_map(|block| block["content"]["text"].as_str());
    let texts: Vec<_> = texts.map(output).collect();
    text(&texts.join("\n"))
}

/// A command's output without the frame agy puts around it for the model.
fn output(text: &str) -> String {
    let framed = text.starts_with("Created At: ") || text.starts_with("Command exited with code ");
    let output = text.split_once("\n\nCommand output:\n");
    match output.filter(|_| framed) {
        Some((_, output)) => output.replace("\r\n", "\n"),
        None => text.into(),
    }
}

/// What Pi's card of `name` reads in a result's `details`, but a subagent's.
/// `input` is what agy called the tool with.
pub(super) fn details(name: &str, input: &Value, end: &Value) -> Value {
    match name {
        "edit" => {
            let blocks = end["content"].as_array().into_iter().flatten();
            let mut diffs = blocks.filter(|block| block["type"] == "diff");
            match diffs.next() {
                Some(change) => {
                    let text = |key: &str| change[key].as_str().unwrap_or_default();
                    json!({"diff": changes(text("oldText"), text("newText"))})
                }
                None => json!({}),
            }
        }
        "todo" => {
            let steps = input["steps"].as_array().into_iter().flatten();
            let steps = steps.map(|s| json!({"title": s["title"], "status": s["status"]}));
            todo_details(steps.collect())
        }
        _ => json!({}),
    }
}

/// The diff between two versions of a file, which agy gives whole: from the
/// first line that changed to the last one.
fn changes(old: &str, new: &str) -> String {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let same = |(a, b): &(&&str, &&str)| a == b;
    let start = old.iter().zip(&new).take_while(same).count();
    let ends = old[start..].iter().rev().zip(new[start..].iter().rev());
    let after = ends.take_while(same).count();
    let (old_end, new_end) = (old.len() - after, new.len() - after);
    if start == old_end && start == new_end {
        return String::new();
    }
    let from = start.saturating_sub(AROUND);
    let to = old.len().min(old_end + AROUND);
    let signed = |sign: char, lines: &[&str]| -> Vec<String> {
        lines.iter().map(|line| format!("{sign}{line}")).collect()
    };
    let lines = [
        signed(' ', &old[from..start]),
        signed('-', &old[start..old_end]),
        signed('+', &new[start..new_end]),
        signed(' ', &old[old_end..to]),
    ]
    .concat();
    diff(&[Hunk {
        old_start: from as u64 + 1,
        new_start: from as u64 + 1,
        lines: lines.iter().map(String::as_str).collect(),
    }])
}
