//! Runs of steps: the tools an agent calls and the short notes it writes
//! between them fold into one line until a click shows them. While the turn
//! works on a run its line says what is going on ([`live_title`]); after, it
//! sums the run up ("Read 2 files · Ran 1 command").

use std::ops::Range;

use super::{Block, Item, ToolStatus, assistant_visible};

/// Past this many characters, what the agent wrote before calling a tool is
/// an answer to read, not a note on what it does next: it stays in view.
const NOTE_MAX: usize = 300;

/// What a tool step did, for a run's summary line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    Read,
    Search,
    Edit,
    Command,
    Delegate,
    Web,
    Other,
}

impl StepKind {
    /// The kind of the tool called `name`.
    pub fn of(name: &str) -> Self {
        match name {
            "read" => Self::Read,
            "grep" | "find" | "ls" => Self::Search,
            "edit" | "write" => Self::Edit,
            "bash" | "bash_background" | "monitor" | "codemode" => Self::Command,
            n if n.starts_with("subagent") => Self::Delegate,
            n if n.contains("search") => Self::Search,
            n if n.starts_with("web") || n.contains("fetch") || n.contains("browser") => Self::Web,
            _ => Self::Other,
        }
    }

    /// The catalog key naming `count` steps of this kind: the singular text
    /// for one, the plural otherwise. Each says where the count goes, so the
    /// sentence reads the way the language says it ("Read 2 files").
    pub fn label_key(self, count: usize) -> &'static str {
        let (one, other) = match self {
            Self::Read => ("session.steps.read.one", "session.steps.read.other"),
            Self::Search => ("session.steps.search.one", "session.steps.search.other"),
            Self::Edit => ("session.steps.edit.one", "session.steps.edit.other"),
            Self::Command => ("session.steps.command.one", "session.steps.command.other"),
            Self::Delegate => ("session.steps.delegate.one", "session.steps.delegate.other"),
            Self::Web => ("session.steps.web.one", "session.steps.web.other"),
            Self::Other => ("session.steps.tool.one", "session.steps.tool.other"),
        };
        if count == 1 { one } else { other }
    }

    /// The catalog key saying a step of this kind is at work, with a place
    /// for what it works on ("Reading {}").
    pub fn now_key(self) -> &'static str {
        match self {
            Self::Read => "session.steps.now.read",
            Self::Search => "session.steps.now.search",
            Self::Edit => "session.steps.now.edit",
            Self::Command => "session.steps.now.command",
            Self::Delegate => "session.steps.now.delegate",
            Self::Web => "session.steps.now.web",
            Self::Other => "session.steps.now.tool",
        }
    }
}

/// Whether `item` is a step that can hide in a run: a tool that runs or
/// finished well (a failed one stays in view), with no pictures to show,
/// and not the generative-UI tool, which is a live card of its own.
fn groupable(item: &Item) -> bool {
    match item {
        Item::Tool {
            name,
            status,
            images,
            ..
        } => *status != ToolStatus::Failed && images.is_empty() && name != crate::genui::TOOL,
        _ => false,
    }
}

/// Whether `item` is a message on the way to a tool: one still being
/// written, or one that called a tool and said little ([`NOTE_MAX`]).
fn note(item: &Item) -> bool {
    let Item::Assistant {
        blocks,
        streaming,
        error: None,
    } = item
    else {
        return false;
    };
    let written = |block: &Block| match block {
        Block::Text(text) => text.trim().chars().take(NOTE_MAX + 1).count(),
        _ => 0,
    };
    *streaming
        || (blocks.contains(&Block::ToolCall)
            && blocks.iter().map(written).sum::<usize>() <= NOTE_MAX)
}

/// Whether `item` can sit inside a run: a groupable step, a note on the way
/// to one, or an item that shows nothing.
fn in_run(item: &Item, thinking: bool) -> bool {
    groupable(item) || note(item) || !assistant_visible(item, thinking)
}

/// The first item of the stretch around `ix` a run could cover: what to
/// look at again when item `ix` changes.
pub fn run_floor(items: &[Item], ix: usize, thinking: bool) -> usize {
    items[..ix.min(items.len())]
        .iter()
        .rposition(|item| !in_run(item, thinking))
        .map_or(0, |i| i + 1)
}

/// Whether the turn, still `running`, is working on the run that ends
/// before item `end`: nothing came after it.
pub fn run_is_live(items: &[Item], end: usize, running: bool) -> bool {
    running && end == items.len()
}

