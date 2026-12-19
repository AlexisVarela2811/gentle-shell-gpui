//! A Windows command line taken apart as Windows takes it apart, for an app
//! that starts itself again with the arguments it was given, exactly as they
//! came (quotes, spaces and all), rather than quoting them a second time.

/// What follows the program name in `command_line` (`GetCommandLineW`, the
/// whole line, program name included): a quoted name runs to the next quote,
/// any other to the first space or tab; the blanks after it go too.
pub fn arguments(command_line: &[u16]) -> &[u16] {
    let quote = u16::from(b'"');
    let blank = |c: &u16| *c == u16::from(b' ') || *c == u16::from(b'\t');
    let name_end = if command_line.first() == Some(&quote) {
        command_line[1..]
            .iter()
            .position(|&c| c == quote)
            .map_or(command_line.len(), |at| at + 2)
    } else {
        command_line
            .iter()
            .position(blank)
            .unwrap_or(command_line.len())
    };
    let rest = &command_line[name_end..];
    let start = rest.iter().position(|c| !blank(c)).unwrap_or(rest.len());
    &rest[start..]
}

/// The parameters of the copy started again: `marker` (which tells it not to
/// start again itself), then the arguments of `command_line` as they came.
/// The marker goes first: an argument left open at the end (a drive root
/// passed as `"C:\"`) would swallow one added after it.
pub fn relaunch_parameters(command_line: &[u16], marker: &str) -> Vec<u16> {
    let mut parameters: Vec<u16> = marker.encode_utf16().collect();
    let tail = arguments(command_line);
    if !tail.is_empty() {
        parameters.push(u16::from(b' '));
        parameters.extend_from_slice(tail);
    }
    parameters
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters(command_line: &str) -> String {
        let wide: Vec<u16> = command_line.encode_utf16().collect();
        String::from_utf16_lossy(&relaunch_parameters(&wide, "--again"))
    }

    #[test]
    fn the_arguments_go_along_exactly_as_they_came() {
        assert_eq!(
            parameters(
                r#""C:\Users\Ana Li\AppData\Local\Programs\Gentle Shell\gentle-shell-gpui.exe""#
            ),
            "--again"
        );
        assert_eq!(
            parameters(r#""C:\Program Files\G\gentle-shell-gpui.exe"   "#),
            "--again"
        );
        // A folder with spaces and a prompt with quotes, as `gsd` passes them.
        assert_eq!(
            parameters(
                r#""C:\G\gentle-shell-gpui.exe" --cwd "D:\My Projects\app" -p "say \"hi\"""#
            ),
            r#"--again --cwd "D:\My Projects\app" -p "say \"hi\"""#
        );
        // An unquoted program name ends at the first blank, a tab too.
        assert_eq!(
            parameters("gentle-shell-gpui.exe\t\"D:\\My Folder\""),
            "--again \"D:\\My Folder\""
        );
        assert_eq!(parameters("gentle-shell-gpui.exe"), "--again");
        // A drive root as the shell passes it stays as it came.
        assert_eq!(
            parameters(r#""C:\G\gentle-shell-gpui.exe" "C:\""#),
            r#"--again "C:\""#
        );
        // A program name whose quote never closes is all name.
        assert_eq!(
            parameters(r#""C:\G\gentle-shell-gpui.exe --cwd"#),
            "--again"
        );
        assert_eq!(parameters(""), "--again");
    }
}
