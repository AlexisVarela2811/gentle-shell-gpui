//! Builds what the clients read (`out`) from the base gentle-ai generated,
//! which is only read, with our overlay on it.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use gentle_core::harness::{OverlayError, replace_blocks};
use serde_json::{Value, json};

/// The blocks the instructions of both clients must have.
const BLOCKS: [&str; 4] = [
    "persona",
    "engram-protocol",
    "orchestrator",
    "agent-routing",
];

/// gentle-ai's own limit for one Antigravity rule file.
const RULE_BYTES: usize = 24_000;

/// How the commands of Gentle Momentum's hooks end. Before it goes gentle-ai,
/// by its name or by its path.
const MOMENTUM: &str = " momentum hook --agent claude-code";

/// The settings of a role, beside `settings.json`. Versions from before may not
/// have it.
pub const ROLE_SETTINGS: &str = "role-settings.json";

/// What Claude is told last. gentle-ai writes its instructions for a Claude
/// alone: they delegate to subagents of its own, by a table of Claude's models.
/// They don't know `run_agent`, or the model the user chose for each role.
const DELEGATION: &str = "\
## Delegation by the user's profile

`run_agent`, a tool of the MCP server `gentle`, runs a role with the provider and the model that \
the user chose for it. Its description lists the roles, each with its model in parentheses. For \
these three workers, when their role has a model there, use `run_agent` instead of the native \
Agent/Task mechanism and the table of worker assignments above, which don't know that choice. \
Leave its `provider` and `model` out, which replace it, unless the user asks for that model:

- `odd-explorer`: the role `gentle-ai-explore`.
- `odd-worker`: the role `gentle-ai-worker`.
- `odd-verify`: the role `gentle-ai-verify`.

When you use the native mechanism for `odd-explorer`, start the agent `Explore`: the app names each \
subagent by what it does.

The rest stays as said above: when to delegate, and who does any other task. If `run_agent` isn't \
there or fails, use the native mechanism and say so. One that failed may have changed files: look \
at what it did first, and delegate only what is left. What the user denied isn't left to do: \
don't try it again, yourself or with another agent, and say that it wasn't done.
";

/// The plugin of Engram, beside them, when the base has it.
pub const ENGRAM_FOLDER: &str = "engram";

/// Builds `out` from `base`. Both are absolute, real paths, and `out` is where
/// the clients will read it: its files name that path. The hooks run
/// `gentle_ai`, but Momentum's run `generator`, the one that wrote `base`:
/// another may not know them. A session uses `engram` when
/// `base` has no plugin of Engram's. `overlay` holds block names and the bodies
/// that replace them.
pub fn build(
    base: &Path,
    out: &Path,
    gentle_ai: &Path,
    generator: &Path,
    engram: &Path,
    overlay: &[(&str, &str)],
) -> Result<()> {
    claude(
        base,
        &out.join("claude"),
        gentle_ai,
        generator,
        engram,
        overlay,
    )?;
    antigravity(base, &out.join("gemini"), overlay)
}

/// Adds `skills`, the name and the folder of each, to both clients. There the
/// folder has the skill's name, by which they and the user know it.
pub fn add_skills(skills: &[(&str, PathBuf)], out: &Path) -> Result<()> {
    for home in [
        out.join("claude").join("plugin"),
        out.join("gemini").join("config"),
    ] {
        for (name, folder) in skills {
            copy_tree(folder, &home.join("skills").join(name), &[])?;
        }
    }
    Ok(())
}