/// The run around item `ix`, up to the first items around it that stay in
/// view (with `thinking` as shown or hidden). It starts at the message that
/// led to its first step, so its place holds from the moment the agent
/// starts writing. A live run ([`run_is_live`]) folds from its first
/// visible item; a finished one needs two steps, or a step with a note: one
/// step alone shows its own line, and notes alone show themselves.
pub fn step_run(items: &[Item], ix: usize, thinking: bool, running: bool) -> Option<Range<usize>> {
    if !in_run(items.get(ix)?, thinking) {
        return None;
    }
    let start = run_floor(items, ix, thinking);
    let end = items[ix..]
        .iter()
        .position(|item| !in_run(item, thinking))
        .map_or(items.len(), |i| ix + i);
    let members = &items[start..end];
    let steps = members.iter().filter(|item| groupable(item)).count();
    let shown = (members.iter())
        .filter(|item| assistant_visible(item, thinking))
        .count();
    let folds = if run_is_live(items, end, running) {
        shown > 0
    } else {
        steps > 0 && shown > 1
    };
    folds.then_some(start..end)
}

/// What a live run's line says is going on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveTitle {
    /// The agent's own words.
    Said(String),
    /// The step at this index.
    Step(usize),
}

/// The title of the live run `run`: the opening sentence of the agent's
/// latest note; without one, the heading of its latest thought (while
/// `thinking` shows); without either, its latest step. `None` while there
/// is nothing to name yet.
pub fn live_title(items: &[Item], run: Range<usize>, thinking: bool) -> Option<LiveTitle> {
    let said = |of: fn(&Block, bool) -> Option<String>| {
        items[run.clone()].iter().rev().find_map(|item| match item {
            Item::Assistant {
                blocks, streaming, ..
            } => blocks.iter().rev().find_map(|block| of(block, *streaming)),
            _ => None,
        })
    };
    said(|block, streaming| match block {
        Block::Text(text) => opening(text, streaming),
        _ => None,
    })
    .or_else(|| {
        let heading = |block: &Block, _| match block {
            Block::Thinking(text) => heading(text),
            _ => None,
        };
        thinking.then(|| said(heading)).flatten()
    })
    .map(LiveTitle::Said)
    .or_else(|| {
        let step = items[run.clone()].iter().rposition(groupable)?;
        Some(LiveTitle::Step(run.start + step))
    })
}

/// The first sentence of `text` as a title: no Markdown marks around it, no
/// closing stop. While the text is still `streaming`, only once the
/// sentence is over, so the title doesn't change letter by letter.
fn opening(text: &str, streaming: bool) -> Option<String> {
    let line_end = text.trim_start().split_once('\n');
    let line = line_end.map_or(text, |(line, _)| line).trim_start();
    let line = line.trim_start_matches(['#', '>', '-', '*', ' ']);
    let stop = line
        .char_indices()
        .find(|&(at, c)| {
            matches!(c, '.' | '!' | '?' | ':' | '…')
                && line[at + c.len_utf8()..].starts_with(char::is_whitespace)
        })
        .map(|(at, c)| at + c.len_utf8());
    if streaming && stop.is_none() && line_end.is_none() {
        return None;
    }
    let sentence = &line[..stop.unwrap_or(line.len())];
    let sentence = sentence.replace("**", "").replace('`', "");
    let sentence = sentence.trim().trim_end_matches(['.', ':', '…']).trim_end();
    (!sentence.is_empty()).then(|| sentence.to_string())
}

/// The last line of `text` that is only a bold heading, as reasoning
/// summaries write them ("**Checking the scroll**").
fn heading(text: &str) -> Option<String> {
    text.lines().rev().find_map(|line| {
        let inner = line.trim().strip_prefix("**")?.strip_suffix("**")?.trim();
        (!inner.is_empty() && !inner.contains("**")).then(|| inner.to_string())
    })
}

