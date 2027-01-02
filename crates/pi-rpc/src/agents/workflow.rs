//! How the user's profile has the work done, which Gentle Shell tells its own
//! agents and the user's Claude and Antigravity don't know: Controlled
//! Engineering and who writes the code.

use std::path::Path;

use gentle_core::profiles::OrchestratorMode;

use super::profile;

// Gentle Pi's own (`CONTROLLED_ENGINEERING_PROMPTS` in `extensions/gentle-ai.ts`),
// word for word.
const WRITER: &str = include_str!("workflow/writer.md");
const VERIFIER: &str = include_str!("workflow/verifier.md");
/// Gentle Pi's names tools and files of its own, so this says the same for
/// `run_agent`.
const FULL_DELEGATION: &str = include_str!("workflow/full-delegation.md");

const NO_SURFACES: &str = "The agent wasn't started: the profile has Full delegation on, and a \
    worker needs the files it may change. List them in the task under `## Allowed edit surfaces`, \
    one path or narrow glob per line, relative to the repository.";

/// What a profile says of it.
#[derive(Clone, Copy, Default)]
pub(super) struct Workflow {
    mode: OrchestratorMode,
    controlled: bool,
}

impl Workflow {
    /// What the profile `name` says now, as Gentle Shell reads it: with each
    /// message, and the defaults when it can't be read.
    pub fn of(name: Option<&str>, config: &Path) -> Self {
        let Some((name, file)) = name.zip(profile::file(config)) else {
            return Self::default();
        };
        Self {
            mode: file.orchestrator_mode(name),
            controlled: file.controlled_engineering(name),
        }
    }

    /// The rules for who talks with the user; empty when there are none.
    pub fn orchestrator(self) -> &'static str {
        match self.mode {
            OrchestratorMode::FullDelegation => FULL_DELEGATION.trim_end(),
            OrchestratorMode::Organic if self.controlled => WRITER.trim_end(),
            OrchestratorMode::Organic => "",
        }
    }

    /// The rules for the role `name`.
    pub fn role(self, name: &str) -> Option<&'static str> {
        let rules = match name {
            "gentle-ai-worker" | "jd-fix-agent" => WRITER,
            "gentle-ai-verify" => VERIFIER,
            _ => return None,
        };
        self.controlled.then(|| rules.trim_end())
    }

    /// Why the role `name` can't have `task`. In full delegation every change
    /// is a worker's, which Gentle Shell only starts with the files it may
    /// change; gentle-ai's hooks don't know the mode.
    pub fn refuses(self, name: &str, task: &str) -> Option<&'static str> {
        let writes = self.mode == OrchestratorMode::FullDelegation && name == "gentle-ai-worker";
        (writes && !has_surfaces(task)).then_some(NO_SURFACES)
    }
}

/// Whether `task` lists files or narrow globs of the repository, and nothing
/// wider, under the heading of Gentle Shell's workers.
fn has_surfaces(task: &str) -> bool {
    let mut lines = task.lines().map(str::trim);
    if !lines.any(|line| line.eq_ignore_ascii_case("## Allowed edit surfaces")) {
        return false;
    }
    let listed = lines.take_while(|line| !line.starts_with('#'));
    let mut listed = listed.filter(|line| !line.is_empty()).peekable();
    let is_narrow = |line: &str| {
        let path = line.trim_start_matches(['-', '*', '+']).trim_start();
        // A glob that starts the line isn't a list's mark.
        let path = if line.starts_with("**") { line } else { path };
        let path = path.trim_matches('`');
        let first = path.trim_start_matches("./");
        let leaves = path.split(['/', '\\']).any(|part| part == "..");
        !leaves
            && !path.starts_with(['/', '~'])
            && !["", ".", "..", "*", "**", "**/*"].contains(&first)
    };
    listed.peek().is_some() && listed.all(is_narrow)
}
