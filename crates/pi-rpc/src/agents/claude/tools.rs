//! Claude's tools under Pi's names, arguments and results.

use serde_json::{Map, Value, json};

use super::peers::sent;
use crate::agents::mcp;
use crate::agents::subagents::role;
use crate::agents::tools::{Hunk, diff, gentle, gentle_args, text, todo_details};

/// The name in Gentle's server of claude's tool `tool`, when it is there.
fn of_gentle(tool: &str) -> Option<&str> {
    let tool = tool.strip_prefix("mcp__")?.strip_prefix(mcp::NAME)?;
    let tool = tool.strip_prefix("__")?;
    gentle(tool).map(|_| tool)
}

/// Whether `tool` is one of Gentle's. Only true of a session that has our
/// server, where no other can take its name: `--strict-mcp-config` leaves out
/// the project's.
pub(super) fn is_gentles(tool: &str) -> bool {
    of_gentle(tool).is_some()
}

/// Claude's own tools for the ones a role has, by Pi's names, as `--tools`
/// takes them. The others Pi has are no tool of claude's.
pub(super) fn built_in(tools: &[String]) -> String {
    let mut names = Vec::new();
    for tool in tools {
        let name = match tool.as_str() {
            "bash" | "bash_background" => "Bash",
            "read" => "Read",
            "write" => "Write",
            "edit" => "Edit",
            "grep" => "Grep",
            "find" | "ls" => "Glob",
            "web_search" => "WebSearch",
            "fetch_content" | "get_search_content" => "WebFetch",
            "todo" => "TodoWrite",
            _ => continue,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.join(",")
}

/// Pi's name for claude's tool `name`; an MCP tool loses its server's prefix.
pub(super) fn name(name: &str) -> &str {
    if let Some(shown) = of_gentle(name).and_then(gentle) {
        return shown;
    }
    match name {
        "Bash" => "bash",
        "Read" => "read",
        "Write" => "write",
        "Edit" | "MultiEdit" => "edit",
        "Grep" => "grep",
        "Glob" => "find",
        "LS" => "ls",
        "WebSearch" => "web_search",
        "WebFetch" => "fetch_content",
        "TodoWrite" => "todo",
        "Agent" | "Task" => "subagent_run",
        "AskUserQuestion" => "ask_user_question",
        _ => match name.strip_prefix("mcp__") {
            Some(tool) => tool.split_once("__").map_or(tool, |(_, tool)| tool),
            None => name,
        },
    }
}

/// `input` of claude's tool `tool` as Pi's arguments.
pub(super) fn args(tool: &str, input: &Value) -> Value {
    if let Some(tool) = of_gentle(tool) {
        return gentle_args(tool, input);
    }
    let edit = |edit: &Value| json!({"oldText": edit["old_string"], "newText": edit["new_string"]});
    match tool {
        "Edit" => json!({"path": input["file_path"], "edits": [edit(input)]}),
        "MultiEdit" => {
            let edits = input["edits"].as_array().into_iter().flatten();
            json!({"path": input["file_path"], "edits": edits.map(edit).collect::<Vec<_>>()})
        }
        "Read" | "Write" => {
            let fields = input.as_object().into_iter().flatten();
            let renamed = fields.map(|(key, value)| {
                let key = if key == "file_path" { "path" } else { key };
                (key.to_string(), value.clone())
            });
            Value::Object(renamed.collect::<Map<_, _>>())
        }
        "Agent" | "Task" => {
            json!({"agent": agent(input), "prompt": input["prompt"], "label": input["description"]})
        }
        "TodoWrite" => json!({"action": "update"}),
        _ => input.clone(),
    }
}

/// The agent a call of `Agent` starts, as Gentle Shell calls it.
fn agent(input: &Value) -> &str {
    role(input["subagent_type"].as_str(), input["prompt"].as_str())
}

/// What Pi's card of `tool` reads in a result's `details`, but a subagent's.
pub(super) fn details(tool: &str, input: &Value, result: &Value) -> Value {
    match tool {
        "Edit" | "MultiEdit" => {
            let Some(patch) = result["structuredPatch"].as_array() else {
                return json!({});
            };
            let hunks: Vec<_> = patch
                .iter()
                .map(|hunk| Hunk {
                    old_start: hunk["oldStart"].as_u64().unwrap_or_default(),
                    new_start: hunk["newStart"].as_u64().unwrap_or_default(),
                    lines: (hunk["lines"].as_array().into_iter().flatten())
                        .filter_map(Value::as_str)
                        .collect(),
                })
                .collect();
            json!({"diff": diff(&hunks)})
        }
        "TodoWrite" => {
            let todos = input["todos"].as_array().into_iter().flatten();
            let tasks = todos
                .map(|todo| {
                    let status = match todo["status"].as_str() {
                        Some("completed") => "done",
                        Some(status) => status,
                        None => "pending",
                    };
                    json!({"title": todo["content"], "status": status})
                })
                .collect();
            todo_details(tasks)
        }
        "SendMessage" => sent(input, result).unwrap_or_else(|| json!({})),
        _ => json!({}),
    }
}

/// A result's content in Pi's blocks. `content` is what the model reads and
/// `result` what claude keeps for its own screen.
pub(super) fn content(tool: &str, content: &Value, result: &Value) -> Value {
    match tool {
        // Without the line numbers claude puts for the model.
        "Read" if result["type"] == "text" => {
            if let Some(file) = result["file"]["content"].as_str() {
                return text(file);
            }
        }
        // Without the frame claude puts around it for the model.
        "Agent" | "Task" => {
            if result["status"] == "async_launched" {
                return text("Started in the background.");
            }
            if result["content"].is_array() {
                return blocks(&result["content"]);
            }
        }
        _ => {}
    }
    blocks(content)
}

fn blocks(content: &Value) -> Value {
    if let Some(content) = content.as_str() {
        return text(content);
    }
    let blocks = content.as_array().into_iter().flatten();
    blocks
        .filter_map(|block| match block["type"].as_str()? {
            "text" => Some(json!({"type": "text", "text": block["text"]})),
            "image" => Some(json!({"type": "image", "data": block["source"]["data"],
                "mimeType": block["source"]["media_type"]})),
            // What a search of tools found.
            "tool_reference" => Some(json!({"type": "text", "text": block["tool_name"]})),
            _ => None,
        })
        .collect()
}

/// The text in Pi's blocks.
pub(super) fn plain(blocks: &Value) -> String {
    let texts = blocks.as_array().into_iter().flatten();
    let texts: Vec<_> = texts.filter_map(|block| block["text"].as_str()).collect();
    texts.join("\n")
}
