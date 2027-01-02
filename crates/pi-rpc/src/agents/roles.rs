//! The roles `run_agent` starts: Pi's agent definitions, the same files with
//! the same precedence as Gentle Shell (gentle-pi `lib/agents-config.ts` and
//! `lib/agent-tool-overlay.ts`), and which program runs each.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use gentle_core::profiles::THINKING_LEVELS;
use serde_json::Value;

use super::profile::Profile;
use super::trust::without_bom;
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

    /// It has both.
    pub fn edits_and_writes(&self) -> bool {
        self.has(&["edit"]) && self.has(&["write"])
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

/// Whether `tools` are a list with some of an MCP server's: its program is
/// given the whole server.
pub(super) fn has_some_mcp(tools: &Tools) -> bool {
    tools.is_some() && has_mcp(tools)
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
    let mut found = definitions(places)?;
    let Some(definition) = found.remove(name) else {
        let of_each = found.iter();
        let names: Vec<_> = of_each
            .filter_map(|(name, one)| one.is_ok().then_some(&**name))
            .collect();
        let mut error = format!("There is no role {name:?}.");
        if names.is_empty() {
            error += " No role is defined here.";
        } else {
            error += &format!(" There are: {}.", names.join(", "));
        }
        for problem in found.values().filter_map(|one| one.as_ref().err()) {
            error += &format!(" {problem}.");
        }
        if places.project.is_none() {
            error += " The project's own roles aren't used: its folder isn't trusted.";
        }
        return Err(error);
    };
    let definition =
        definition.map_err(|why| format!("The role {name:?} can't be used: {why}."))?;
    let unusable = |why: &String| {
        format!("The agent wasn't started, because the user's profile can't be used: {why}.")
    };
    let profile = profile.as_ref().map_err(unusable)?;
    let by_profile = match &profile {
        Some(profile) => profile.of(name).map_err(|why| unusable(&why))?,
        None => None,
    };
    // Whatever its characters are: the session's provider isn't who it names.
    let of_ref = |model: &String| match model.trim().split_once('/') {
        Some((provider, id)) if !provider.is_empty() && !id.is_empty() => Choice {
            provider: Some(provider.into()),
            model: Some(id.into()),
        },
        _ => Choice {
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
    let agent = AGENTS.into_iter().find(|spec| spec.provider == provider);
    let (runner, model) = match (agent, chosen.model) {
        (Some(spec), model) => (Runner::Agent(spec), model),
        (None, Some(id)) => (Runner::GentleShell, Some(format!("{provider}/{id}"))),
        (None, None) => return Err(format!("Which model of {provider}? Give one in \"model\".")),
    };
    Ok(Role {
        name: name.into(),
        prompt: definition.prompt,
        tools: definition.tools,
        runner,
        model,
        effort: by_profile
            .and_then(|entry| entry.thinking.clone())
            .or(definition.effort),
    })
}

/// The roles there are, each with its description; or why none can start.
pub(super) fn list(places: &Places) -> Result<Vec<(String, String)>, String> {
    let roles = definitions(places)?.into_iter();
    let usable = roles.filter_map(|(name, role)| Some((name, role.ok()?.description)));
    Ok(usable.collect())
}

/// The definition that counts for each name, or what is wrong with it. An error
/// when no role can be trusted to be what the user made it.
fn definitions(places: &Places) -> Result<BTreeMap<String, Result<Definition, String>>, String> {
    let mut folders = vec![places.agent.join("agents"), places.agent.join("subagents")];
    if let Some(project) = &places.project {
        folders.push(project.join(".pi").join("agents"));
        folders.push(project.join(".pi").join("subagents"));
    }
    let overlay = overlay(places).map_err(|why| {
        format!("No role can start, as what the user gives or takes from them is unknown: {why}.")
    })?;
    let mut found = BTreeMap::new();
    for dir in &folders {
        let files = files_in(dir, "md").map_err(|why| format!("No role can start: {why}."))?;
        for file in files {
            // One that can't be read may be any role, narrower than an earlier
            // one.
            let text = read(&file).map_err(|why| format!("No role can start: {why}."))?;
            let Some(text) = text else { continue };
            let (name, definition) = parse(&text, &file, &overlay);
            let left_out = |why| format!("{} is left out: {why}", file.display());
            // A later folder's wins, also one that can't be used: whoever
            // wrote it doesn't want the earlier one.
            found.insert(name, definition.map_err(left_out));
        }
    }
    Ok(found)
}

/// The files of `dir` with the extension `kind`, in order; none when it isn't
/// there.
fn files_in(dir: &Path, kind: &str) -> Result<Vec<PathBuf>, String> {
    let unread = |error: std::io::Error| format!("{} can't be read: {error}", dir.display());
    let entries = match std::fs::read_dir(dir) {
        Err(error) if is_absent(dir, &error) => return Ok(Vec::new()),
        entries => entries.map_err(unread)?,
    };
    let files: std::io::Result<Vec<_>> = entries.map(|entry| Ok(entry?.path())).collect();
    let mut files = files.map_err(unread)?;
    files.retain(|file| {
        file.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(kind))
    });
    files.sort();
    Ok(files)
}

/// The text of `file`, without what Windows' editors begin one with; none when
/// it isn't there.
fn read(file: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(Some(without_bom(&text).into())),
        Err(error) if is_absent(file, &error) => Ok(None),
        Err(error) => Err(format!("{} can't be read: {error}", file.display())),
    }
}

/// Whether `error`, of opening `path`, says that nothing is there. A link to
/// nothing is something, also when it is one of its folders.
fn is_absent(path: &Path, error: &std::io::Error) -> bool {
    let missing = |error: &std::io::Error| error.kind() == ErrorKind::NotFound;
    if !missing(error) {
        return false;
    }
    for there in path.ancestors() {
        match std::fs::symlink_metadata(there) {
            Err(error) if missing(&error) => {}
            // The first there is: a folder without the rest, or not.
            Ok(_) => return there != path && there.is_dir(),
            Err(_) => return false,
        }
    }
    true
}

fn stem(file: &Path) -> String {
    file.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into()
}

/// The name of the definition `text`, and what it says.
fn parse(text: &str, file: &Path, overlay: &Overlay) -> (String, Result<Definition, String>) {
    let (fields, body) = frontmatter(text);
    let field = |key: &str| {
        let of_key = fields.iter().rev().find(|(name, _)| name == key);
        of_key.map(|(_, value)| value)
    };
    let line = |key: &str| match field(key) {
        Some(Field::Line(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    let name = line("name").unwrap_or_else(|| stem(file));
    let definition = || {
        let body = body.ok_or("the part between its --- isn't closed")?;
        if body.is_empty() {
            return Err("no instructions after the frontmatter".into());
        }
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
        let marked = text.lines().any(|line| line == LOCAL_TOOLS);
        let given = field("tools").map(tools_in);
        // Without any it would have all, which nobody wrote.
        let given = match given {
            Some(None) => return Err("its \"tools\" isn't a list of names".into()),
            Some(Some(names)) if names.is_empty() && !marked => {
                return Err("its \"tools\" is empty: take it out to give it all".into());
            }
            given => given.flatten().unwrap_or_default(),
        };
        Ok(Definition {
            tools: overlay.apply(&name, given, marked)?,
            description: line("description").unwrap_or_default(),
            prompt: body.into(),
            model: line("model"),
            effort,
        })
    };
    let definition = definition();
    (name, definition)
}

/// The names in `field`; none when it has something else.
fn tools_in(field: &Field) -> Option<Vec<String>> {
    let names: Vec<_> = match field {
        Field::List(items) => items.iter().map(|item| item.trim()).collect(),
        Field::Line(line) => line.split(',').map(str::trim).collect(),
    };
    let names = names.into_iter().filter(|name| !name.is_empty());
    let is_name = |name: &str| {
        let mut chars = name.chars();
        chars.all(|c| c.is_ascii_alphanumeric() || "_-.*".contains(c))
    };
    let names = names.map(|name| (name == NO_OTHER || is_name(name)).then(|| name.into()));
    names.collect()
}

enum Field {
    Line(String),
    List(Vec<String>),
}

/// The part of YAML these files use (`key: value`, `key: [a, b]`, and `key:`
/// with `- item` lines), and what comes after it: nothing when it begins and
/// doesn't end.
fn frontmatter(text: &str) -> (Vec<(String, Field)>, Option<&str>) {
    let Some(rest) = text.trim_start().strip_prefix("---") else {
        return (Vec::new(), Some(text.trim()));
    };
    let closed = rest.split_once("\n---");
    // Its name still says which role it is.
    let (head, body) = closed.map_or((rest, None), |(head, body)| (head, Some(body)));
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
    (fields, body.map(str::trim))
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

fn overlay(places: &Places) -> Result<Overlay, String> {
    let mut files = files_in(&places.config.join("agent-overlays.d"), "json")?;
    files.push(places.config.join("tools.json"));
    if let Some(project) = &places.project {
        files.push(project.join(".pi").join("gentle-ai").join("tools.json"));
    }
    let mut says: Vec<(String, String, bool)> = Vec::new();
    for file in files {
        let Some(text) = read(&file)? else { continue };
        let damaged = || format!("{} is damaged", file.display());
        let roles: Value = serde_json::from_str(&text).map_err(|_| damaged())?;
        for (role, change) in roles.as_object().ok_or_else(damaged)? {
            let change = change.as_object().ok_or_else(damaged)?;
            for (key, given) in [("add", true), ("remove", false)] {
                let Some(tools) = change.get(key) else {
                    continue;
                };
                for tool in tools.as_array().ok_or_else(damaged)? {
                    let tool = tool.as_str().ok_or_else(damaged)?;
                    says.retain(|(of, name, _)| of != role || name != tool);
                    says.push((role.clone(), tool.into(), given));
                }
            }
        }
    }
    Ok(Overlay(says))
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
