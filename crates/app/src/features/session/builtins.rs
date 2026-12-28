//! What submitting composer text does before it would reach Pi as a prompt:
//! Pi's own built-in commands (terminal-only over RPC, so the app runs them
//! through RPC calls), Gentle Shell commands the app shows natively, and the
//! window that gathers an extension command's `notify` output.

use std::time::{Duration, Instant};

use gentle_core::commands::Screen;
use gentle_core::transcript::NoticeLevel;

/// Pi built-ins the app runs itself, for the `/` menu and the palette: the
/// command's name and the key its description is drawn from
/// (`crates/core/locales`), since both menus are read in the interface language.
pub(super) const BUILTINS: &[(&str, &str)] = &[
    ("model", "session.builtins.model"),
    ("thinking", "session.builtins.thinking"),
    ("settings", "session.builtins.settings"),
    ("resume", "session.builtins.resume"),
    ("login", "session.builtins.login"),
    ("logout", "session.builtins.logout"),
    ("session", "session.builtins.session"),
    ("fork", "session.builtins.fork"),
    ("hotkeys", "session.builtins.hotkeys"),
    ("changelog", "session.builtins.changelog"),
    ("bug", "session.builtins.bug"),
    ("gentle:customize", "session.builtins.gentle_customize"),
    ("history", "session.builtins.history"),
    ("gentle:persona", "session.builtins.gentle_persona"),
    ("gentle:status", "session.builtins.gentle_status"),
    ("gentle:mode", "session.builtins.gentle_mode"),
    ("gentle:yolo", "session.builtins.gentle_yolo"),
    ("gentle:review-mode", "session.builtins.gentle_review_mode"),
    ("gentle:music", "session.builtins.gentle_music"),
    ("compact", "session.builtins.compact"),
    ("name", "session.builtins.name"),
    ("copy", "session.builtins.copy"),
    ("export", "session.builtins.export"),
    ("reload", "session.builtins.reload"),
    ("web", "session.builtins.web"),
    ("ui-template", "session.builtins.ui_template"),
    // The two names that end the session; both draw the same sentence.
    ("exit", "session.builtins.exit"),
    ("quit", "session.builtins.exit"),
];