fn claude(
    base: &Path,
    out: &Path,
    gentle_ai: &Path,
    generator: &Path,
    engram: &Path,
    overlay: &[(&str, &str)],
) -> Result<()> {
    let home = base.join(".claude");
    let plugin = out.join("plugin");
    let mut moves = moved(base, &[".claude", "skills"], &plugin.join("skills"));
    // Only some versions of gentle-ai have it.
    let name = "orchestrator-verification.md";
    let folder = [".claude", "gentle-ai", "orchestrator"];
    let verification = folder.iter().fold(base.to_owned(), |dir, p| dir.join(p));
    let verification = verification.join(name);
    if verification.is_file() {
        let to = out.join(name);
        moves.extend(moved(base, &[&folder[..], &[name]].concat(), &to));
        copy(&verification, &to, &moves)?;
    }
    copy_tree(&home.join("skills"), &plugin.join("skills"), &moves)?;
    copy_tree(&home.join("agents"), &plugin.join("agents"), &moves)?;
    write_json(
        &plugin.join(".claude-plugin").join("plugin.json"),
        &json!({
            "name": "gentle-ai",
            "description": "Gentle AI's skills and agents, contained in Gentle Shell.",
        }),
    )?;

    let engrams = engram_plugin(base);
    // gentle-ai gives Claude a short protocol of Engram: the plugin has the
    // rest. Without it, the one gentle-ai gives Antigravity is whole.
    let guidance = [".gemini", "config", "gentle-ai", "guidance.md"];
    let guidance = guidance.iter().fold(base.to_owned(), |dir, p| dir.join(p));
    let guidance = std::fs::read_to_string(guidance).unwrap_or_default();
    let whole = guidance
        .split_once("<!-- gentle-ai:engram-protocol -->\n")
        .and_then(|(_, rest)| rest.split_once("<!-- /gentle-ai:engram-protocol -->"))
        .filter(|_| engrams.is_none())
        .map(|(body, _)| ("engram-protocol", body));
    let prompt = replace_blocks(&read(&home.join("CLAUDE.md"))?, whole.as_slice())
        .and_then(|prompt| replace_blocks(&prompt, overlay))
        .map_err(|error| anyhow!("Claude: {error}"))?;
    // The persona block leaves the tone to the active output style. That one
    // is a setting of the user's, so its text goes with the instructions.
    // gentle-ai only writes the one of the persona it was given.
    let settings = json(&home.join("settings.json"))?;
    let style = settings["outputStyle"].as_str().unwrap_or("Gentleman");
    let style = format!("{}.md", style.to_lowercase());
    let style = read(&home.join("output-styles").join(style))?;
    let style = style
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .map_or(style.as_str(), |(_, body)| body);
    let prompt = format!("{}\n\n{}\n\n{DELEGATION}", prompt.trim_end(), style.trim());
    write(&out.join("prompt.md"), &fix(prompt, &moves))?;

    let path = base.join(".claude.json");
    let servers = json(&path)?
        .get("mcpServers")
        .cloned()
        .with_context(|| format!("{} has no mcpServers.", path.display()))?;
    write_json(&out.join("mcp.json"), &json!({ "mcpServers": servers }))?;

    let path = home.join("settings.json");
    let mut hooks = settings
        .get("hooks")
        .cloned()
        .with_context(|| format!("{} has no hooks.", path.display()))?;
    // For the agents that `run_agent` starts: Momentum is for who has the
    // whole request, and a session of Engram for who talks with the user.
    let mut role = hooks.clone();
    drop_hooks(&mut role, MOMENTUM);
    run_hooks_with(&mut role, gentle_ai, generator, cfg!(windows));
    drop_empty(&mut role);
    run_hooks_with(&mut hooks, gentle_ai, generator, cfg!(windows));
    match engrams {
        Some(plugin) => copy_tree(&plugin, &out.join(ENGRAM_FOLDER), &[])?,
        None => add_session(&mut hooks, engram),
    }
    for (name, hooks) in [(ROLE_SETTINGS, role), ("settings.json", hooks)] {
        // Also here, because a project's own settings win over the environment
        // it starts with, and these win over them.
        let env = json!({"CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1"});
        let mut kept = json!({ "env": env, "hooks": hooks });
        // What Claude never does, in any mode. The client starts without the
        // user's settings, which hold these rules in a terminal. The mode and
        // what is allowed without asking are the session's.
        if let Some(deny) = settings.pointer("/permissions/deny") {
            kept["permissions"] = json!({ "deny": deny });
        }
        write_json(&out.join(name), &kept)?;
    }
    Ok(())
}

/// The Engram that `mcp`, the file with Claude's servers, runs.
pub fn engram_of(mcp: &Path) -> Option<PathBuf> {
    let servers = json(mcp).ok()?;
    let engram = servers["mcpServers"]["engram"]["command"].as_str()?;
    Some(engram.into())
}

/// Engram's plugin in `base`, when its setup left it whole: Claude lists it
/// last.
fn engram_plugin(base: &Path) -> Option<PathBuf> {
    let plugins = base.join(".claude").join("plugins");
    let list = json(&plugins.join("installed_plugins.json")).ok()?;
    let mut listed = list["plugins"].as_object()?.iter();
    let (_, installed) = listed.find(|(name, _)| name.starts_with("engram@"))?;
    let plugin = PathBuf::from(installed[0]["installPath"].as_str()?);
    let hooks = plugin.join("hooks").join("hooks.json");
    hooks.is_file().then_some(plugin)
}

/// Has `engram` register the conversation and tell its id when it starts and
/// after each compaction. The memories aren't given: the prompt says how to
/// look for them when they're needed. With `args` Claude starts it without a
/// shell. One that fails or takes too long adds nothing.
fn add_session(hooks: &mut Value, engram: &Path) {
    let engram = engram.to_string_lossy();
    let args = ["hook", "claude-session-context"];
    let group = json!({
        "matcher": "startup|resume|clear|fork|compact",
        "hooks": [{"type": "command", "command": engram, "args": args, "timeout": 5}],
    });
    match hooks["SessionStart"].as_array_mut() {
        Some(groups) => groups.push(group),
        None => hooks["SessionStart"] = json!([group]),
    }
}

/// The lists of hooks of every event.
fn hook_lists(hooks: &mut Value) -> impl Iterator<Item = &mut Vec<Value>> {
    let events = hooks.as_object_mut().into_iter().flatten();
    let groups = events.filter_map(|(_, groups)| groups.as_array_mut());
    groups
        .flatten()
        .filter_map(|group| group.get_mut("hooks")?.as_array_mut())
}

