//! Pure rules for the folder explorer (oil.nvim style): which entries of a
//! directory show, in what order, for a filter, which folder a typed or
//! pasted absolute path names, and how a folder in a WSL distro reads.

use std::path::{Component, Path, PathBuf};

use crate::backend::Backend;

/// One directory entry as the explorer lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
}

/// The entries to show for `filter`: folders first, then files, each by name
/// (case-insensitive) while nothing is typed, or by fuzzy score otherwise.
/// Dotfiles stay hidden unless the filter itself starts with a dot.
pub fn visible(entries: &[Entry], filter: &str) -> Vec<Entry> {
    let query = filter.trim().to_lowercase();
    let hidden = query.starts_with('.');
    let mut shown: Vec<(usize, String, &Entry)> = entries
        .iter()
        .filter(|e| hidden == e.name.starts_with('.'))
        .filter_map(|e| {
            Some((
                crate::fuzzy::fuzzy_score(&query, &e.name)?,
                e.name.to_lowercase(),
                e,
            ))
        })
        .collect();
    shown.sort_by(|a, b| (!a.2.is_dir, a.0, &a.1).cmp(&(!b.2.is_dir, b.0, &b.1)));
    shown.into_iter().map(|(_, _, e)| e.clone()).collect()
}

/// The folder `typed` names when it is an absolute path rather than a
/// filter, as this computer reads it: a pasted `C:\a`, `\\server\share\a`
/// or `\\wsl.localhost\<distro>\a` on Windows (either slash, quoted as
/// "Copy as path" puts it), any `/a` elsewhere. On Windows a `/a` is a path
/// in `backend`'s WSL distro (`/mnt/c/a` is `C:\a`), and names nothing on
/// another backend. `windows` is whether this computer runs Windows.
pub fn typed_path(typed: &str, backend: &Backend, windows: bool) -> Option<String> {
    let typed = unquoted(typed);
    if !windows {
        return typed.starts_with('/').then(|| typed.to_string());
    }
    if typed.starts_with('/') && !typed.starts_with("//") {
        return matches!(backend, Backend::Wsl { .. }).then(|| backend.host_path(typed));
    }
    let unc =
        typed.len() > 2 && typed.starts_with(['\\', '/']) && typed[1..].starts_with(['\\', '/']);
    let mut chars = typed.chars();
    let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars
            .as_str()
            .strip_prefix(':')
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['\\', '/']));
    if !(unc || drive) {
        return None;
    }
    let path = typed.replace('/', r"\");
    // `C:` alone is the drive's current folder; its root is meant.
    Some(if path.len() == 2 { path + r"\" } else { path })
}

/// The folder `typed` names on a remote machine when it is a path rather
/// than a filter: `/a`, `~` or `~/a` (the machine's home), or a Windows
/// server's `C:\a` or `~\a`; with `/` between its parts, as the machine
/// reads it. In a path rooted with `/` a backslash stays: on Unix it is part
/// of a name.
pub fn typed_remote_path(typed: &str) -> Option<String> {
    let typed = unquoted(typed);
    let mut chars = typed.chars();
    let drive = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars
            .as_str()
            .strip_prefix(':')
            .is_some_and(|rest| rest.starts_with(['\\', '/']));
    if drive || typed.starts_with(r"~\") {
        return Some(typed.replace('\\', "/"));
    }
    typed.starts_with(['/', '~']).then(|| typed.to_string())
}

/// A typed path split for completing it: its folder (up to and with the
/// last `/`, or `\` in a Windows path; `~` alone is the home) and the start
/// of the entry it names there. `None` when it has no folder part.
pub fn typed_parent(typed: &str) -> Option<(&str, &str)> {
    if typed == "~" {
        return Some(("~", ""));
    }
    let rooted = typed.strip_prefix('~').unwrap_or(typed).starts_with('/');
    let at = typed.rfind(|c| c == '/' || (c == '\\' && !rooted))?;
    Some((&typed[..=at], &typed[at + 1..]))
}

/// `typed` trimmed, without the quotes "Copy as path" puts around it.
fn unquoted(typed: &str) -> &str {
    let typed = typed.trim();
    ['"', '\'']
        .iter()
        .find_map(|q| typed.strip_prefix(*q)?.strip_suffix(*q))
        .unwrap_or(typed)
        .trim()
}

/// One segment of the path the explorer shows: its label, and the folder
/// (as this computer reads it) a click on it goes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub label: String,
    pub path: String,
}

/// `dir`'s segments as this computer reads them, one crumb per folder:
/// the whole root first — `C:\` on Windows, `/` elsewhere — then each
/// folder. A drive prefix on its own (`C:`) is drive-relative: it names the
/// process's current folder on that drive rather than the drive's root, so
/// it never stands as a crumb of its own and merges with the root that
/// follows it.
pub fn local_crumbs(dir: &Path) -> Vec<Crumb> {
    let mut path = PathBuf::new();
    let mut crumbs = Vec::new();
    let mut components = dir.components().peekable();
    while let Some(component) = components.next() {
        path.push(component);
        let mut label = component.as_os_str().to_string_lossy().into_owned();
        if matches!(component, Component::Prefix(_))
            && matches!(components.peek(), Some(Component::RootDir))
        {
            components.next();
            path.push(Component::RootDir);
            label.push(std::path::MAIN_SEPARATOR);
        }
        crumbs.push(Crumb {
            label,
            path: path.to_string_lossy().into_owned(),
        });
    }
    crumbs
}

/// `dir`'s segments as `backend`'s WSL distro reads them, when `dir` is in
/// its share: the distro's name for its root (`/`), then each folder of the
/// Linux path, the way an editor attached to WSL shows it. `None` for any
/// other folder, whose own components show.
pub fn distro_crumbs(dir: &str, backend: &Backend) -> Option<Vec<Crumb>> {
    let Backend::Wsl { distro } = backend else {
        return None;
    };
    let linux = backend.distro_path(dir)?;
    let mut crumbs = vec![Crumb {
        label: distro.clone(),
        path: backend.host_path("/"),
    }];
    let mut at = String::new();
    for part in linux.split('/').filter(|part| !part.is_empty()) {
        at.push('/');
        at.push_str(part);
        crumbs.push(Crumb {
            label: part.to_string(),
            path: backend.host_path(&at),
        });
    }
    Some(crumbs)
}

/// `dir`'s segments as another machine reads it, one crumb per folder:
/// its root first (`/`, or a Windows server's drive `C:/` or share
/// `//server/share/`, whole), then each name between `/`s. A backslash in a
/// `/`-rooted folder is part of a name, never a separator
/// ([`crate::remote_path`]); in a Windows server's (which may report
/// `C:\Users\me`) it separates too, and the crumbs are spelled with `/`, as
/// [`crate::paths::absolute_folder`] does.
pub fn remote_crumbs(dir: &str) -> Vec<Crumb> {
    let path = crate::paths::normalize(dir);
    let share = path.strip_prefix("//").and_then(|rest| {
        let mut parts = rest.split('/').filter(|part| !part.is_empty());
        Some(format!("//{}/{}/", parts.next()?, parts.next()?))
    });
    let root = match (share, path.as_bytes()) {
        (Some(share), _) => share,
        (None, [drive, b':'] | [drive, b':', b'/', ..]) if drive.is_ascii_alphabetic() => {
            format!("{}/", &path[..2])
        }
        _ if dir.starts_with('/') => "/".into(),
        _ => String::new(),
    };
    let rest = path
        .strip_prefix(root.trim_end_matches('/'))
        .unwrap_or_default();
    let mut crumbs = Vec::new();
    let mut path = root.clone();
    if !root.is_empty() {
        crumbs.push(Crumb {
            label: root,
            path: path.clone(),
        });
    }
    for part in rest.split('/').filter(|part| !part.is_empty()) {
        if !path.is_empty() && !path.ends_with('/') {
            path.push('/');
        }
        path.push_str(part);
        crumbs.push(Crumb {
            label: part.to_string(),
            path: path.clone(),
        });
    }
    crumbs
}

#[cfg(test)]
mod tests {
    use super::{
        Crumb, Entry, distro_crumbs, local_crumbs, remote_crumbs, typed_parent, typed_path,
        typed_remote_path, visible,
    };
    use crate::backend::Backend;

    #[test]
    fn a_typed_path_splits_into_its_folder_and_what_completes_there() {
        assert_eq!(typed_parent("/home/ism"), Some(("/home/", "ism")));
        assert_eq!(typed_parent("/home/"), Some(("/home/", "")));
        assert_eq!(typed_parent("/"), Some(("/", "")));
        assert_eq!(typed_parent("~"), Some(("~", "")));
        assert_eq!(typed_parent("~/co"), Some(("~/", "co")));
        assert_eq!(typed_parent(r"C:\Us"), Some((r"C:\", "Us")));
        assert_eq!(typed_parent("src"), None);
        // In a `/` path a backslash is part of a name, not a separator.
        assert_eq!(typed_parent(r"/srv/a\b"), Some(("/srv/", r"a\b")));
        assert_eq!(typed_parent(r"~/a\b"), Some(("~/", r"a\b")));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_merges_its_drive_root_into_one_crumb() {
        let crumb = |label: &str, path: &str| Crumb {
            label: label.into(),
            path: path.into(),
        };
        // `C:` alone is drive-relative: it would go to the process's
        // current folder on that drive, not the drive's root.
        assert_eq!(
            local_crumbs(std::path::Path::new(r"C:\Users\me")),
            vec![
                crumb(r"C:\", r"C:\"),
                crumb("Users", r"C:\Users"),
                crumb("me", r"C:\Users\me"),
            ]
        );
        assert_eq!(
            local_crumbs(std::path::Path::new(r"E:\doc\repositorios")),
            vec![
                crumb(r"E:\", r"E:\"),
                crumb("doc", r"E:\doc"),
                crumb("repositorios", r"E:\doc\repositorios"),
            ]
        );
        // A share's prefix carries its own root too.
        assert_eq!(
            local_crumbs(std::path::Path::new(r"\\server\share\docs")),
            vec![
                crumb(r"\\server\share\", r"\\server\share\"),
                crumb("docs", r"\\server\share\docs"),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_local_path_shows_one_crumb_per_folder_from_the_root() {
        let crumb = |label: &str, path: &str| Crumb {
            label: label.into(),
            path: path.into(),
        };
        assert_eq!(
            local_crumbs(std::path::Path::new("/home/me")),
            vec![
                crumb("/", "/"),
                crumb("home", "/home"),
                crumb("me", "/home/me")
            ]
        );
    }

    fn entry(name: &str, is_dir: bool) -> Entry {
        Entry {
            name: name.into(),
            is_dir,
        }
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn a_remote_path_is_absolute_or_from_home_and_reads_with_slashes() {
        assert_eq!(typed_remote_path("/srv/app").as_deref(), Some("/srv/app"));
        assert_eq!(typed_remote_path(" ~/code ").as_deref(), Some("~/code"));
        assert_eq!(typed_remote_path("'~'").as_deref(), Some("~"));
        assert_eq!(
            typed_remote_path(r"C:\Users\me").as_deref(),
            Some("C:/Users/me")
        );
        // A backslash is part of a name on Unix: `a\b` is one folder.
        assert_eq!(typed_remote_path(r"/srv/a\b").as_deref(), Some(r"/srv/a\b"));
        assert_eq!(typed_remote_path(r"~/a\b").as_deref(), Some(r"~/a\b"));
        // Right after `~` it can only be a Windows server's separator.
        assert_eq!(
            typed_remote_path(r"~\code\app").as_deref(),
            Some("~/code/app")
        );
        // A filter, not a path.
        assert_eq!(typed_remote_path("src"), None);
        assert_eq!(typed_remote_path("c:"), None);
    }

    #[test]
    fn folders_come_first_and_dotfiles_need_a_dot() {
        let entries = [
            entry("readme.md", false),
            entry("src", true),
            entry(".git", true),
            entry("Cargo.toml", false),
            entry("crates", true),
            entry(".env", false),
        ];
        assert_eq!(
            names(&visible(&entries, "")),
            ["crates", "src", "Cargo.toml", "readme.md"]
        );
        assert_eq!(names(&visible(&entries, ".")), [".git", ".env"]);
    }

    #[test]
    fn typing_filters_by_fuzzy_match_keeping_folders_first() {
        let entries = [
            entry("crates", true),
            entry("Cargo.lock", false),
            entry("docs", true),
            entry("cargo-notes", true),
        ];
        assert_eq!(
            names(&visible(&entries, "CAR")),
            ["cargo-notes", "Cargo.lock"]
        );
        assert!(visible(&entries, "zzz").is_empty());
    }

    fn wsl() -> Backend {
        Backend::Wsl {
            distro: "Ubuntu-24.04".into(),
        }
    }

    #[test]
    fn a_pasted_windows_path_names_a_folder_on_windows_only() {
        for (typed, folder) in [
            (r"C:\Users\me\code", r"C:\Users\me\code"),
            ("c:/Users/me", r"c:\Users\me"),
            ("D:", r"D:\"),
            (r#"  "C:\Program Files\app"  "#, r"C:\Program Files\app"),
            (
                r"\\wsl.localhost\Ubuntu-24.04\home\me",
                r"\\wsl.localhost\Ubuntu-24.04\home\me",
            ),
            ("//wsl$/Debian/srv", r"\\wsl$\Debian\srv"),
            (r"\\server\share", r"\\server\share"),
        ] {
            assert_eq!(
                typed_path(typed, &Backend::Local, true).as_deref(),
                Some(folder),
                "{typed}"
            );
            assert_eq!(typed_path(typed, &wsl(), true).as_deref(), Some(folder));
        }
        // Filters, not paths.
        for typed in ["src", "C:relative", "ab:", r"\", "", "  ", ".git", "~"] {
            assert_eq!(typed_path(typed, &wsl(), true), None, "{typed}");
        }
        assert_eq!(typed_path(r"C:\Users", &Backend::Local, false), None);
    }

    #[test]
    fn a_linux_path_on_windows_is_in_the_selected_distro() {
        assert_eq!(
            typed_path("/home/me/project", &wsl(), true).as_deref(),
            Some(r"\\wsl.localhost\Ubuntu-24.04\home\me\project")
        );
        assert_eq!(
            typed_path("'/'", &wsl(), true).as_deref(),
            Some(r"\\wsl.localhost\Ubuntu-24.04\")
        );
        assert_eq!(
            typed_path("/mnt/c/Users/me", &wsl(), true).as_deref(),
            Some(r"C:\Users\me")
        );
        // No distro to read it in.
        assert_eq!(typed_path("/home/me", &Backend::Local, true), None);
        let command = Backend::Command {
            prefix: vec!["orb".into()],
        };
        assert_eq!(typed_path("/home/me", &command, true), None);
    }

    #[test]
    fn elsewhere_any_absolute_path_names_a_folder() {
        assert_eq!(
            typed_path(" /home/me/code ", &Backend::Local, false).as_deref(),
            Some("/home/me/code")
        );
        assert_eq!(typed_path("/", &wsl(), false).as_deref(), Some("/"));
        for typed in ["src", "~/code", ".config"] {
            assert_eq!(typed_path(typed, &Backend::Local, false), None, "{typed}");
        }
    }

    #[test]
    fn a_folder_in_the_distro_reads_as_its_linux_path() {
        let crumb = |label: &str, path: &str| Crumb {
            label: label.into(),
            path: path.into(),
        };
        let root = crumb("Ubuntu-24.04", r"\\wsl.localhost\Ubuntu-24.04\");
        for dir in [
            r"\\wsl.localhost\Ubuntu-24.04\home\me\",
            r"\\wsl$\ubuntu-24.04\home\me",
            r"\\?\UNC\wsl.localhost\Ubuntu-24.04\home\me",
        ] {
            assert_eq!(
                distro_crumbs(dir, &wsl()),
                Some(vec![
                    root.clone(),
                    crumb("home", r"\\wsl.localhost\Ubuntu-24.04\home"),
                    crumb("me", r"\\wsl.localhost\Ubuntu-24.04\home\me"),
                ]),
                "{dir}"
            );
        }
        assert_eq!(
            distro_crumbs(r"\\wsl.localhost\Ubuntu-24.04", &wsl()),
            Some(vec![root])
        );
        // Windows folders, another distro and other backends keep their own.
        for dir in [r"C:\Users\me", r"\\wsl.localhost\Debian\home", "/home/me"] {
            assert_eq!(distro_crumbs(dir, &wsl()), None, "{dir}");
        }
        assert_eq!(
            distro_crumbs(r"\\wsl.localhost\Ubuntu-24.04\home", &Backend::Local),
            None
        );
    }

    /// Another machine's folders split on `/` only, from its root (a
    /// Windows server's drive root whole), whatever this computer uses.
    #[test]
    fn remote_crumbs_split_on_slashes_from_the_root() {
        let crumbs = |dir: &str| -> Vec<(String, String)> {
            remote_crumbs(dir)
                .into_iter()
                .map(|crumb| (crumb.label, crumb.path))
                .collect()
        };
        let pair = |label: &str, path: &str| (label.to_string(), path.to_string());
        assert_eq!(
            crumbs(r"/srv/a\b"),
            [
                pair("/", "/"),
                pair("srv", "/srv"),
                pair(r"a\b", r"/srv/a\b")
            ]
        );
        assert_eq!(crumbs("/"), [pair("/", "/")]);
        assert_eq!(
            crumbs("C:/Users/me"),
            [
                pair("C:/", "C:/"),
                pair("Users", "C:/Users"),
                pair("me", "C:/Users/me")
            ]
        );
        assert_eq!(crumbs("C:/"), [pair("C:/", "C:/")]);
    }

    /// A Windows server's share stays whole as the root: a crumb of `/` or
    /// `/server` would name another folder. Its verbatim spelling, which
    /// the server lists a share by, reads as the plain one.
    #[test]
    fn remote_crumbs_keep_a_windows_share_whole() {
        let paths = |dir: &str| -> Vec<(String, String)> {
            remote_crumbs(dir)
                .into_iter()
                .map(|crumb| (crumb.label, crumb.path))
                .collect()
        };
        let pair = |label: &str, path: &str| (label.to_string(), path.to_string());
        let project = [
            pair("//server/share/", "//server/share/"),
            pair("project", "//server/share/project"),
            pair("src", "//server/share/project/src"),
        ];
        for dir in [
            "//server/share/project/src",
            r"\\server\share\project\src",
            "//?/UNC/server/share/project/src",
        ] {
            assert_eq!(paths(dir), project, "{dir}");
        }
        for dir in ["//server/share", "//server/share/"] {
            assert_eq!(paths(dir), project[..1], "{dir}");
        }
    }

    /// A Windows server's folder reported with backslashes splits on them
    /// too, its crumbs spelled with `/` from its drive root (as
    /// `paths::absolute_folder` spells its roots); a `/`-rooted folder
    /// never splits on a backslash.
    #[test]
    fn remote_crumbs_split_a_drive_rooted_folder_on_backslashes_too() {
        let crumbs = |dir: &str| -> Vec<(String, String)> {
            remote_crumbs(dir)
                .into_iter()
                .map(|crumb| (crumb.label, crumb.path))
                .collect()
        };
        let pair = |label: &str, path: &str| (label.to_string(), path.to_string());
        let users_me = [
            pair("C:/", "C:/"),
            pair("Users", "C:/Users"),
            pair("me", "C:/Users/me"),
        ];
        assert_eq!(crumbs(r"C:\Users\me"), users_me);
        assert_eq!(crumbs(r"C:\Users/me\"), users_me);
        assert_eq!(crumbs(r"C:\"), [pair("C:/", "C:/")]);
        assert_eq!(crumbs("C:"), [pair("C:/", "C:/")]);
        assert_eq!(
            crumbs(r"/srv\x/a\b"),
            [
                pair("/", "/"),
                pair(r"srv\x", r"/srv\x"),
                pair(r"a\b", r"/srv\x/a\b")
            ]
        );
    }
}
