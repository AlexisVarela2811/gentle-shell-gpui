//! What a session's conversation points to: its web pages, told apart by what
//! they are, and the files it wrote, once each and the last one first.

use crate::web::{http_url, loadable_url, loopback_url, same_page};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

    /// Whether both lead to the same: any page of a pull request is it.
    fn same(&self, other: &Self) -> bool {
        match self.kind {
            Kind::PullRequest | Kind::Issue => (self.kind, &self.name) == (other.kind, &other.name),
            Kind::File => self == other,
            Kind::Local | Kind::Page => other.kind == self.kind && same_page(&self.at, &other.at),
        }
    }
}

/// Every web page `text` names, in order.
pub fn links(text: &str) -> Vec<Resource> {
    let lower = text.to_ascii_lowercase();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(next) = lower[at..].find("http") {
        let start = at + next;
        let rest = &text[start..];
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let starts = |scheme| lower[start..].starts_with(scheme);
        let url = (starts("http://") || starts("https://"))
            .then(|| http_url(&rest[..end]))
            .flatten();
        at = start + url.as_ref().map_or("http".len(), String::len);
        found.extend(
            url.filter(|url| loadable_url(url).is_some())
                .map(Resource::page),
        );
    }
    found
}

/// The resources of a conversation once each, the last one first, and the files
/// after the pages.
pub fn latest<'a>(all: impl DoubleEndedIterator<Item = &'a Resource>) -> Vec<Resource> {
    let mut latest: Vec<Resource> = Vec::new();
    for one in all.rev() {
        if !latest.iter().any(|known| known.same(one)) {
            latest.push(one.clone());
        }
    }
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