/// Removes the hooks whose command has `part`.
fn drop_hooks(hooks: &mut Value, part: &str) {
    for list in hook_lists(hooks) {
        list.retain(|hook| !hook["command"].as_str().is_some_and(|c| c.contains(part)));
    }
}

/// Removes the groups without hooks, and the events without groups.
fn drop_empty(hooks: &mut Value) {
    let Some(events) = hooks.as_object_mut() else {
        return;
    };
    events.retain(|_, groups| {
        let Some(groups) = groups.as_array_mut() else {
            return true;
        };
        groups.retain(|group| group["hooks"] != json!([]));
        !groups.is_empty()
    });
}

/// Gives the hooks the path of gentle-ai, which may not be on the PATH.
/// Claude runs them with `sh`, where nothing inside single quotes is special.
/// On Windows it is Git Bash, or PowerShell when there is none, and no quoting
/// works in both: with `args`, Claude starts the program without a shell. The
/// skill registry goes: it lists the user's own skills, and the clients load
/// ours without it. Windows' hook names it inside a PowerShell command.
fn run_hooks_with(hooks: &mut Value, gentle_ai: &Path, generator: &Path, windows: bool) {
    drop_hooks(hooks, "gentle-ai skill-registry ");
    for hook in hook_lists(hooks).flatten() {
        let command = hook["command"].as_str().unwrap_or_default();
        let (program, args) = if command.ends_with(MOMENTUM) {
            (generator, MOMENTUM.trim_start())
        } else if let Some(args) = command.strip_prefix("gentle-ai ") {
            (gentle_ai, args)
        } else {
            continue;
        };
        let path = program.to_string_lossy();
        if windows {
            let args: Value = args.split_whitespace().collect();
            hook["command"] = json!(path);
            hook["args"] = args;
        } else {
            let quoted = path.replace('\'', r"'\''");
            hook["command"] = json!(format!("'{quoted}' {args}"));
        }
    }
}

fn antigravity(base: &Path, out: &Path, overlay: &[(&str, &str)]) -> Result<()> {
    let mut moves = moved(base, &[".gemini"], out);
    // Its instructions name Claude's skills too; it has the same ones.
    let skills = out.join("config").join("skills");
    moves.extend(moved(base, &[".claude", "skills"], &skills));
    copy_tree(&base.join(".gemini"), out, &moves)?;

    let rules = out.join("config").join("rules");
    for (block, body) in overlay {
        let parts = rule_files(&rules, block)?;
        for (_, path) in &parts {
            std::fs::remove_file(path)
                .with_context(|| format!("Couldn't replace {}", path.display()))?;
        }
        let text = format!("---\ntrigger: always_on\n---\n\n{}\n", body.trim_end());
        let name = format!("gentle-ai-{}-{block}.md", parts[0].0);
        write(&rules.join(name), &fix(text, &moves))?;
    }
    Ok(())
}

/// The rule files Antigravity has for `block`, one or more, each with its
/// number: `gentle-ai-NN-BLOCK.md` or `gentle-ai-NN-BLOCK-partN.md`.
fn rule_files(rules: &Path, block: &str) -> Result<Vec<(String, PathBuf)>> {
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let mut found = Vec::new();
    for path in files(rules)? {
        let Some((number, rest)) = path
            .file_name()
            .and_then(|name| name.to_str()?.strip_prefix("gentle-ai-"))
            .and_then(|name| name.strip_suffix(".md")?.split_once('-'))
        else {
            continue;
        };
        let part = rest.strip_prefix(block);
        if is_number(number)
            && part.is_some_and(|p| p.is_empty() || p.strip_prefix("-part").is_some_and(is_number))
        {
            found.push((number.to_owned(), path));
        }
    }
    let error = match found.first() {
        None => OverlayError::Missing(block.into()),
        Some((first, _)) if found.iter().any(|(number, _)| number != first) => {
            OverlayError::Duplicated(block.into())
        }
        Some(_) => return Ok(found),
    };
    Err(anyhow!("Antigravity: {error}"))
}

