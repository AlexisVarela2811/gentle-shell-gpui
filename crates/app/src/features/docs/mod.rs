//! Architecture docs: one screen to set up and drive the `architecture-docs`
//! skill (ADRs, C4, data model, states, flows… kept in sync with the code)
//! for the workspace's folder. It installs what is missing — the skill into
//! Gentle Shell, the diagram renderer into the app — lists the documents with
//! how current each is, and starts agent tabs that write or update them.
//!
//! The agent does the writing; this screen only asks. Document standing
//! comes from the skill's own `docs-check` script (`gentle_core::docs`).

mod view;

use std::fs;
use std::path::{Path, PathBuf};

use gentle_core::docs::{Report, Standing, title};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

use crate::shared::language;

/// The skill, and where Gentle Shell installs it from.
pub const SKILL: &str = "architecture-docs";
pub(super) const SKILL_SOURCE: &str = "git:github.com/ismaelosuna7824/gentle-architecture-docs";

pub enum DocsEvent {
    Close,
    /// Start an agent tab in the folder with this prompt.
    Run(String),
    /// Show this document.
    Open(PathBuf),
}

/// One document under `docs/`.
#[derive(Clone)]
struct Doc {
    path: PathBuf,
    /// Relative to the folder, `/`-separated (as the report names it).
    relative: String,
    title: String,
    standing: Option<Standing>,
    notes: Vec<String>,
}

/// What the agent can be asked for. `Feature` and `Decision` need a name,
/// typed in the row before it runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Project,
    Feature,
    Decision,
    Update,
}

impl Ask {
    const ALL: [Ask; 4] = [Ask::Project, Ask::Feature, Ask::Decision, Ask::Update];

    fn command(self) -> &'static str {
        match self {
            Ask::Project => "init",
            Ask::Feature => "feature",
            Ask::Decision => "adr",
            Ask::Update => "update",
        }
    }

    fn needs_name(self) -> bool {
        matches!(self, Ask::Feature | Ask::Decision)
    }
}

#[derive(Clone)]
enum SkillState {
    Missing,
    Installing,
    /// Installed from here; agent tabs started from now on have it.
    JustInstalled,
    Ready(PathBuf),
    Failed(String),
}

/// The text a look at `docs/` builds its messages from: it runs on the
/// background executor, where there is no `&App` to read the interface
/// language from, so the screen resolves these before handing the job over.
struct Words {
    install_skill: String,
    no_node: String,
    couldnt_run: String,
    no_report: String,
}

impl Words {
    fn read(cx: &App) -> Self {
        Self {
            install_skill: language::text(cx, "docs.note.install_skill"),
            no_node: language::text(cx, "docs.error.no_node"),
            couldnt_run: language::text(cx, "docs.error.couldnt_run_prefix"),
            no_report: language::text(cx, "docs.error.no_report_prefix"),
        }
    }
}

pub struct DocsView {
    root: PathBuf,
    skill: SkillState,
    docs: Option<Vec<Doc>>,
    /// Why the documents' standing is unknown.
    check_note: Option<String>,
    head: Option<String>,
    /// The row asking for a name, open.
    asking: Option<Ask>,
    name: Entity<InputState>,
    _load: Task<()>,
    _install: Task<()>,
    _renderer: Subscription,
    _name: Subscription,
}

impl EventEmitter<DocsEvent> for DocsView {}