/// What the steps in `run` did, counted by kind in first-seen order.
pub fn run_summary(items: &[Item], run: Range<usize>) -> Vec<(StepKind, usize)> {
    let mut counts: Vec<(StepKind, usize)> = Vec::new();
    for item in &items[run] {
        let Item::Tool { name, .. } = item else {
            continue;
        };
        let kind = StepKind::of(name);
        match counts.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((kind, 1)),
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Block;
    use serde_json::json;

    fn tool(name: &str, status: ToolStatus) -> Item {
        Item::Tool {
            call_id: name.into(),
            name: name.into(),
            args: json!({}),
            status,
            output: String::new(),
            images: Vec::new(),
            details: json!({}),
            duration_ms: None,
        }
    }

    fn done(name: &str) -> Item {
        tool(name, ToolStatus::Done)
    }

    /// A finished assistant message that only called tools: shows nothing.
    fn calls() -> Item {
        Item::Assistant {
            blocks: vec![Block::ToolCall],
            streaming: false,
            error: None,
        }
    }

    fn answer(text: &str) -> Item {
        Item::Assistant {
            blocks: vec![Block::Text(text.into())],
            streaming: false,
            error: None,
        }
    }

    /// A finished message that said `text` and called a tool.
    fn noted(text: &str) -> Item {
        Item::Assistant {
            blocks: vec![Block::Text(text.into()), Block::ToolCall],
            streaming: false,
            error: None,
        }
    }

    fn writing(blocks: Vec<Block>) -> Item {
        Item::Assistant {
            blocks,
            streaming: true,
            error: None,
        }
    }

    fn thought(text: &str) -> Item {
        Item::Assistant {
            blocks: vec![Block::Thinking(text.into()), Block::ToolCall],
            streaming: false,
            error: None,
        }
    }

    fn said(text: &str) -> Option<LiveTitle> {
        Some(LiveTitle::Said(text.into()))
    }

    #[test]
    fn a_run_covers_the_steps_and_the_notes_between_them() {
        let items = [
            answer("looking"),
            calls(),
            done("read"),
            noted("Now the tests."),
            done("read"),
            thought("which file next?"),
            done("bash"),
            answer("done"),
        ];
        for thinking in [true, false] {
            for ix in 1..7 {
                assert_eq!(step_run(&items, ix, thinking, false), Some(1..7));
            }
            assert_eq!(step_run(&items, 0, thinking, false), None);
            assert_eq!(step_run(&items, 7, thinking, false), None);
            assert_eq!(step_run(&items, 8, thinking, false), None);
        }
    }

    #[test]
    fn what_stays_in_view_breaks_a_run() {
        let user = Item::User {
            text: "hi".into(),
            images: vec![],
        };
        let mut shot = done("browser");
        if let Item::Tool { images, .. } = &mut shot {
            images.push(crate::transcript::UserImage::new(
                "image/png",
                "AA==".into(),
            ));
        }
        let mut broken = noted("Trying.");
        if let Item::Assistant { error, .. } = &mut broken {
            *error = Some("overloaded".into());
        }
        for breaker in [
            answer("so far so good"),
            noted(&"a long answer ".repeat(30)),
            broken,
            user,
            shot,
            done(crate::genui::TOOL),
            tool("bash", ToolStatus::Failed),
        ] {
            let items = [
                done("read"),
                done("grep"),
                breaker,
                done("edit"),
                done("ls"),
            ];
            assert_eq!(step_run(&items, 0, true, false), Some(0..2));
            assert_eq!(step_run(&items, 1, true, false), Some(0..2));
            assert_eq!(step_run(&items, 2, true, false), None);
            assert_eq!(step_run(&items, 3, true, false), Some(3..5));
            assert_eq!(run_floor(&items, 4, true), 3);
        }
    }

    #[test]
    fn a_finished_run_needs_more_than_one_row_and_a_step() {
        let alone = [answer("a"), calls(), done("read"), calls(), answer("b")];
        assert_eq!(step_run(&alone, 2, true, false), None);
        let with_note = [noted("Reading it."), done("read"), answer("b")];
        assert_eq!(step_run(&with_note, 1, true, false), Some(0..2));
        // The step it announced failed: the note is all there is to say.
        let note_only = [
            noted("Reading it."),
            tool("read", ToolStatus::Failed),
            answer("b"),
        ];
        assert_eq!(step_run(&note_only, 0, true, false), None);
    }

    #[test]
    fn the_turn_works_on_the_last_run_from_its_first_row() {
        let start = [answer("a"), writing(vec![])];
        assert_eq!(step_run(&start, 1, true, true), Some(1..2));
        let step = [answer("a"), calls(), tool("read", ToolStatus::Running)];
        assert_eq!(step_run(&step, 2, true, true), Some(1..3));
        assert!(run_is_live(&step, 3, true));
        // Only what shows nothing: no line yet.
        assert_eq!(step_run(&step[..2], 1, true, true), None);
        // Settled, a step alone goes back to its own line.
        let settled = [answer("a"), calls(), done("read")];
        assert_eq!(step_run(&settled, 2, true, true), Some(1..3));
        assert_eq!(step_run(&settled, 2, true, false), None);
        // An answer after it ends the work on a run.
        let answered = [done("read"), done("read"), answer("b")];
        assert!(!run_is_live(&answered, 2, true));
    }

    #[test]
    fn a_live_title_is_the_latest_note_then_a_thought_then_the_step() {
        let mut items = vec![calls(), done("read"), tool("bash", ToolStatus::Running)];
        let title = |items: &[Item], thinking| live_title(items, 0..items.len(), thinking);
        assert_eq!(title(&items, true), Some(LiveTitle::Step(2)));
        items.push(thought(
            "**Reading**\n\nhmm\n\n**Checking the scroll**\n\nso",
        ));
        assert_eq!(title(&items, true), said("Checking the scroll"));
        assert_eq!(title(&items, false), Some(LiveTitle::Step(2)));
        items.push(noted("Voy a mirar `view.rs`. Después sigo."));
        items.push(done("read"));
        items.push(thought("**Something else**"));
        assert_eq!(title(&items, true), said("Voy a mirar view.rs"));
        // The next note takes over once its first sentence is written.
        items.push(writing(vec![Block::Text("Ahora los te".into())]));
        assert_eq!(title(&items, true), said("Voy a mirar view.rs"));
        items.push(writing(vec![Block::Text("Ahora los tests: ".into())]));
        assert_eq!(title(&items, true), said("Ahora los tests"));
        assert_eq!(live_title(&[writing(vec![])], 0..1, true), None);
    }

    #[test]
    fn a_title_reads_plain() {
        let title = |text| opening(text, false);
        assert_eq!(
            title("**Fix** the wheel\nThen"),
            Some("Fix the wheel".into())
        );
        assert_eq!(title("\n## Bump to 1.2.3!"), Some("Bump to 1.2.3!".into()));
        assert_eq!(title(" \n "), None);
    }

    #[test]
    fn a_summary_counts_steps_by_kind_in_first_seen_order() {
        let items = [
            done("read"),
            calls(),
            done("bash"),
            done("read"),
            done("web_search"),
            done("grep"),
            done("subagent_run"),
            done("web_fetch"),
            done("write"),
            done("todo"),
        ];
        assert_eq!(
            run_summary(&items, 0..items.len()),
            vec![
                (StepKind::Read, 2),
                (StepKind::Command, 1),
                (StepKind::Search, 2),
                (StepKind::Delegate, 1),
                (StepKind::Web, 1),
                (StepKind::Edit, 1),
                (StepKind::Other, 1),
            ]
        );
    }

    const KINDS: [StepKind; 7] = [
        StepKind::Read,
        StepKind::Search,
        StepKind::Edit,
        StepKind::Command,
        StepKind::Delegate,
        StepKind::Web,
        StepKind::Other,
    ];

    /// The label `code` gives `count` steps of this kind: the key the count
    /// picks, filled in as the app fills it.
    fn label_in(
        catalog: &crate::locale::Catalog,
        code: &str,
        kind: StepKind,
        count: usize,
    ) -> String {
        catalog
            .text(code, kind.label_key(count))
            .replace("{}", &count.to_string())
    }

    #[test]
    fn labels_read_as_sentences() {
        let catalog = crate::locale::Catalog::builtin();
        let label =
            |kind: StepKind, count: usize| label_in(&catalog, crate::locale::DEFAULT, kind, count);
        assert_eq!(label(StepKind::Read, 2), "Read 2 files");
        assert_eq!(label(StepKind::Read, 1), "Read 1 file");
        assert_eq!(label(StepKind::Search, 3), "Searched 3 times");
        assert_eq!(label(StepKind::Search, 1), "Searched 1 time");
        assert_eq!(label(StepKind::Edit, 1), "Edited 1 file");
        assert_eq!(label(StepKind::Command, 4), "Ran 4 commands");
        assert_eq!(label(StepKind::Command, 1), "Ran 1 command");
        assert_eq!(label(StepKind::Delegate, 2), "Delegated 2 tasks");
        assert_eq!(label(StepKind::Web, 1), "Fetched 1 page");
        assert_eq!(label(StepKind::Other, 2), "Used 2 tools");
    }

    #[test]
    fn every_step_kind_counts_in_every_language_instead_of_showing_its_key() {
        let catalog = crate::locale::Catalog::builtin();
        for language in crate::locale::LANGUAGES {
            for kind in KINDS {
                for key in [kind.label_key(1), kind.label_key(2), kind.now_key()] {
                    assert_ne!(
                        catalog.text(language.code(), key),
                        key,
                        "`{key}` in `{}`",
                        language.code()
                    );
                }
            }
        }
    }

    #[test]
    fn kinds_come_from_tool_names() {
        assert_eq!(StepKind::of("ls"), StepKind::Search);
        assert_eq!(StepKind::of("web_search"), StepKind::Search);
        assert_eq!(StepKind::of("browser"), StepKind::Web);
        assert_eq!(StepKind::of("fetch_url"), StepKind::Web);
        assert_eq!(StepKind::of("subagent_spawn"), StepKind::Delegate);
        assert_eq!(StepKind::of("monitor"), StepKind::Command);
        assert_eq!(StepKind::of("screen"), StepKind::Other);
    }
}