/// Checks that the clients can use `out` and that nothing in it leads to the
/// user's own folders or to `base`.
pub fn validate(base: &Path, out: &Path) -> Result<()> {
    let (claude, config) = (out.join("claude"), out.join("gemini").join("config"));
    for folder in [
        claude.join("plugin").join("skills"),
        claude.join("plugin").join("agents"),
        config.join("agents"),
        config.join("plugins"),
        config.join("rules"),
        config.join("skills"),
    ] {
        if !folder.is_dir() {
            bail!("{} is missing.", folder.display());
        }
    }

    let native = base.to_string_lossy();
    let forbidden = [
        "~/.claude".to_owned(),
        "~/.gemini".to_owned(),
        slashes(base),
        // As JSON writes Windows' separators.
        native.replace('\\', r"\\"),
        native.into_owned(),
    ];
    for path in files(out)? {
        let bytes =
            std::fs::read(&path).with_context(|| format!("Couldn't read {}", path.display()))?;
        let text = String::from_utf8_lossy(&bytes);
        // Engram's plugin, which goes as it came, says where Claude's folder
        // usually is.
        let engrams = path.starts_with(claude.join(ENGRAM_FOLDER));
        let mut forbidden = forbidden.iter().skip(if engrams { 2 } else { 0 });
        if let Some(reference) = forbidden.find(|r| text.contains(r.as_str())) {
            bail!("{} still points to {reference}.", path.display());
        }
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            json(&path)?;
        }
    }

    replace_blocks(
        &read(&claude.join("prompt.md"))?,
        &BLOCKS.map(|name| (name, "")),
    )
    .map_err(|error| anyhow!("Claude: {error}"))?;
    for block in BLOCKS {
        for (_, path) in rule_files(&config.join("rules"), block)? {
            let bytes = read(&path)?.len();
            if bytes > RULE_BYTES {
                bail!(
                    "{} has {bytes} bytes, over the {RULE_BYTES} a rule can have.",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

/// The ways the instructions name a path of the base's home, each with where
/// it is now. `/` works for both clients on Windows too.
fn moved(base: &Path, from: &[&str], to: &Path) -> Vec<(String, String)> {
    let path = from.iter().fold(base.to_owned(), |dir, p| dir.join(p));
    [
        format!("~/{}", from.join("/")),
        path.to_string_lossy().into_owned(),
        slashes(&path),
    ]
    .map(|from| (from, slashes(to)))
    .into()
}

fn fix(text: String, moves: &[(String, String)]) -> String {
    moves
        .iter()
        .fold(text, |text, (from, to)| text.replace(from, to))
}

fn slashes(path: &Path) -> String {
    let path = path.to_string_lossy();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    }
}

/// Every file below `dir`.
pub fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let context = || format!("Couldn't read {}", dir.display());
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(context)? {
        let entry = entry.with_context(context)?;
        if entry.file_type().with_context(context)?.is_dir() {
            found.extend(files(&entry.path())?);
        } else {
            found.push(entry.path());
        }
    }
    Ok(found)
}

fn copy_tree(from: &Path, to: &Path, moves: &[(String, String)]) -> Result<()> {
    for path in files(from)? {
        copy(&path, &to.join(path.strip_prefix(from)?), moves)?;
    }
    Ok(())
}

/// Copies a file with its permissions, and with its references fixed when it
/// is text.
fn copy(from: &Path, to: &Path, moves: &[(String, String)]) -> Result<()> {
    make_parent(to)?;
    std::fs::copy(from, to)
        .with_context(|| format!("Couldn't copy {} to {}", from.display(), to.display()))?;
    let bytes = std::fs::read(to).with_context(|| format!("Couldn't read {}", to.display()))?;
    if let Ok(text) = String::from_utf8(bytes) {
        let fixed = fix(text.clone(), moves);
        if fixed != text {
            write(to, &fixed)?;
        }
    }
    Ok(())
}

fn make_parent(path: &Path) -> Result<()> {
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .with_context(|| format!("Couldn't create the folder of {}", path.display()))
}

fn write(path: &Path, text: &str) -> Result<()> {
    make_parent(path)?;
    std::fs::write(path, text).with_context(|| format!("Couldn't write {}", path.display()))
}

fn write_json(path: &Path, value: &Value) -> Result<()> {
    write(path, &format!("{value:#}\n"))
}

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("Couldn't read {}", path.display()))
}

fn json(path: &Path) -> Result<Value> {
    serde_json::from_str(&read(path)?)
        .with_context(|| format!("{} isn't valid JSON.", path.display()))
}

#[cfg(test)]
mod tests {
    use super::super::fixture::{
        ENGRAM_PLUGIN, TempDir, add_engram, at, base_5_1_0, base_5_4_0, block, read, snapshot,
        write,
    };
    use super::*;

    const GENTLE_AI: &str = "/opt/gentle-ai";
    const ENGRAM: &str = "/opt/engram";

