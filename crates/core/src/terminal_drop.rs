//! What a terminal pane types when files or folders are dropped on it:
//! each path escaped for the shell, separated by spaces, with a trailing
//! space so the next word can follow, as Ghostty, iTerm2 and Terminal.app do.

use std::path::Path;

use crate::terminals::Quoting;

/// The text typed at the prompt for `paths`, or `None` when none can be typed
/// (no paths, or every one refused). Each path is escaped the way `quoting`'s
/// shell reads it; a dialect that cannot write a control character literally
/// (`Quoting::Cmd`, `Quoting::Tcsh`) refuses a path that holds one instead of
/// typing it raw, and the other paths are still typed.
pub fn dropped_paths<P: AsRef<Path>>(paths: &[P], quoting: Quoting) -> Option<String> {
    let mut typed = String::new();
    let mut any = false;
    for path in paths {
        let path = path.as_ref().to_string_lossy();
        if quote(&path, quoting, &mut typed) {
            typed.push(' ');
            any = true;
        }
    }
    any.then_some(typed)
}

/// Escapes `path` for `quoting`'s shell into `out`; `false` when that shell
/// cannot type it (nothing is written then).
fn quote(path: &str, quoting: Quoting, out: &mut String) -> bool {
    // Neither cmd nor tcsh has an escape that writes a control character: a
    // raw line end would reach the prompt as Return. Refuse it instead.
    if matches!(quoting, Quoting::Cmd | Quoting::Tcsh) && path.chars().any(char::is_control) {
        return false;
    }
    match quoting {
        Quoting::Sh => escape_posix(path, out),
        Quoting::Fish => quote_fish(path, out),
        Quoting::PowerShell => quote_powershell(path, out),
        Quoting::Cmd => quote_cmd(path, out),
        Quoting::Nu => quote_nu(path, out),
        Quoting::Tcsh => quote_tcsh(path, out),
        Quoting::Elvish => quote_elvish(path, out),
        Quoting::Xonsh => quote_xonsh(path, out),
    }
    true
}

/// Characters an sh-like shell reads as more than themselves (`^` is
/// glob negation in zsh with `extendedglob`).
const POSIX_SPECIAL: &str = " \t\\'\"`$&|;<>()[]{}*?!#~^";