/// The key `name`'s description is drawn from, when it is one of the app's own
/// commands; a command from the backend or an extension has its own sentence.
/// The commands still without a Desktop implementation are this crate's too:
/// the core names them and knows their key, `menu` carries it as the row's
/// description.
pub(crate) fn description_key(name: &str) -> Option<&'static str> {
    BUILTINS
        .iter()
        .find(|(builtin, _)| *builtin == name)
        .map(|(_, key)| *key)
        .or_else(|| gentle_core::commands::soon_key(name))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Builtin {
    /// `/compact [instructions]`.
    Compact(Option<String>),
    /// `/name <title>`; empty shows the current name.
    Name(String),
    Copy,
    /// `/export [path]`; no path asks with a save dialog.
    Export(Option<String>),
    Reload,
    /// `/web <url>`; opens the in-app browser on any http(s) page.
    Web(String),
    /// `/ui-template [name]`; no name opens the templates manager.
    UiTemplate(String),
    /// `/exit` or `/quit`: close this agent's pane and end its session, as
    /// the pane's × does.
    Exit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Submit {
    Builtin(Builtin),
    /// A Gentle Shell command whose UI is terminal-only: open the app's screen.
    Open(Screen),
    /// Send to Pi as typed.
    Prompt,
}

/// `/name args` → (`name`, `args` trimmed); `None` unless `text` is a slash command.
pub(super) fn split_command(text: &str) -> Option<(&str, &str)> {
    let rest = text.trim().strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    (!name.is_empty()).then_some((name, args.trim()))
}

pub(super) fn parse_builtin(text: &str) -> Option<Builtin> {
    let (name, args) = split_command(text)?;
    let args_opt = (!args.is_empty()).then(|| args.to_string());
    Some(match name {
        "compact" => Builtin::Compact(args_opt),
        "name" => Builtin::Name(args.to_string()),
        "copy" => Builtin::Copy,
        "export" => Builtin::Export(args_opt),
        "reload" => Builtin::Reload,
        "web" => Builtin::Web(args.to_string()),
        "ui-template" => Builtin::UiTemplate(args.to_string()),
        // With arguments it is not the bare command: it goes to the agent.
        "exit" | "quit" if args.is_empty() => Builtin::Exit,
        _ => return None,
    })
}

/// Built-ins first (as in Pi's terminal), then natively shown commands,
/// then everything else goes out as typed.
pub(super) fn classify(text: &str) -> Submit {
    if let Some(builtin) = parse_builtin(text) {
        return Submit::Builtin(builtin);
    }
    match text
        .trim()
        .strip_prefix('/')
        .and_then(gentle_core::commands::route)
    {
        Some(screen) => Submit::Open(screen),
        None => Submit::Prompt,
    }
}

/// How long after Pi answers a command its notices still count as its output
/// (extensions often notify right after their handler returns).
pub(super) const OUTPUT_GRACE: Duration = Duration::from_millis(1500);

/// The `notify` output of one extension command, gathered from sending it
/// until [`OUTPUT_GRACE`] after Pi reported it `handled`.
#[derive(Debug)]
pub(super) struct Capture {
    /// Matches Pi's reply to the request that started it.
    pub id: u64,
    /// The command as typed, the result card's title.
    pub command: String,
    pub notices: Vec<(NoticeLevel, String)>,
    replied: Option<Instant>,
}

impl Capture {
    pub(super) fn new(id: u64, command: &str) -> Self {
        Self {
            id,
            command: command.trim().to_string(),
            notices: Vec::new(),
            replied: None,
        }
    }

    /// Whether a notice arriving at `now` belongs to this command.
    fn accepts(&self, now: Instant) -> bool {
        self.replied
            .is_none_or(|at| now.saturating_duration_since(at) < OUTPUT_GRACE)
    }

    /// Keep `message` if it arrived inside the window; false otherwise.
    pub(super) fn offer(&mut self, level: NoticeLevel, message: &str, now: Instant) -> bool {
        if !self.accepts(now) {
            return false;
        }
        self.notices.push((level, message.to_string()));
        true
    }

    /// Pi answered the command at `now`: the grace window starts.
    pub(super) fn replied(&mut self, now: Instant) {
        self.replied.get_or_insert(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_parse_name_and_arguments() {
        assert_eq!(
            parse_builtin("/name foo bar"),
            Some(Builtin::Name("foo bar".into()))
        );
        assert_eq!(parse_builtin("/name"), Some(Builtin::Name(String::new())));
        assert_eq!(parse_builtin("/compact"), Some(Builtin::Compact(None)));
        assert_eq!(
            parse_builtin("/web http://localhost:3000"),
            Some(Builtin::Web("http://localhost:3000".into()))
        );
        assert_eq!(
            parse_builtin("  /compact   keep the API notes "),
            Some(Builtin::Compact(Some("keep the API notes".into())))
        );
        assert_eq!(
            parse_builtin("/compact\nkeep the API notes"),
            Some(Builtin::Compact(Some("keep the API notes".into())))
        );
        assert_eq!(parse_builtin("/copy"), Some(Builtin::Copy));
        assert_eq!(parse_builtin("/export"), Some(Builtin::Export(None)));
        assert_eq!(
            parse_builtin("/export ~/a.html"),
            Some(Builtin::Export(Some("~/a.html".into())))
        );
        assert_eq!(parse_builtin("/reload"), Some(Builtin::Reload));
        // The two names that end the session.
        assert_eq!(parse_builtin("/exit"), Some(Builtin::Exit));
        assert_eq!(parse_builtin("/quit"), Some(Builtin::Exit));
        // Not built-ins: other names, prefixes of them, plain text.
        assert_eq!(parse_builtin("/compacting"), None);
        assert_eq!(parse_builtin("/gentle:doctor"), None);
        assert_eq!(parse_builtin("compact"), None);
        assert_eq!(parse_builtin("/"), None);
        // Plain `exit` is a prompt, and a command with arguments is not the
        // bare command: both go to the agent.
        assert_eq!(parse_builtin("exit"), None);
        assert_eq!(parse_builtin("quit"), None);
        assert_eq!(parse_builtin("/exit now"), None);
        assert_eq!(parse_builtin("/quit now"), None);
    }

    #[test]
    fn exit_and_quit_are_listed_with_a_description() {
        assert_eq!(description_key("exit"), Some("session.builtins.exit"));
        assert_eq!(description_key("quit"), Some("session.builtins.exit"));
    }

    #[test]
    fn submits_try_builtins_then_native_screens_then_pi() {
        assert_eq!(
            classify("/compact"),
            Submit::Builtin(Builtin::Compact(None))
        );
        assert_eq!(classify("/model"), Submit::Open(Screen::Model));
        assert_eq!(classify("/thinking"), Submit::Open(Screen::Thinking));
        assert_eq!(classify("/settings"), Submit::Open(Screen::Settings));
        assert_eq!(classify("/resume"), Submit::Open(Screen::Resume));
        assert_eq!(classify("/login"), Submit::Open(Screen::Login));
        assert_eq!(classify("/logout"), Submit::Open(Screen::Logout));
        assert_eq!(classify("/session"), Submit::Open(Screen::SessionInfo));
        assert_eq!(classify("/fork"), Submit::Open(Screen::Fork));
        assert_eq!(classify("/hotkeys"), Submit::Open(Screen::Hotkeys));
        assert_eq!(classify("/changelog"), Submit::Open(Screen::Changelog));
        assert_eq!(classify("/bug"), Submit::Open(Screen::Bug));
        assert_eq!(classify("/bug a problem"), Submit::Open(Screen::Bug));
        assert_eq!(classify("/logout extra"), Submit::Prompt);
        assert_eq!(classify("/resume extra"), Submit::Prompt);
        assert_eq!(classify("/gentle:usage"), Submit::Open(Screen::Usage));
        assert_eq!(classify("/gentle:profiles"), Submit::Open(Screen::Profiles));
        // With arguments the profiles command works over RPC.
        assert_eq!(classify("/gentle:profiles export mine"), Submit::Prompt);
        assert_eq!(classify("/gentle:doctor"), Submit::Prompt);
        assert_eq!(classify("/unknown-thing"), Submit::Prompt);
        assert_eq!(classify("hello /compact"), Submit::Prompt);
        // The commands that end the session run here, never as a prompt.
        assert_eq!(classify("/exit"), Submit::Builtin(Builtin::Exit));
        assert_eq!(classify("/quit"), Submit::Builtin(Builtin::Exit));
        assert_eq!(classify("exit"), Submit::Prompt);
        assert_eq!(classify("quit"), Submit::Prompt);
    }

    #[test]
    fn capture_keeps_notices_until_the_grace_after_the_reply() {
        let t0 = Instant::now();
        let mut capture = Capture::new(1, " /gentle:doctor ");
        assert_eq!(capture.command, "/gentle:doctor");
        // Before the reply, however long it takes.
        assert!(capture.offer(NoticeLevel::Info, "a", t0 + Duration::from_secs(30)));
        let replied = t0 + Duration::from_secs(31);
        capture.replied(replied);
        // A second reply does not extend the window.
        capture.replied(replied + Duration::from_secs(1));
        assert!(capture.offer(
            NoticeLevel::Warning,
            "b",
            replied + OUTPUT_GRACE - Duration::from_millis(1)
        ));
        assert!(!capture.offer(NoticeLevel::Info, "late", replied + OUTPUT_GRACE));
        assert_eq!(
            capture.notices,
            vec![
                (NoticeLevel::Info, "a".to_string()),
                (NoticeLevel::Warning, "b".to_string())
            ]
        );
    }
}