    /// A temporary folder with a `base` already generated.
    fn generated(fixture: fn(&Path)) -> (TempDir, PathBuf, PathBuf) {
        let dir = TempDir::new();
        let (base, out) = (dir.0.join("base"), dir.0.join("out"));
        fixture(&base);
        (dir, base, out)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = files(dir)
            .unwrap()
            .iter()
            .map(|path| slashes(path.strip_prefix(dir).unwrap()))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn both_versions_become_what_the_clients_read() {
        for (fixture, verification) in [
            (base_5_1_0 as fn(&Path), false),
            (base_5_4_0 as fn(&Path), true),
        ] {
            let (_dir, base, out) = generated(fixture);
            let before = snapshot(&base);
            build(
                &base,
                &out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(ENGRAM),
                &[],
            )
            .unwrap();
            validate(&base, &out).unwrap();
            assert!(snapshot(&base) == before, "the base changed");

            let mut expected = vec![
                "claude/mcp.json",
                "claude/plugin/.claude-plugin/plugin.json",
                "claude/plugin/agents/review-risk.md",
                "claude/plugin/skills/_shared/verify.md",
                "claude/plugin/skills/go-testing/SKILL.md",
                "claude/prompt.md",
                "claude/role-settings.json",
                "claude/settings.json",
                "gemini/antigravity-cli/settings.json",
                "gemini/config/agents/jd-fix-agent.md",
                "gemini/config/gentle-ai/guidance.md",
                "gemini/config/plugins/gentle-ai-engram/plugin.json",
                "gemini/config/rules/gentle-ai-01-persona.md",
                "gemini/config/rules/gentle-ai-02-engram-protocol.md",
                "gemini/config/rules/gentle-ai-03-orchestrator-part1.md",
                "gemini/config/rules/gentle-ai-03-orchestrator-part2.md",
                "gemini/config/rules/gentle-ai-04-agent-routing-part1.md",
                "gemini/config/rules/gentle-ai-04-agent-routing-part2.md",
                "gemini/config/skills/_shared/verify.md",
            ];
            let root = slashes(&out);
            let mut review = String::new();
            if verification {
                expected.insert(1, "claude/orchestrator-verification.md");
                review = format!("Read `{root}/claude/orchestrator-verification.md`.\n");
            }
            expected.sort_unstable();
            assert_eq!(names(&out), expected);

            let prompt = [
                block("persona", "The active output style."),
                block("engram-protocol", "Save to memory."),
                block(
                    "orchestrator",
                    &format!(
                        "{review}Search `./skills`, `~/.config/opencode/skills`, \
                         `{root}/claude/plugin/skills`."
                    ),
                ),
                block("agent-routing", "Organic Driven Development."),
                "# Gentleman Output Style\n\nBe helpful first.\n".into(),
                DELEGATION.into(),
            ]
            .join("\n");
            assert_eq!(read(&out, "claude/prompt.md"), prompt);

            let search = format!(
                "Search `{root}/gemini/config/skills` and `{root}/gemini/config/skills/_shared/`."
            );
            assert_eq!(read(&out, "gemini/config/gentle-ai/guidance.md"), search);
            assert_eq!(
                read(
                    &out,
                    "gemini/config/rules/gentle-ai-03-orchestrator-part2.md"
                ),
                format!("---\ntrigger: always_on\n---\n\n{search}\n")
            );
            assert_eq!(
                json(&out.join("claude").join("mcp.json")).unwrap(),
                json!({"mcpServers": {"engram": {"args": ["mcp"], "command": "/opt/engram"}}})
            );
            assert_eq!(
                json(&at(&out, "claude/plugin/.claude-plugin/plugin.json")).unwrap()["name"],
                "gentle-ai"
            );
        }
    }

    /// gentle-ai only writes the output style of the persona it was given.
    #[test]
    fn claude_gets_the_output_style_of_the_persona() {
        let (_dir, base, out) = generated(base_5_4_0);
        let home = base.join(".claude");
        std::fs::remove_file(home.join("output-styles").join("gentleman.md")).unwrap();
        write(
            &base,
            ".claude/output-styles/neutral.md",
            "---\nname: Neutral\n---\n\n# Neutral Output Style\n",
        );
        let path = home.join("settings.json");
        let mut settings = json(&path).unwrap();
        settings["outputStyle"] = json!("Neutral");
        write_json(&path, &settings).unwrap();

        let program = Path::new(GENTLE_AI);
        build(&base, &out, program, program, Path::new(ENGRAM), &[]).unwrap();
        let prompt = read(&out, "claude/prompt.md");
        assert!(
            prompt.contains("\n\n# Neutral Output Style\n\n"),
            "{prompt}"
        );
        assert!(!prompt.contains("Gentleman Output Style"), "{prompt}");
    }

    /// gentle-ai has Claude delegate to subagents of its own, by a table of
    /// models that isn't the user's profile.
    #[test]
    fn claude_is_told_last_to_delegate_by_the_users_profile() {
        let (_dir, base, out) = generated(base_5_4_0);
        let program = Path::new(GENTLE_AI);
        build(&base, &out, program, program, Path::new(ENGRAM), &[]).unwrap();

        let prompt = read(&out, "claude/prompt.md");
        assert!(prompt.ends_with(&format!("\n\n{DELEGATION}")), "{prompt}");
        for (worker, role) in [
            ("odd-explorer", "gentle-ai-explore"),
            ("odd-worker", "gentle-ai-worker"),
            ("odd-verify", "gentle-ai-verify"),
        ] {
            let line = format!("\n- `{worker}`: the role `{role}`.\n");
            assert!(prompt.contains(&line), "{line}");
        }
        for path in files(&out.join("gemini")).unwrap() {
            let text = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&text);
            assert!(
                !text.contains("Delegation by the user's profile"),
                "{path:?}"
            );
        }
    }

