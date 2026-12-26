//! Agents of two machines writing to each other through Gentle Shell's
//! intercom: how sessions and machines are called there, and what a failed
//! step means. The intercom itself is Gentle Shell's (its
//! `docs/intercom-peers.md`); `gentle-shell-server` runs it and the app shows
//! it.

/// The longest name the intercom takes, for a session or a machine.
const NAME_MOST: usize = 32;

/// What ends the name of every machine linked by its switch. It tells those
/// links from the ones a person made by hand, which are never touched, even
/// when nothing else is known about them.
const LINKED: &str = ".app";

/// What a session called `title` is called in the intercom: 1 to 32 letters,
/// digits, spaces, `.`, `_` and `-`, starting with a letter or digit, and
/// none of `taken`.
pub fn alias<'a>(title: &str, taken: impl IntoIterator<Item = &'a str> + Clone) -> String {
    let name = fitting(title, ' ', NAME_MOST).unwrap_or_else(|| "Session".into());
    let free = |name: &str| {
        !taken
            .clone()
            .into_iter()
            .any(|taken| taken.eq_ignore_ascii_case(name))
    };
    if free(&name) {
        return name;
    }
    (2..)
        .map(|n| {
            let end = format!(" {n}");
            format!("{}{end}", cut(&name, NAME_MOST - end.len()))
        })
        .find(|name| free(name))
        .expect("there is always another number")
}

/// What the machine whose tailnet name is `label` is called in the intercom of
/// the machine it is linked to. Two machines of a tailnet never share a label,
/// so a label too long to fit ends in a mark made from all of it.
pub fn machine_name(label: &str) -> String {
    let room = NAME_MOST - LINKED.len();
    let whole = fitting(label, '-', usize::MAX).unwrap_or_else(|| "machine".into());
    if whole.len() <= room {
        return format!("{whole}{LINKED}");
    }
    // FNV-1a, the same on every machine and version.
    let mark = whole.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |mark, byte| {
        (mark ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    let mark = format!("-{:08x}", mark >> 32);
    format!("{}{mark}{LINKED}", cut(&whole, room - mark.len()))
}

/// Whether a link to `name` was made by a machine's switch.
pub fn linked_here(name: &str) -> bool {
    name.len() > LINKED.len()
        && name.ends_with(LINKED)
        && fitting(name, '-', NAME_MOST).as_deref() == Some(name)
}

/// What a person calls the machine the intercom calls `name`.
pub fn plain_machine(name: &str) -> &str {
    let linked = linked_here(name).then(|| name.strip_suffix(LINKED));
    linked.flatten().unwrap_or(name)
}

/// `text` in the letters the intercom takes, accents left out and `gap` for
/// everything else, up to `most` of them; `None` when nothing is left.
fn fitting(text: &str, gap: char, most: usize) -> Option<String> {
    let mut name = String::new();
    for letter in text.chars() {
        let folded = crate::command_center::plain(&letter.to_string());
        let folded = if letter.is_uppercase() {
            folded.to_uppercase()
        } else {
            folded
        };
        for letter in folded.chars() {
            if letter.is_ascii_alphanumeric() || (!name.is_empty() && "._-".contains(letter)) {
                name.push(letter);
            } else if !name.is_empty() && !name.ends_with(gap) {
                name.push(gap);
            }
        }
    }
    let name = cut(&name, most);
    (!name.is_empty()).then(|| name.to_string())
}

fn cut(name: &str, most: usize) -> &str {
    name[..name.len().min(most)].trim_end_matches([' ', '-'])
}

/// Why two machines' agents can't write to each other. Each has one thing to
/// do about it, which the app says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// Its Gentle Shell can't be linked by a program: update it.
    OldShell,
    /// It has no tailnet address now, or it is on another tailnet.
    NoTailnet,
    /// Another program has the port.
    PortTaken,
    /// Its intercom doesn't start, or stopped and didn't come back.
    NotRunning,
    /// Its intercom runs and nothing arrives: a firewall drops the port.
    Firewall,
    /// There is no way to its address.
    Unreachable,
    /// Something else answers there.
    SomethingElse,
    /// The intercom a person started there isn't at its tailnet address.
    ByHandElsewhere,
    /// Its saved links can't be read or changed.
    Broken,
}

impl Failure {
    const ALL: [Self; 9] = [
        Self::OldShell,
        Self::NoTailnet,
        Self::PortTaken,
        Self::NotRunning,
        Self::Firewall,
        Self::Unreachable,
        Self::SomethingElse,
        Self::ByHandElsewhere,
        Self::Broken,
    ];

    /// How the relay names it.
    pub fn code(self) -> &'static str {
        match self {
            Self::OldShell => "old_shell",
            Self::NoTailnet => "no_tailnet",
            Self::PortTaken => "port_taken",
            Self::NotRunning => "not_running",
            Self::Firewall => "firewall",
            Self::Unreachable => "unreachable",
            Self::SomethingElse => "something_else",
            Self::ByHandElsewhere => "by_hand_elsewhere",
            Self::Broken => "broken",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|failure| failure.code() == code)
    }

    /// What `intercom serve` said when it ended before listening.
    pub fn of_serve(stderr: &str) -> Self {
        if stderr.contains("EADDRNOTAVAIL") {
            Self::NoTailnet
        } else if stderr.contains("EADDRINUSE") {
            Self::PortTaken
        } else {
            Self::NotRunning
        }
    }

    /// Why `intercom peers --check` didn't reach a machine whose own server
    /// says its intercom runs.
    pub fn of_check(reason: &str) -> Self {
        match reason {
            "timeout" => Self::Firewall,
            "refused" => Self::NotRunning,
            "certificate-mismatch" => Self::SomethingElse,
            _ => Self::Unreachable,
        }
    }
}

