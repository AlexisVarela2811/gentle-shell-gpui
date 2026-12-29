//! What a session's conversation points to: its web pages, told apart by what
//! they are, and the files it wrote, once each and the last one first.

use std::collections::HashSet;

use crate::web::{http_url, loadable_url, loopback_url, page_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    PullRequest,
    Issue,
    /// A server on the session's own computer.
    Local,
    Page,
    File,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    pub kind: Kind,
    /// The address of a page, or the path of a file as the agent gave it.
    pub at: String,
    /// `owner/repo #12`, or what it is without its scheme.
    pub name: String,
}

impl Resource {
    /// The file at `path`, that the agent wrote.
    pub fn file(path: &str) -> Self {
        Self {
            kind: Kind::File,
            at: path.to_owned(),
            name: path.to_owned(),
        }
    }

    fn page(url: String) -> Self {
        let (_, address) = url.split_once("://").unwrap_or(("", &url));
        let address = address.trim_end_matches('/');
        let path = address.split(['?', '#']).next().unwrap_or(address);
        let parts: Vec<_> = path.split('/').collect();
        let (kind, name) = match parts[..] {
            [host, owner, repo, what @ ("pull" | "issues"), number, ..]
                if host.eq_ignore_ascii_case("github.com") && number.parse::<u64>().is_ok() =>
            {
                let kind = match what {
                    "pull" => Kind::PullRequest,
                    _ => Kind::Issue,
                };
                (kind, format!("{owner}/{repo} #{number}"))
            }
            _ if loopback_url(&url).is_some() => (Kind::Local, address.to_owned()),
            _ => (Kind::Page, address.to_owned()),
        };
        Self {
            kind,
            at: url,
            name,
        }
    }

    /// What the ones that lead to the same have in common: any page of a pull
    /// request is it.
    fn key(&self) -> (Kind, String, &str) {
        let (site, page) = match self.kind {
            Kind::PullRequest | Kind::Issue | Kind::File => (String::new(), &self.name[..]),
            Kind::Local | Kind::Page => page_key(&self.at),
        };
        (self.kind, site, page)
    }
}

/// Every web page `text` names, in order.
pub fn links(text: &str) -> Vec<Resource> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = lower[at..].find("http") {
        let start = at + next;
        let starts = |scheme| lower[start..].starts_with(scheme);
        if !starts("http://") && !starts("https://") {
            at = start + "http".len();
            continue;
        }
        let url = address(&text[start..]);
        at = start + url.len().max("http".len());
        if !has_user(&text[start..]) && http_url(url).is_some() && loadable_url(url).is_some() {
            found.push(Resource::page(url.to_owned()));
        }
    }
    found
}

/// Whether the address `text` starts with has a user in it, who may have a
/// password: up to its path, whatever [`address`] would leave out. What
/// follows the words of a Markdown link isn't of it.
fn has_user(text: &str) -> bool {
    let host = text.split_once("://").map_or("", |(_, rest)| rest);
    let ends = |c: char| c.is_whitespace() || matches!(c, '/' | '?' | '#');
    let host = host.split(ends).next().unwrap_or_default();
    host.split("](").next().unwrap_or_default().contains('@')
}

/// The address `text` starts with: up to what closes around it or can't be in
/// one, without the punctuation of the sentence. Brackets that close in it are
/// its own, as in `/wiki/Rust_(language)`.
fn address(text: &str) -> &str {
    let mut open = Vec::new();
    let ends = |(_, c): &(usize, char)| {
        match c {
            '(' => open.push(')'),
            '[' => open.push(']'),
            ')' | ']' => return open.pop() != Some(*c),
            _ => {}
        }
        c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '{' | '}')
    };
    let end = text.char_indices().find(ends);
    let end = end.map_or(text.len(), |(end, _)| end);
    text[..end].trim_end_matches(['.', ',', ':', ';', '!', '?'])
}

/// The resources of a conversation once each, the last one first, and the files
/// after the pages.
pub fn latest<'a>(all: impl DoubleEndedIterator<Item = &'a Resource>) -> Vec<Resource> {
    let mut known = HashSet::new();
    let once = all.rev().filter(|one| known.insert(one.key()));
    let mut latest: Vec<Resource> = once.cloned().collect();
    latest.sort_by_key(|one| one.kind == Kind::File);
    latest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_names_each_page_it_links() {
        let text = "See [the PR](https://github.com/a/b/pull/12/files), \
            https://github.com/a/b/issues/7#c1 and `http://localhost:3000/`.\n\
            Docs: https://example.com/guide?q=1. httpx is no link, nor http://user:pw@host/ \
            nor http://localhost:${PORT}";
        let found: Vec<_> = links(text)
            .into_iter()
            .map(|link| (link.kind, link.name))
            .collect();
        let expected = [
            (Kind::PullRequest, "a/b #12"),
            (Kind::Issue, "a/b #7"),
            (Kind::Local, "localhost:3000"),
            (Kind::Page, "example.com/guide?q=1"),
        ];
        assert_eq!(found, expected.map(|(kind, name)| (kind, name.to_owned())));
        assert!(links("¿ñandú? nada").is_empty());
    }

    #[test]
    fn an_address_with_a_user_is_left_out() {
        for user in [
            "user:pw",
            "user,x:pw",
            "user(x):pw",
            "user:12)3",
            "user:12'3",
        ] {
            let text = format!("https://{user}@example.com/a https://ok.dev/@me");
            let at: Vec<_> = links(&text).into_iter().map(|link| link.at).collect();
            assert_eq!(at, ["https://ok.dev/@me"], "{user}");
        }
    }

    #[test]
    fn an_address_keeps_the_brackets_and_commas_it_has() {
        let text = "[Rust](https://en.wikipedia.org/wiki/Rust_(language)), \
            [https://a.dev/x](https://b.dev/y,z;w). (See https://c.dev/v.) http://[::1]:80/ \
            [https://d.dev](mailto:me@d.dev)";
        let at: Vec<_> = links(text).into_iter().map(|link| link.at).collect();
        assert_eq!(
            at,
            [
                "https://en.wikipedia.org/wiki/Rust_(language)",
                "https://a.dev/x",
                "https://b.dev/y,z;w",
                "https://c.dev/v",
                "http://[::1]:80/",
                "https://d.dev"
            ]
        );
    }

    #[test]
    fn a_page_named_twice_is_one_and_the_last_named_comes_first() {
        let text = "https://github.com/a/b/pull/12 https://example.com/ \
            https://github.com/a/b/pull/12/files https://one.dev";
        let mut all = vec![Resource::file("a.rs"), Resource::file("b.rs")];
        all.extend(links(text));
        all.push(Resource::file("a.rs"));
        let at: Vec<_> = latest(all.iter()).into_iter().map(|one| one.at).collect();
        assert_eq!(
            at,
            [
                "https://one.dev",
                "https://github.com/a/b/pull/12/files",
                "https://example.com/",
                "a.rs",
                "b.rs"
            ]
        );
    }
}