    #[test]
    fn hooks_run_the_given_gentle_ai_and_only_they_and_the_deny_rules_stay() {
        let (_dir, base, out) = generated(base_5_1_0);
        let gentle_ai = r"C:\Program Files\it's\gentle-ai.exe";
        build(
            &base,
            &out,
            Path::new(gentle_ai),
            Path::new(GENTLE_AI),
            Path::new(ENGRAM),
            &[],
        )
        .unwrap();
        let (stop, telemetry) = if cfg!(windows) {
            (
                json!({"command": gentle_ai, "args": ["review", "stop-hook", "--agent", "claude-code"], "timeout": 60, "type": "command"}),
                json!({"command": gentle_ai, "args": ["telemetry", "runtime", "claude", "--json"], "type": "command"}),
            )
        } else {
            let quoted = r"'C:\Program Files\it'\''s\gentle-ai.exe'";
            (
                json!({"command": format!("{quoted} review stop-hook --agent claude-code"), "timeout": 60, "type": "command"}),
                json!({"command": format!("{quoted} telemetry runtime claude --json"), "type": "command"}),
            )
        };
        // For a session and for a role.
        for name in ["settings.json", ROLE_SETTINGS] {
            let mut settings = json(&out.join("claude").join(name)).unwrap();
            settings["hooks"]
                .as_object_mut()
                .unwrap()
                .remove("SessionStart");
            assert_eq!(
                settings,
                json!({"env": {"CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1"}, "hooks": {
                    "Stop": [
                        {"hooks": [stop], "matcher": ""},
                        {"hooks": [telemetry], "matcher": ""},
                    ],
                    "UserPromptSubmit": [
                        {"hooks": [
                            {"command": "echo hi", "type": "command"},
                        ], "matcher": ""},
                    ],
                }, "permissions": {"deny": ["Bash(rm -rf ~)", "Read(.env)"]}}),
                "{name}"
            );
        }
    }

    #[test]
    fn a_base_without_deny_rules_gets_no_permissions() {
        for permissions in [None, Some(json!({"allow": ["Bash"]}))] {
            let (_dir, base, out) = generated(base_5_1_0);
            let path = base.join(".claude").join("settings.json");
            let mut settings = json(&path).unwrap();
            let fields = settings.as_object_mut().unwrap();
            fields.remove("permissions");
            if let Some(permissions) = permissions {
                fields.insert("permissions".into(), permissions);
            }
            write_json(&path, &settings).unwrap();
            build(
                &base,
                &out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(ENGRAM),
                &[],
            )
            .unwrap();
            for name in ["settings.json", ROLE_SETTINGS] {
                let settings = json(&out.join("claude").join(name)).unwrap();
                assert_eq!(settings.get("permissions"), None, "{name}");
            }
        }
    }

    /// Engram runs without a shell, so its path goes as it is. This one isn't
    /// there: what is written never depends on its version, because updating
    /// it in place doesn't make the harness again.
    #[test]
    fn a_session_is_registered_in_engram_and_a_role_is_not() {
        let engram = r#"/my "own" engram's/engram"#;
        let settings = |base: &Path, out: &Path, name: &str| {
            build(
                base,
                out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(engram),
                &[],
            )
            .unwrap();
            json(&out.join("claude").join(name)).unwrap()["hooks"]["SessionStart"].take()
        };
        let args = ["hook", "claude-session-context"];
        let registers = json!({
            "matcher": "startup|resume|clear|fork|compact",
            "hooks": [{"type": "command", "command": engram, "args": args, "timeout": 5}],
        });
        let (_dir, base, out) = generated(base_5_1_0);
        assert_eq!(settings(&base, &out, "settings.json"), json!([registers]));
        assert_eq!(settings(&base, &out, ROLE_SETTINGS), Value::Null);

        // Beside the one of gentle-ai 5.5.1.
        let path = base.join(".claude").join("settings.json");
        let mut own = json(&path).unwrap();
        let mut review = own["hooks"]["Stop"][0].clone();
        review["matcher"] = json!("startup|resume|clear|compact");
        own["hooks"]["SessionStart"] = json!([review]);
        write_json(&path, &own).unwrap();
        run_hooks_with(
            &mut own["hooks"],
            Path::new(GENTLE_AI),
            Path::new(GENTLE_AI),
            cfg!(windows),
        );
        let review = own["hooks"]["SessionStart"][0].take();
        assert_eq!(
            settings(&base, &out, "settings.json"),
            json!([review, registers])
        );
        assert_eq!(settings(&base, &out, ROLE_SETTINGS), json!([review]));
    }