/// One of the two machines of a link: this computer, or the other one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Here,
    There,
}

/// What one machine's server says of a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    Off,
    Unfinished,
    On,
}

/// How a link stands on both machines together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Off,
    On,
    /// Being made or undone, or left halfway.
    Unfinished,
    /// On in one and gone from the other, so it is turned off there too.
    OnlyOn(Side),
}

pub fn link(here: Half, there: Half) -> Link {
    match (here, there) {
        (Half::On, Half::On) => Link::On,
        (Half::Off, Half::Off) => Link::Off,
        (Half::On, Half::Off) => Link::OnlyOn(Side::Here),
        (Half::Off, Half::On) => Link::OnlyOn(Side::There),
        _ => Link::Unfinished,
    }
}

/// The local socket of the intercom that already runs for this home, when that
/// is why `intercom serve` ended: the one a person started, which is used and
/// never stopped.
pub fn serves_already(stderr: &str) -> Option<&str> {
    let (_, socket) = stderr.split_once("already listening on ")?;
    socket.lines().next()
}

/// Whether the usage `gentle-shell intercom --help` prints is that of one a
/// program can link: asking an older one this way starts nothing.
pub fn can_be_linked(usage: &str) -> bool {
    usage.contains("intercom") && usage.contains("untrust")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(name: &str) -> bool {
        name.len() <= 32
            && name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name.trim() == name
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " ._-".contains(c))
    }

    #[test]
    fn a_link_being_made_is_never_taken_for_one_on_in_one_side() {
        assert_eq!(link(Half::On, Half::On), Link::On);
        assert_eq!(link(Half::Off, Half::Off), Link::Off);
        assert_eq!(link(Half::On, Half::Off), Link::OnlyOn(Side::Here));
        assert_eq!(link(Half::Off, Half::On), Link::OnlyOn(Side::There));
        for half in [Half::Off, Half::On, Half::Unfinished] {
            assert_eq!(link(half, Half::Unfinished), Link::Unfinished);
            assert_eq!(link(Half::Unfinished, half), Link::Unfinished);
        }
    }

    #[test]
    fn a_session_is_reached_by_its_title() {
        for (title, expected) in [
            ("Backend", "Backend"),
            ("Corrección del Árbol", "Correccion del Arbol"),
            ("  /fix: the \"login\" (again)!", "fix the login again"),
            ("feat/pay_v2.1", "feat pay_v2.1"),
            ("修正", "Session"),
            ("", "Session"),
            (
                "a title that goes on for far longer than an alias may",
                "a title that goes on for far lon",
            ),
        ] {
            let name = alias(title, []);
            assert_eq!(name, expected);
            assert!(valid(&name), "{name:?}");
        }
    }

    #[test]
    fn two_sessions_never_share_an_alias() {
        assert_eq!(alias("Backend", ["backend"]), "Backend 2");
        assert_eq!(alias("Backend", ["Backend", "Backend 2"]), "Backend 3");
        let long = "a title that goes on for far lon";
        let second = alias(long, [long]);
        assert_eq!(second, "a title that goes on for far l 2");
        assert!(valid(&second));
    }

    #[test]
    fn a_machine_linked_by_its_switch_is_told_from_one_linked_by_hand() {
        for (label, expected) in [
            ("mini", "mini.app"),
            ("Alan's MacBook Pro", "Alan-s-MacBook-Pro.app"),
            ("--evil", "evil.app"),
            ("fd7a:115c::2", "fd7a-115c-2.app"),
            ("", "machine.app"),
        ] {
            let name = machine_name(label);
            assert_eq!(name, expected);
            assert!(valid(&name) && !name.contains(' '), "{name:?}");
            assert!(linked_here(&name));
        }
        // Long labels that start the same are two machines.
        let long = |end: &str| format!("build-runner-for-the-billing-team-{end}");
        let (one, two) = (machine_name(&long("east")), machine_name(&long("west")));
        assert_ne!(one, two);
        assert_eq!(one, machine_name(&long("east")));
        for name in [one, two, machine_name(&"m".repeat(63))] {
            assert!(valid(&name) && linked_here(&name), "{name:?}");
        }
        for by_hand in ["mini", "app", ".app", "-x.app", "a b.app"] {
            assert!(!linked_here(by_hand), "{by_hand}");
        }
    }

    #[test]
    fn each_failure_is_told_apart() {
        for failure in Failure::ALL {
            assert_eq!(Failure::from_code(failure.code()), Some(failure));
        }
        assert_eq!(Failure::from_code("other"), None);
        for (said, expected) in [
            ("listen EADDRNOTAVAIL: 100.64.0.1", Failure::NoTailnet),
            ("listen EADDRINUSE: 100.64.0.1", Failure::PortTaken),
            ("anything else", Failure::NotRunning),
        ] {
            assert_eq!(Failure::of_serve(said), expected);
        }
        for (reason, expected) in [
            ("timeout", Failure::Firewall),
            ("refused", Failure::NotRunning),
            ("certificate-mismatch", Failure::SomethingElse),
            ("unreachable", Failure::Unreachable),
            ("no-certificate-pinned", Failure::Unreachable),
        ] {
            assert_eq!(Failure::of_check(reason), expected);
        }
        let said = "gentle-shell intercom: An intercom daemon is already listening on /tmp/x y\n";
        assert_eq!(serves_already(said), Some("/tmp/x y"));
        assert_eq!(serves_already("listen EADDRINUSE"), None);
    }

    #[test]
    fn a_gentle_shell_that_cannot_be_linked_is_told_by_its_usage() {
        assert!(can_be_linked(
            "gentle-shell intercom: unknown subcommand \"--help\" (expected serve, pair, link, unlink, peers, devices, revoke, trust or untrust)"
        ));
        assert!(!can_be_linked(
            "gentle-shell intercom: unknown subcommand \"--help\" (expected serve, pair, link, unlink, peers, devices or revoke)"
        ));
        assert!(!can_be_linked("Usage: pi [options]"));
    }
}