impl DocsView {
    /// `skill_dir`: where an open agent tab found the skill, if one did. Only
    /// Gentle Shell's tabs tell it, so otherwise it is looked for among what
    /// Gentle Shell has installed.
    pub fn new(
        root: PathBuf,
        skill_dir: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let skill_dir = skill_dir.or_else(|| installed_skill_dir(&pi_rpc::resolve_homes().agent));
        let name = cx.new(|cx| InputState::new(window, cx));
        let name_sub = cx.subscribe(&name, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.submit(cx);
            }
        });
        let mut this = Self {
            root,
            skill: skill_dir.map_or(SkillState::Missing, SkillState::Ready),
            docs: None,
            check_note: None,
            head: None,
            asking: None,
            name,
            _load: Task::ready(()),
            _install: Task::ready(()),
            _renderer: cx.observe_global::<crate::features::files::DiagramRendererState>(
                |_, cx| cx.notify(),
            ),
            _name: name_sub,
        };
        this.reload(cx);
        this
    }

    /// An agent tab now reports where the skill lives.
    pub fn set_skill_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(dir) = dir else { return };
        if matches!(&self.skill, SkillState::Ready(known) if *known == dir) {
            return;
        }
        self.skill = SkillState::Ready(dir);
        self.reload(cx);
    }

    fn skill_ready(&self) -> bool {
        matches!(self.skill, SkillState::Ready(_) | SkillState::JustInstalled)
    }

    /// List `docs/` and, with the skill at hand, check each document.
    fn reload(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let script = match &self.skill {
            SkillState::Ready(dir) => Some(dir.join("scripts").join("docs-check.mjs")),
            _ => None,
        };
        // The look runs off the UI thread: its messages carry these words.
        let words = Words::read(cx);
        self._load = cx.spawn(async move |this, cx| {
            let (docs, report, note) = cx
                .background_executor()
                .spawn(async move { load(&root, script.as_deref(), &words) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.head = report.as_ref().and_then(|r| r.head.clone());
                this.docs = Some(docs);
                this.check_note = note;
                cx.notify();
            });
        });
    }

    fn install_skill(&mut self, cx: &mut Context<Self>) {
        self.skill = SkillState::Installing;
        let root = self.root.clone();
        self._install = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    crate::features::setup::run_gentle_shell(&root, &["install", SKILL_SOURCE])
                        .map(|_| installed_skill_dir(&pi_rpc::resolve_homes().agent))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skill = match result {
                    Ok(Some(dir)) => SkillState::Ready(dir),
                    Ok(None) => SkillState::JustInstalled,
                    Err(output) => {
                        let line = output
                            .lines()
                            .rev()
                            .find(|l| !l.trim().is_empty())
                            .map(str::trim)
                            .map(str::to_string)
                            .unwrap_or_else(|| language::text(cx, "docs.error.install_fallback"));
                        SkillState::Failed(line)
                    }
                };
                if matches!(this.skill, SkillState::Ready(_)) {
                    this.reload(cx);
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    /// A click on an action: run it, or open its row for the name it needs.
    fn ask(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        if !ask.needs_name() {
            cx.emit(DocsEvent::Run(format!("/skill:{SKILL} {}", ask.command())));
            return;
        }
        let placeholder = match ask {
            Ask::Feature => language::text(cx, "docs.placeholder.feature"),
            _ => language::text(cx, "docs.placeholder.decision"),
        };
        self.asking = Some(ask);
        self.name.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder(placeholder, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Run the open row with the name typed in it.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Some(ask) = self.asking else { return };
        let name = self.name.read(cx).value().trim().to_string();
        if !name.is_empty() {
            cx.emit(DocsEvent::Run(format!(
                "/skill:{SKILL} {} {name}",
                ask.command()
            )));
        }
    }

    fn cancel_ask(&mut self, cx: &mut Context<Self>) {
        self.asking = None;
        cx.notify();
    }
}

/// Where the skill is, when Gentle Shell, whose agent folder is `agent`, has it
/// installed for the user: its package is in its `settings.json`, and in the
/// folder Pi keeps those of git in (`git/<host>/<path>`).
fn installed_skill_dir(agent: &Path) -> Option<PathBuf> {
    let settings = fs::read_to_string(agent.join("settings.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_str(&settings).ok()?;
    let mut packages = settings["packages"].as_array()?.iter();
    let is_skill = |source: &str| {
        let rest = source.strip_prefix(SKILL_SOURCE);
        // A version of it, pinned.
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('@'))
    };
    packages
        .any(|package| {
            package
                .as_str()
                .or(package["source"].as_str())
                .is_some_and(is_skill)
        })
        .then_some(())?;
    let repository = SKILL_SOURCE.strip_prefix("git:")?;
    let dir = agent
        .join("git")
        .join(repository)
        .join("skills")
        .join(SKILL);
    dir.join("SKILL.md").is_file().then_some(dir)
}

/// Blocking: the documents under `<root>/docs` with their standing from
/// `script` (the skill's `docs-check.mjs`), and why there is none.
fn load(
    root: &Path,
    script: Option<&Path>,
    words: &Words,
) -> (Vec<Doc>, Option<Report>, Option<String>) {
    let dir = root.join("docs");
    let mut paths = Vec::new();
    markdown_files(&dir, &mut paths);
    paths.sort();
    let (report, note) = match script {
        None => (None, Some(words.install_skill.clone())),
        Some(_) if paths.is_empty() => (None, None),
        Some(script) => match check(root, script, words) {
            Ok(report) => (Some(report), None),
            Err(error) => (None, Some(error)),
        },
    };
    let docs = paths
        .into_iter()
        .map(|path| {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            let text = fs::read_to_string(&path).unwrap_or_default();
            let title = title(&text)
                .map(str::to_string)
                .or_else(|| {
                    text.lines()
                        .find_map(|l| l.strip_prefix("# ").map(|t| t.trim().to_string()))
                })
                .unwrap_or_else(|| relative.clone());
            let (standing, notes) = match &report {
                Some(report) => (
                    Some(report.standing(&relative)),
                    report.about(&relative).map(|f| f.message.clone()).collect(),
                ),
                None => (None, Vec::new()),
            };
            Doc {
                path,
                relative,
                title,
                standing,
                notes,
            }
        })
        .collect();
    (docs, report, note)
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            markdown_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

/// Blocking: `node <script> --json` in `root`.
fn check(root: &Path, script: &Path, words: &Words) -> Result<Report, String> {
    let node = pi_rpc::find_program("node").ok_or_else(|| words.no_node.clone())?;
    let out = pi_rpc::command(&node)
        .arg(script)
        .arg("--json")
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("{} {e}", words.couldnt_run))?;
    Report::parse(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| {
        let error = String::from_utf8_lossy(&out.stderr);
        format!(
            "{}{}",
            words.no_report,
            error
                .lines()
                .next()
                .map(|l| format!(": {l}"))
                .unwrap_or_default()
        )
    })
}

#[cfg(test)]
mod tests {
    // Not a glob: GPUI exports a `test` attribute that would shadow `#[test]`.
    use super::{SKILL_SOURCE, fs, installed_skill_dir};

    #[test]
    fn the_skill_is_found_where_gentle_shell_installed_it() {
        let agent = std::env::temp_dir().join(format!("gs-docs-skill-{}", std::process::id()));
        let _ = fs::remove_dir_all(&agent);
        let dir = agent
            .join("git/github.com/ismaelosuna7824/gentle-architecture-docs")
            .join("skills/architecture-docs");
        fs::create_dir_all(&dir).unwrap();
        let found = |packages: &str| {
            let settings = format!(r#"{{"packages": {packages}}}"#);
            fs::write(agent.join("settings.json"), settings).unwrap();
            installed_skill_dir(&agent)
        };
        let installed = format!(r#"["npm:other", "{SKILL_SOURCE}"]"#);
        assert_eq!(found(&installed), None, "its files aren't there");
        fs::write(dir.join("SKILL.md"), "").unwrap();
        for packages in [
            installed,
            format!(r#"["{SKILL_SOURCE}@v1"]"#),
            format!(r#"[{{"source": "{SKILL_SOURCE}"}}]"#),
        ] {
            assert_eq!(found(&packages).as_deref(), Some(&*dir), "{packages}");
        }
        // Files that stay after it was taken out.
        for packages in ["[]", r#"["npm:other"]"#, "null"] {
            assert_eq!(found(packages), None, "{packages}");
        }
        assert_eq!(found(&format!(r#"["{SKILL_SOURCE}-more"]"#)), None);
        fs::remove_dir_all(&agent).unwrap();
    }
}