    #[test]
    fn on_windows_the_hooks_need_no_shell_and_the_skill_registry_goes_too() {
        // As gentle-ai 5.1.0 and 5.4.0 write it there.
        let registry = r#"powershell -NoProfile -Command 'if (Test-Path env:CLAUDE_PROJECT_DIR) { $dir = $env:CLAUDE_PROJECT_DIR } else { $dir = $PWD }; gentle-ai skill-registry refresh --quiet --no-gitignore --cwd "$dir"; exit 0'"#;
        let mut hooks = json!({
            "Interrupt": [{"hooks": [{"command": "gentle-ai momentum hook --agent claude-code", "type": "command"}]}],
            "Stop": [{"hooks": [{"command": "gentle-ai review stop-hook --agent claude-code", "timeout": 60, "type": "command"}], "matcher": ""}],
            "UserPromptSubmit": [{"hooks": [{"command": registry, "type": "command"}, {"command": "echo hi", "type": "command"}], "matcher": ""}],
        });
        let gentle_ai = r"C:\Program Files\it's\gentle-ai.exe";
        let generator = r"C:\ours\gentle-ai.exe";
        run_hooks_with(&mut hooks, Path::new(gentle_ai), Path::new(generator), true);
        assert_eq!(
            hooks,
            json!({
                "Interrupt": [{"hooks": [{"command": generator, "args": ["momentum", "hook", "--agent", "claude-code"], "type": "command"}]}],
                "Stop": [{"hooks": [{"command": gentle_ai, "args": ["review", "stop-hook", "--agent", "claude-code"], "timeout": 60, "type": "command"}], "matcher": ""}],
                "UserPromptSubmit": [{"hooks": [{"command": "echo hi", "type": "command"}], "matcher": ""}],
            })
        );
    }

    #[test]
    fn the_overlay_replaces_the_block_for_both_clients() {
        let (_dir, base, out) = generated(base_5_4_0);
        build(
            &base,
            &out,
            Path::new(GENTLE_AI),
            Path::new(GENTLE_AI),
            Path::new(ENGRAM),
            &[("orchestrator", "Ours, in `~/.claude/skills`.\n")],
        )
        .unwrap();
        validate(&base, &out).unwrap();
        let root = slashes(&out);
        let prompt = read(&out, "claude/prompt.md");
        let ours = format!("Ours, in `{root}/claude/plugin/skills`.");
        assert!(prompt.contains(&block("orchestrator", &ours)), "{prompt}");
        assert!(prompt.contains(&block("engram-protocol", "Save to memory.")));

        assert_eq!(
            names(&at(&out, "gemini/config/rules")),
            [
                "gentle-ai-01-persona.md",
                "gentle-ai-02-engram-protocol.md",
                "gentle-ai-03-orchestrator.md",
                "gentle-ai-04-agent-routing-part1.md",
                "gentle-ai-04-agent-routing-part2.md",
            ]
        );
        assert_eq!(
            read(&out, "gemini/config/rules/gentle-ai-03-orchestrator.md"),
            format!("---\ntrigger: always_on\n---\n\nOurs, in `{root}/gemini/config/skills`.\n")
        );
    }

    /// gentle-ai gives Claude a short one, which leaves the rest to a hook of
    /// Engram's plugin.
    #[test]
    fn claude_gets_the_full_protocol_of_engram_when_the_base_has_it() {
        let (_dir, base, out) = generated(base_5_4_0);
        let prompt = || {
            build(
                &base,
                &out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(ENGRAM),
                &[],
            )
            .unwrap();
            validate(&base, &out).unwrap();
            read(&out, "claude/prompt.md")
        };
        let short = prompt();
        assert!(short.contains(&block("engram-protocol", "Save to memory.")));

        let full = block("engram-protocol", "All of it.\n\nIn `~/.claude/skills`.");
        let path = ".gemini/config/gentle-ai/guidance.md";
        write(&base, path, &format!("Rules.\n\n{full}\nMore."));
        let skills = format!("{}/claude/plugin/skills", slashes(&out));
        let full = full.replace("~/.claude/skills", &skills);
        let expected = short.replace(&block("engram-protocol", "Save to memory."), &full);
        assert_eq!(prompt(), expected);

        std::fs::remove_file(at(&base, path)).unwrap();
        assert_eq!(prompt(), short);
    }

    /// It has hooks and the protocol of its own: nothing goes twice.
    #[test]
    fn the_plugin_of_engram_goes_as_it_came_and_replaces_our_hooks() {
        let (_dir, base, out) = generated(base_5_4_0);
        let build = || {
            build(
                &base,
                &out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(ENGRAM),
                &[],
            )
            .unwrap();
            validate(&base, &out).unwrap();
            let settings = json(&out.join("claude").join("settings.json")).unwrap();
            settings["hooks"]["SessionStart"].is_array()
        };
        let guidance = block("engram-protocol", "All of it.");
        write(&base, ".gemini/config/gentle-ai/guidance.md", &guidance);
        add_engram(&base);
        let plugin = at(&base, ENGRAM_PLUGIN);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let script = plugin.join("scripts").join("start.sh");
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // One that was cut: Claude lists it when all of it is there.
        let listed = ".claude/plugins/installed_plugins.json";
        let list = read(&base, listed);
        std::fs::remove_file(at(&base, listed)).unwrap();
        assert!(build());
        assert!(!out.join("claude").join(ENGRAM_FOLDER).exists());
        assert!(read(&out, "claude/prompt.md").contains(&guidance));

        write(&base, listed, &list.replace("$HOME", &slashes(&base)));
        assert!(!build());
        let came = |dir: &Path| -> Vec<_> {
            let files = snapshot(dir).into_iter();
            files
                .map(|(path, bytes, mode)| {
                    (path.strip_prefix(dir).unwrap().to_owned(), bytes, mode)
                })
                .collect()
        };
        assert!(came(&out.join("claude").join(ENGRAM_FOLDER)) == came(&plugin));
        let prompt = read(&out, "claude/prompt.md");
        assert!(prompt.contains(&block("engram-protocol", "Save to memory.")));
        assert!(!prompt.contains("All of it."));

        // It may name the user's folder, and never the base.
        write(&out, "claude/engram/scripts/start.sh", &slashes(&base));
        let error = validate(&base, &out).unwrap_err().to_string();
        assert!(error.contains("still points to"), "{error}");
    }

