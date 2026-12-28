//! The roles `run_agent` starts: Pi's agent definitions, the same files with
//! the same precedence as Gentle Shell (gentle-pi `lib/agents-config.ts` and
//! `lib/agent-tool-overlay.ts`), and which program runs each.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use gentle_core::profiles::{THINKING_LEVELS, parse_model_ref};
use serde_json::Value;

use super::profile::Profile;
use super::{AGENTS, Spec};

/// Pi's rule against every tool, before the ones a definition gives.
const NO_OTHER: &str = "\"*\": false";
/// Marks a definition whose tools the user took away here: with none left it
/// has none, not all.
const LOCAL_TOOLS: &str = "# gentle-shell: local tools";

/// Pi's names of the tools a role has; none: all of them.
pub(super) type Tools = Option<Vec<String>>;

/// The program that runs a role.
#[derive(Clone, Copy)]
pub(super) enum Runner {
    /// The user's own agent, through a translator.
    Agent(&'static Spec),
    /// Gentle Shell, whose models have their provider before (`openai/x`).
    GentleShell,
}

/// A role with everything decided to start it.
pub(super) struct Role {
    pub name: String,
    pub prompt: String,
    pub tools: Tools,
    pub runner: Runner,
    /// The runner's own when none.
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Role {
    /// It has a tool to change files with.
    pub fn writes(&self) -> bool {
        self.has(&["edit", "write"])
    }

    pub fn runs_commands(&self) -> bool {
        self.has(&["bash", "bash_background"])
    }

    fn has(&self, any: &[&str]) -> bool {
        let names = self.tools.as_ref();
        names.is_none_or(|names| names.iter().any(|name| any.contains(&&**name)))
    }
}

/// Whether `tools` give an MCP server's.
pub(super) fn has_mcp(tools: &Tools) -> bool {
    let is_mcp =
        |name: &String| name == "mcp" || ["mcp__", "mem_"].iter().any(|p| name.starts_with(p));
    tools.as_ref().is_none_or(|names| names.iter().any(is_mcp))
}

/// A model as a profile names it, and the provider that serves it.
#[derive(Clone, Default)]
pub(super) struct Choice {
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// Where the definitions are.
pub(super) struct Places {
    /// Gentle Shell's agent folder and its configuration's.
    pub agent: PathBuf,
    pub config: PathBuf,
    /// The project, when the user trusts it: its definitions say what an
    /// agent may do.
    pub project: Option<PathBuf>,
}

struct Definition {
    name: String,
    description: String,
    prompt: String,
    tools: Tools,
    model: Option<String>,
    effort: Option<String>,
}

/// Decides everything about the role `name`: who runs it, with which model
/// and effort, and its definition. First what the caller asks (`asked`), then
/// what the user's `profile` says of the role, its definition, and what the
/// session itself runs on (`session`).
pub(super) fn resolve(
    name: &str,
    asked: Choice,
    session: Choice,
    profile: &Result<Option<Profile>, String>,
    places: &Places,
) -> Result<Role, String> {
    let (definitions, problems) = definitions(places);
    let names: Vec<_> = definitions.iter().map(|d| d.name.clone()).collect();
    let Some(definition) = definitions.into_iter().find(|d| d.name == name) else {
        let mut error = format!("There is no role {name:?}.");
        if names.is_empty() {
            error += " No role is defined here.";
        } else {
            error += &format!(" There are: {}.", names.join(", "));
        }
        for problem in problems {
            error += &format!(" {problem}.");
        }
        if places.project.is_none() {
            error += " The project's own roles aren't used: its folder isn't trusted.";
        }
        return Err(error);
    };
    let unusable = |why: &String| {
        format!("The agent wasn't started, because the user's profile can't be used: {why}.")
    };
    let profile = profile.as_ref().map_err(unusable)?;
    let by_profile = match &profile {
        Some(profile) => profile.of(name).map_err(|why| unusable(&why))?,
        None => None,
    };
    let of_ref = |model: &String| match parse_model_ref(model) {
        Some((provider, id)) => Choice {
            provider: Some(provider),
            model: Some(id),
        },
        None => Choice {
            provider: None,
            model: Some(model.clone()),
        },
    };
    let by_profile_model = by_profile.and_then(|entry| entry.model.as_ref());
    let mut own = by_profile_model
        .into_iter()
        .chain(&definition.model)
        .map(of_ref);
    let mut chosen = match (&asked.provider, &asked.model) {
        (Some(_), Some(_)) => asked,
        (None, Some(model)) => of_ref(model),
        // Its own model still, when it is one of that provider.
        (Some(_), None) => own
            .find(|own| own.provider == asked.provider)
            .unwrap_or(asked),
        (None, None) => own.next().unwrap_or(session.clone()),
    };
    // A model alone is of whoever serves the session's.
    let Some(provider) = chosen.provider.take().or(session.provider) else {
        return Err(format!(
            "The role {name:?} has no model here. Give one in \"model\", as provider/id."
        ));
    };
    let agent = AGENTS.into_iter().find(|spec| spec.profile == provider);
    let (runner, model) = match (agent, chosen.model) {
        (Some(spec), model) => (Runner::Agent(spec), model),
        (None, Some(id)) => (Runner::GentleShell, Some(format!("{provider}/{id}"))),
        (None, None) => return Err(format!("Which model of {provider}? Give one in \"model\".")),
    };
    Ok(Role {
        name: definition.name,
        prompt: definition.prompt,
        tools: definition.tools,
        runner,
        model,
        effort: by_profile
            .and_then(|entry| entry.thinking.clone())
            .or(definition.effort),
    })
}

/// The roles there are, each with its description.
pub(super) fn list(places: &Places) -> Vec<(String, String)> {
    let roles = definitions(places).0.into_iter();
    roles.map(|role| (role.name, role.description)).collect()
}

/// Every definition by name, and what is wrong with the files that have none.
fn definitions(places: &Places) -> (Vec<Definition>, Vec<String>) {
    let mut folders = vec![places.agent.join("agents"), places.agent.join("subagents")];
    if let Some(project) = &places.project {
        folders.push(project.join(".pi").join("agents"));
        folders.push(project.join(".pi").join("subagents"));
    }
    let overlay = overlay(places);
    let (mut found, mut problems) = (BTreeMap::new(), Vec::new());
    for file in folders.iter().flat_map(|dir| files_in(dir, "md")) {
        let read = std::fs::read_to_string(&file).map_err(|error| error.to_string());
        match read.and_then(|text| parse(&text, &file, &overlay)) {
            // A later folder's wins.
            Ok(definition) => {
                found.insert(definition.name.clone(), definition);
            }
            Err(error) => problems.push(format!("{} is left out: {error}", file.display())),
        }
    }
    (found.into_values().collect(), problems)
}

/// The files of `dir` with the extension `kind`, in order.
fn files_in(dir: &Path, kind: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let files = entries.map(|entry| entry.path());
    let is_one = |file: &PathBuf| {
        file.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(kind))
    };
    let mut files: Vec<_> = files.filter(is_one).collect();
    files.sort();
    files
}

fn parse(text: &str, file: &Path, overlay: &Overlay) -> Result<Definition, String> {
    let (fields, body) = frontmatter(text);
    let field = |key: &str| {
        let of_key = fields.iter().rev().find(|(name, _)| name == key);
        of_key.map(|(_, value)| value)
    };
    let line = |key: &str| match field(key) {
        Some(Field::Line(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    if body.is_empty() {
        return Err("no instructions after the frontmatter".into());
    }
    let stem = || {
        file.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into()
    };
    let name = line("name").unwrap_or_else(stem);
    let effort = line("thinking")
        .or(line("effort"))
        .or(line("thinking_level"));
    let effort = effort.map(|effort| effort.to_lowercase());
    if let Some(effort) = effort
        .as_ref()
        .filter(|e| !THINKING_LEVELS.contains(&&***e))
    {
        return Err(format!("{effort:?} isn't an effort"));
    }
    let given: Vec<String> = match field("tools") {
        Some(Field::List(items)) => items.clone(),
        Some(Field::Line(line)) => line.split(',').map(|item| item.trim().into()).collect(),
        None => Vec::new(),
    };
    let given = given.into_iter().filter(|tool| !tool.is_empty()).collect();
    let marked = text.lines().any(|line| line == LOCAL_TOOLS);
    Ok(Definition {
        tools: overlay.apply(&name, given, marked)?,
        description: line("description").unwrap_or_default(),
        prompt: body.into(),
        model: line("model"),
        effort,
        name,
    })
}

enum Field {
    Line(String),
    List(Vec<String>),
}

/// The part of YAML these files use (`key: value`, `key: [a, b]`, and `key:`
/// with `- item` lines), and what comes after it.
fn frontmatter(text: &str) -> (Vec<(String, Field)>, &str) {
    let rest = text.strip_prefix("---\n").or(text.strip_prefix("---\r\n"));
    let Some((head, body)) = rest.and_then(|rest| rest.split_once("\n---")) else {
        return (Vec::new(), text.trim());
    };
    let mut fields: Vec<(String, Field)> = Vec::new();
    for line in head.lines() {
        let item = line.trim_start().strip_prefix("- ");
        if let (Some(item), Some((_, Field::List(items)))) = (item, fields.last_mut()) {
            items.push(unquoted(item));
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let is_key = |c: char| c.is_ascii_alphanumeric() || "_-".contains(c);
        if key.is_empty() || !key.chars().all(is_key) {
            continue;
        }
        let value = value.trim();
        let listed = value.strip_prefix('[').and_then(|v| v.strip_suffix(']'));
        let field = match listed {
            Some(items) => Field::List(items.split(',').map(unquoted).collect()),
            None if value.is_empty() => Field::List(Vec::new()),
            None => Field::Line(unquoted(value)),
        };
        fields.push((key.into(), field));
    }
    (fields, body.trim())
}

fn unquoted(value: &str) -> String {
    let value = value.trim();
    let inside = ['"', '\'']
        .into_iter()
        .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote));
    inside.unwrap_or(value).into()
}

/// The tools the user, or a project, adds to a role or takes from it: the
/// last word for each.
struct Overlay(Vec<(String, String, bool)>);

fn overlay(places: &Places) -> Overlay {
    let mut files = files_in(&places.config.join("agent-overlays.d"), "json");
    files.push(places.config.join("tools.json"));
    if let Some(project) = &places.project {
        files.push(project.join(".pi").join("gentle-ai").join("tools.json"));
    }
    let mut says: Vec<(String, String, bool)> = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let roles: Value = serde_json::from_str(&text).unwrap_or_default();
        for (role, change) in roles.as_object().into_iter().flatten() {
            for (key, given) in [("add", true), ("remove", false)] {
                let tools = change[key].as_array().into_iter().flatten();
                for tool in tools.filter_map(Value::as_str) {
                    says.retain(|(of, name, _)| of != role || name != tool);
                    says.push((role.clone(), tool.into(), given));
                }
            }
        }
    }
    Overlay(says)
}

impl Overlay {
    /// The tools of `role`, whose definition gives `tools`; `marked` when none
    /// there means none. An error when some are taken from one that has all:
    /// which ones all are, only its program knows.
    fn apply(&self, role: &str, mut tools: Vec<String>, marked: bool) -> Result<Tools, String> {
        let all = tools.is_empty() && !marked;
        for (_, tool, given) in self.0.iter().filter(|(of, ..)| of == role) {
            if !*given {
                tools.retain(|name| name != tool);
            } else if !tools.contains(tool) {
                tools.push(tool.clone());
            }
        }
        if all && tools.is_empty() {
            let of_role = self.0.iter().filter(|(of, ..)| of == role);
            let taken: Vec<_> = of_role.map(|(_, tool, _)| &**tool).collect();
            if taken.is_empty() {
                return Ok(None);
            }
            return Err(format!(
                "the user takes {} from it, and it doesn't list its tools: list them in \"tools\"",
                taken.join(", ")
            ));
        }
        tools.retain(|name| name != NO_OTHER);
        Ok(Some(tools))
    }
}