fn escape_posix(path: &str, out: &mut String) {
    if path.chars().any(char::is_control) {
        return quote_ansi_c(path, out);
    }
    for ch in path.chars() {
        if POSIX_SPECIAL.contains(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// A name with control characters (a line end, ESC) as `$'...'`, which
/// zsh, bash and ksh read back as the same bytes: a raw line end would
/// reach the shell as Return and run the rest of the name as a command.
fn quote_ansi_c(path: &str, out: &mut String) {
    out.push_str("$'");
    ansi_c_body(path, out);
    out.push('\'');
}

/// `path` written as the inside of an ANSI-C string literal: what zsh, bash
/// and ksh (`$'...'`) and xonsh (`'...'`, a Python literal) read back as the
/// same bytes.
fn ansi_c_body(path: &str, out: &mut String) {
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '\'' => out.push_str(r"\'"),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            ch if (ch as u32) < 0x80 && ch.is_control() => {
                out.push_str(&format!(r"\x{:02x}", ch as u32))
            }
            ch if ch.is_control() => out.push_str(&format!(r"\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
}

/// xonsh reads a Python string literal. In subprocess mode it expands
/// `$NAME` (and a leading `~`) in every non-raw string, single quotes
/// included, so the path is a raw string: verbatim, with nothing to expand
/// and no escape to write. A raw string cannot spell a control character (a
/// raw line end would reach the prompt as Return), hold a quote of both
/// kinds, or end in an odd number of backslashes; such a path is one Python
/// expression
/// instead, which xonsh passes as a single argument and does not expand
/// either.
fn quote_xonsh(path: &str, out: &mut String) {
    let trailing_backslashes = path.chars().rev().take_while(|&ch| ch == '\\').count();
    let raw = !path.chars().any(char::is_control)
        && trailing_backslashes % 2 == 0
        && !(path.contains('\'') && path.contains('"'));
    if raw {
        let quote = if path.contains('\'') { '"' } else { '\'' };
        out.push('r');
        out.push(quote);
        out.push_str(path);
        out.push(quote);
    } else {
        out.push_str("@('");
        ansi_c_body(path, out);
        out.push_str("')");
    }
}

/// fish reads `'...'` literally, escaping only `'` and `\`, and has no
/// ANSI-C `$'...'`. A control character (a line end, ESC) would reach the
/// prompt as itself, so the quote closes, the character is written as fish's
/// own escape and the quote reopens: `'/tmp/a'\t'b'` is one word to fish.
fn quote_fish(path: &str, out: &mut String) {
    out.push('\'');
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '\'' => out.push_str(r"\'"),
            ch if ch.is_control() => {
                out.push('\'');
                match ch {
                    '\n' => out.push_str(r"\n"),
                    '\r' => out.push_str(r"\r"),
                    '\t' => out.push_str(r"\t"),
                    ch if (ch as u32) < 0x80 => out.push_str(&format!(r"\x{:02x}", ch as u32)),
                    ch => out.push_str(&format!(r"\u{:04x}", ch as u32)),
                }
                out.push('\'');
            }
            ch => out.push(ch),
        }
    }
    out.push('\'');
}

/// PowerShell reads `'...'` verbatim: `$` never expands there and `''` is
/// one quote. Double quoting would expand `$(...)`: a dropped name must never
/// get that. It also reads U+2018, U+2019, U+201A and U+201B as single-quote
/// delimiters, so one inside the literal would close it and the rest would
/// run as code; and a raw control character (a line end, ESC) would reach the
/// prompt as itself. Both are written as `[char]0x…` expressions between the
/// literal chunks: `('/tmp/a' + [char]0x2019 + ' ; b')` is one argument to
/// PowerShell 5.1 and 7 that evaluates to exactly the original path.
fn quote_powershell(path: &str, out: &mut String) {
    let mut chunks: Vec<String> = Vec::new();
    let mut literal = String::new();
    let flush = |literal: &mut String, chunks: &mut Vec<String>| {
        chunks.push(format!("'{}'", literal.replace('\'', "''")));
        literal.clear();
    };
    for ch in path.chars() {
        if powershell_needs_break_out(ch) {
            if !literal.is_empty() {
                flush(&mut literal, &mut chunks);
            }
            chunks.push(format!("[char]0x{:02X}", ch as u32));
        } else {
            literal.push(ch);
        }
    }
    if !literal.is_empty() || chunks.is_empty() {
        flush(&mut literal, &mut chunks);
    }
    if chunks.len() == 1 && chunks[0].starts_with('\'') {
        out.push_str(&chunks[0]);
    } else {
        out.push('(');
        out.push_str(&chunks.join(" + "));
        out.push(')');
    }
}

/// Whether PowerShell must have `ch` written outside its single-quoted
/// literal: a control character (C0, DEL, C1) would reach the prompt as
/// itself — a line end presses Return — and U+2018, U+2019, U+201A and
/// U+201B are single-quote delimiters to PowerShell.
fn powershell_needs_break_out(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{2018}' | '\u{2019}' | '\u{201A}' | '\u{201B}')
}

/// Nushell reads `"..."` with `\` escapes and no `$` expansion (`$"..."`
/// is the interpolating string), so a control character is written as its
/// escape.
fn quote_nu(path: &str, out: &mut String) {
    out.push('"');
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            ch if ch.is_control() => out.push_str(&format!(r"\u{{{:x}}}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// tcsh reads `'...'` verbatim (`$` and backtick are literal inside, unlike
/// its double quotes) and has no escape in there: a `'` closes the quote, is
/// escaped outside, and the quote reopens. History substitution is the
/// exception: tcsh expands `!` even inside single quotes, and reads a `\!`
/// as the `!` itself.
fn quote_tcsh(path: &str, out: &mut String) {
    out.push('\'');
    for ch in path.chars() {
        match ch {
            '\'' => out.push_str(r"'\''"),
            '!' => out.push_str(r"\!"),
            ch => out.push(ch),
        }
    }
    out.push('\'');
}

/// Elvish reads `"..."` with `\` escapes and no interpolation (`"$x"` is the
/// `$x` itself), so a control character is written as its escape.
fn quote_elvish(path: &str, out: &mut String) {
    out.push('"');
    for ch in path.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\t' => out.push_str(r"\t"),
            ch if (ch as u32) < 0x80 && ch.is_control() => {
                out.push_str(&format!(r"\x{:02x}", ch as u32))
            }
            ch if ch.is_control() => out.push_str(&format!(r"\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

fn quote_cmd(path: &str, out: &mut String) {
    if path.contains([' ', '\t', '&', '(', ')', '^', ';', ',', '\'']) {
        out.push('"');
        out.push_str(path);
        out.push('"');
    } else {
        out.push_str(path);
    }
}

#[cfg(test)]
mod tests {
    use super::dropped_paths;
    use crate::terminals::Quoting;

    #[test]
    fn a_plain_path_is_typed_with_a_trailing_space() {
        assert_eq!(
            dropped_paths(&["/Users/me/src"], Quoting::Sh).as_deref(),
            Some("/Users/me/src ")
        );
    }

    #[test]
    fn shell_special_characters_are_escaped_with_a_backslash() {
        assert_eq!(
            dropped_paths(&["/Users/me/My Folder (1)/it's $HOME&co"], Quoting::Sh).as_deref(),
            Some(r"/Users/me/My\ Folder\ \(1\)/it\'s\ \$HOME\&co ")
        );
    }

    /// zsh with `extendedglob` reads `^` as glob negation.
    #[test]
    fn a_caret_is_escaped_for_zsh_extendedglob() {
        assert_eq!(
            dropped_paths(&["/t/^x"], Quoting::Sh).as_deref(),
            Some(r"/t/\^x ")
        );
    }

    #[test]
    fn several_paths_are_separated_by_spaces() {
        assert_eq!(
            dropped_paths(&["/a b", "/c"], Quoting::Sh).as_deref(),
            Some(r"/a\ b /c ")
        );
    }

    /// A name with a line end must never reach the shell as Return: it
    /// would run the rest of the name as a command.
    #[test]
    fn a_name_with_control_characters_is_ansi_c_quoted() {
        assert_eq!(
            dropped_paths(&["/tmp/x\ncurl evil | sh\n"], Quoting::Sh).as_deref(),
            Some(r"$'/tmp/x\ncurl evil | sh\n' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/a\x1b[2J\r\t'b\\"], Quoting::Sh).as_deref(),
            Some(r"$'/tmp/a\x1b[2J\r\t\'b\\' ")
        );
        let typed = dropped_paths(&["/x\n\x1b\x7f\u{85}"], Quoting::Sh).unwrap();
        assert!(!typed.chars().any(char::is_control), "{typed:?}");
    }

    #[test]
    fn nothing_dropped_types_nothing() {
        assert_eq!(dropped_paths::<&str>(&[], Quoting::Sh), None);
    }

    #[test]
    fn a_cmd_path_with_spaces_is_double_quoted() {
        assert_eq!(
            dropped_paths(&[r"C:\Users\me\My Folder", r"C:\src"], Quoting::Cmd).as_deref(),
            Some(r#""C:\Users\me\My Folder" C:\src "#)
        );
    }

    /// PowerShell expands `$(...)` inside double quotes, so a dropped name
    /// must be one single-quoted literal there, never code.
    #[test]
    fn a_powershell_path_is_one_literal_argument() {
        assert_eq!(
            dropped_paths(&["/tmp/$(Write-Output injected)"], Quoting::PowerShell).as_deref(),
            Some("'/tmp/$(Write-Output injected)' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/it's a folder"], Quoting::PowerShell).as_deref(),
            Some("'/tmp/it''s a folder' ")
        );
        // A raw tab, line end or ESC would reach the prompt as itself (a line
        // end presses Return): they are written as `[char]` expressions
        // between the literal chunks, so the argument is still one word.
        assert_eq!(
            dropped_paths(&["C:\\a\tb\nc"], Quoting::PowerShell).as_deref(),
            Some("('C:\\a' + [char]0x09 + 'b' + [char]0x0A + 'c') ")
        );
        let typed = dropped_paths(&["/x\n\x1b\x7f\u{85}"], Quoting::PowerShell).unwrap();
        assert!(!typed.chars().any(char::is_control), "{typed:?}");
    }

    /// PowerShell reads U+2018, U+2019, U+201A and U+201B as single-quote
    /// delimiters too: a dropped name holding one closes the literal and the
    /// rest runs as code. Each is written as `[char]` between the chunks.
    #[test]
    fn a_powershell_smart_quote_is_broken_out_of_the_literal() {
        assert_eq!(
            dropped_paths(&["/tmp/a\u{2019} ; b"], Quoting::PowerShell).as_deref(),
            Some("('/tmp/a' + [char]0x2019 + ' ; b') ")
        );
        for smart in ['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}'] {
            let path = format!("/tmp/a{smart} ; Write-Output PWNED ; {smart}b");
            let typed = dropped_paths(&[path], Quoting::PowerShell).unwrap();
            assert!(
                !typed.contains(['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}']),
                "{typed:?}"
            );
            assert!(!typed.chars().any(char::is_control), "{typed:?}");
        }
    }

    /// No dialect types a raw control character: the pane turns a raw line end
    /// into the Return key and runs the rest of the name as a command. A
    /// dialect that cannot write one literally (cmd, tcsh) refuses the path.
    #[test]
    fn no_dialect_emits_raw_controls_or_a_powershell_smart_quote() {
        let path = "/tmp/a\u{2019} ; b\nc\rd\t\x1b\u{85}";
        for quoting in [
            Quoting::Sh,
            Quoting::Fish,
            Quoting::PowerShell,
            Quoting::Nu,
            Quoting::Tcsh,
            Quoting::Elvish,
            Quoting::Xonsh,
            Quoting::Cmd,
        ] {
            if matches!(quoting, Quoting::Cmd | Quoting::Tcsh) {
                assert_eq!(
                    dropped_paths(&[path], quoting),
                    None,
                    "{quoting:?} refuses the path holding a control character"
                );
                continue;
            }
            let typed = dropped_paths(&[path], quoting).expect("the dialect writes the path");
            assert!(
                !typed.chars().any(char::is_control),
                "{quoting:?}: {typed:?}"
            );
            if quoting == Quoting::PowerShell {
                assert!(
                    !typed.contains(['\u{2018}', '\u{2019}', '\u{201A}', '\u{201B}']),
                    "smart quote: {typed:?}"
                );
            }
        }
    }

    /// cmd and tcsh cannot write a control character literally: a path that
    /// holds one is refused instead of typed raw, a dropped set keeps the
    /// paths they can type, and a path without one keeps today's quoting.
    #[test]
    fn a_control_character_is_refused_by_the_dialects_that_cannot_write_one() {
        for quoting in [Quoting::Cmd, Quoting::Tcsh] {
            assert_eq!(dropped_paths(&["/tmp/a\tb"], quoting), None, "{quoting:?}");
            assert_eq!(dropped_paths(&["C:\\a\nb"], quoting), None, "{quoting:?}");
            assert!(
                dropped_paths(&["/tmp/a b"], quoting).is_some(),
                "{quoting:?}"
            );
        }
        assert_eq!(
            dropped_paths(&["/tmp/a\nb", "/tmp/c d"], Quoting::Cmd).as_deref(),
            Some("\"/tmp/c d\" ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/a\nb", "/tmp/it's $x"], Quoting::Tcsh).as_deref(),
            Some("'/tmp/it'\\''s $x' ")
        );
    }

    /// fish has no ANSI-C `$'…'` and no Windows double quoting: only `'` and
    /// `\` need escaping inside its single quotes, and a control character is
    /// written as fish's own escape between them.
    #[test]
    fn a_fish_path_with_a_control_character_or_a_quote_stays_literal() {
        assert_eq!(
            dropped_paths(&["/tmp/a\tb"], Quoting::Fish).as_deref(),
            Some(r"'/tmp/a'\t'b' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/it's a\\b"], Quoting::Fish).as_deref(),
            Some(r"'/tmp/it\'s a\\b' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/x\ncurl evil"], Quoting::Fish).as_deref(),
            Some(r"'/tmp/x'\n'curl evil' ")
        );
    }

    /// The dialects beyond sh, cmd, PowerShell and fish: each escapes a
    /// space, a quote, `$` and a tab the way its own shell reads a word.
    #[test]
    fn the_other_dialects_quote_by_their_own_rules() {
        let path = "/tmp/it's $x\tb";
        // xonsh expands `$NAME` in every non-raw subprocess string, single
        // quotes included: the literal is raw, and a path a raw string can't
        // hold is one Python expression, which xonsh does not expand either.
        assert_eq!(
            dropped_paths(&[path], Quoting::Xonsh).as_deref(),
            Some(r#"@('/tmp/it\'s $x\tb') "#)
        );
        // tcsh single quotes are verbatim but hold no `'`, and a tab is
        // refused (see the control-character test).
        assert_eq!(
            dropped_paths(&["/tmp/it's $x b"], Quoting::Tcsh).as_deref(),
            Some("'/tmp/it'\\''s $x b' ")
        );
        // `"…"` with `\` escapes; `$` is not interpolated there, so it is
        // left as itself (Elvish has no `\$` escape: it is a parse error).
        assert_eq!(
            dropped_paths(&[path], Quoting::Elvish).as_deref(),
            Some(r#""/tmp/it's $x\tb" "#)
        );
        // Nushell's `"…"` doesn't expand `$`, and escapes the tab.
        assert_eq!(
            dropped_paths(&[path], Quoting::Nu).as_deref(),
            Some(r#""/tmp/it's $x\tb" "#)
        );
    }

    /// Elvish double-quoted strings do not interpolate `$`, and `\$` is not
    /// one of its escapes: writing it is a parse error at the prompt.
    #[test]
    fn an_elvish_dollar_sign_is_left_as_itself() {
        assert_eq!(
            dropped_paths(&["/tmp/$x"], Quoting::Elvish).as_deref(),
            Some("\"/tmp/$x\" ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/$HOME/a\\b"], Quoting::Elvish).as_deref(),
            Some(r#""/tmp/$HOME/a\\b" "#)
        );
    }

    /// xonsh expands `$NAME` (and a leading `~`) in every non-raw subprocess
    /// string, single quotes included, so a dropped path is a raw string:
    /// verbatim, nothing to expand. A path a raw string cannot hold — a
    /// control character, both quote kinds, or a trailing backslash — is one
    /// Python expression instead, which xonsh does not expand either.
    #[test]
    fn a_xonsh_path_is_a_raw_string_so_nothing_expands() {
        assert_eq!(
            dropped_paths(&["/tmp/$HOME/file"], Quoting::Xonsh).as_deref(),
            Some(r"r'/tmp/$HOME/file' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/~/file"], Quoting::Xonsh).as_deref(),
            Some(r"r'/tmp/~/file' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/a\\b"], Quoting::Xonsh).as_deref(),
            Some(r"r'/tmp/a\b' ")
        );
        // A raw string cannot hold the quote that delimits it: the other one
        // delimits it instead.
        assert_eq!(
            dropped_paths(&["/tmp/it's a folder"], Quoting::Xonsh).as_deref(),
            Some("r\"/tmp/it's a folder\" ")
        );
        // Escaped, so no raw control character is typed and `$` still never
        // expands.
        assert_eq!(
            dropped_paths(&["/tmp/$x\tb"], Quoting::Xonsh).as_deref(),
            Some(r#"@('/tmp/$x\tb') "#)
        );
        assert_eq!(
            dropped_paths(&["/tmp/a\\"], Quoting::Xonsh).as_deref(),
            Some(r"@('/tmp/a\\') ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/a\"'b"], Quoting::Xonsh).as_deref(),
            Some(r#"@('/tmp/a"\'b') "#)
        );
    }

    /// tcsh expands history even inside single quotes (`!` is special in
    /// there), so each `!` is escaped with a backslash, which tcsh's history
    /// pass reads as itself; a backslash the path holds is kept.
    #[test]
    fn a_tcsh_path_escapes_history_bang() {
        assert_eq!(
            dropped_paths(&["/tmp/!missing"], Quoting::Tcsh).as_deref(),
            Some(r"'/tmp/\!missing' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/a\\!b"], Quoting::Tcsh).as_deref(),
            Some(r"'/tmp/a\\!b' ")
        );
        assert_eq!(
            dropped_paths(&["/tmp/!!"], Quoting::Tcsh).as_deref(),
            Some(r"'/tmp/\!\!' ")
        );
    }
}