    #[test]
    fn a_block_a_client_lacks_or_repeats_is_named() {
        let error = |change: fn(&Path)| {
            let (_dir, base, out) = generated(base_5_1_0);
            change(&at(&base, ".gemini/config/rules"));
            build(
                &base,
                &out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(ENGRAM),
                &[("persona", "x"), ("engram-protocol", "x")],
            )
            .unwrap_err()
            .to_string()
        };
        assert_eq!(
            error(|rules| write(rules, "../../../.claude/CLAUDE.md", &block("persona", "x"))),
            "Claude: gentle-ai block \"engram-protocol\" is missing"
        );
        // A longer name isn't that block.
        assert_eq!(
            error(|rules| {
                std::fs::rename(
                    rules.join("gentle-ai-01-persona.md"),
                    rules.join("gentle-ai-01-persona-extra.md"),
                )
                .unwrap();
            }),
            "Antigravity: gentle-ai block \"persona\" is missing"
        );
        assert_eq!(
            error(|rules| write(rules, "gentle-ai-05-persona.md", "x")),
            "Antigravity: gentle-ai block \"persona\" is there more than once"
        );
    }

    // Windows has no such permission.
    #[cfg(unix)]
    #[test]
    fn executable_files_stay_executable() {
        use std::os::unix::fs::PermissionsExt as _;
        let (_dir, base, out) = generated(base_5_1_0);
        let script = "skills/go-testing/run.sh";
        // One that is copied as it is, one with a reference to fix.
        for (tree, text) in [
            (".claude", "true"),
            (".gemini/config", "ls ~/.gemini/config"),
        ] {
            write(&at(&base, tree), script, text);
            let script = at(&at(&base, tree), script);
            std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        build(
            &base,
            &out,
            Path::new(GENTLE_AI),
            Path::new(GENTLE_AI),
            Path::new(ENGRAM),
            &[],
        )
        .unwrap();
        for tree in ["claude/plugin", "gemini/config"] {
            let mode = std::fs::metadata(at(&at(&out, tree), script))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755, "{tree}");
        }
    }

    #[test]
    fn an_unusable_result_is_refused_and_says_why() {
        let rule = "gemini/config/rules/gentle-ai-01-persona.md";
        type Damage = fn(&Path, &Path);
        let cases: [(&str, Damage, &str); 7] = [
            (
                "claude/mcp.json",
                |_, path| std::fs::write(path, "{").unwrap(),
                "isn't valid JSON",
            ),
            (
                "claude/prompt.md",
                |_, path| std::fs::write(path, block("persona", "x")).unwrap(),
                "Claude: gentle-ai block \"engram-protocol\" is missing",
            ),
            (
                rule,
                |_, path| std::fs::remove_file(path).unwrap(),
                "Antigravity: gentle-ai block \"persona\" is missing",
            ),
            (
                "claude/plugin/agents",
                |_, path| std::fs::remove_dir_all(path).unwrap(),
                "is missing",
            ),
            (
                rule,
                |_, path| std::fs::write(path, "x".repeat(24_001)).unwrap(),
                "has 24001 bytes, over the 24000 a rule can have",
            ),
            (
                "claude/plugin/skills/go-testing/SKILL.md",
                |_, path| std::fs::write(path, "Edit ~/.claude/settings.json").unwrap(),
                "still points to ~/.claude",
            ),
            (
                "gemini/config/skills/_shared/verify.md",
                |base, path| std::fs::write(path, base.join("x").to_str().unwrap()).unwrap(),
                "still points to ",
            ),
        ];
        for (path, damage, expected) in cases {
            let (_dir, base, out) = generated(base_5_1_0);
            build(
                &base,
                &out,
                Path::new(GENTLE_AI),
                Path::new(GENTLE_AI),
                Path::new(ENGRAM),
                &[],
            )
            .unwrap();
            damage(&base, &at(&out, path));
            let error = validate(&base, &out).unwrap_err().to_string();
            assert!(error.contains(expected), "{path}: {error}");
        }
    }
}
