//! The `intercom` message of the relay: linking the agents of two machines
//! whose servers the app reaches. The app asks each server for its half, in
//! order, and passes each what the other answered; neither server dials the
//! other's.
//!
//! `{"type":"intercom","id":"…","do":"…"}`, for a client that may run
//! programs there, on a server whose `hello` says `"intercom": true`:
//!
//! - `state`: how its links stand.
//! - `start`: run its intercom, on its tailnet address alone.
//! - `invite` (`address`, `name`): a credential for that machine. The answer
//!   adds `token` and `fingerprint`, once: the token goes to `accept` on the
//!   other server and nowhere else.
//! - `accept` (`address`, `port`, `name`, `token`, `fingerprint`): keep that
//!   machine's credential, and check that it answers.
//! - `finish` (`address`): trust that machine; from here its link is on.
//! - `stop` (`address`): undo all of it here.
//!
//! Every answer is `intercom` with the `id` and the [`State`], or with
//! `failed` (a code) and `detail`. A link not finished is undone when the
//! client that began it leaves. Each change also goes, without an `id`, to
//! every client that may ask.

use std::net::IpAddr;

use serde_json::{Value, json};

/// The longest token, name or fingerprint taken.
const TEXT_LIMIT: usize = 512;

/// Whether the server whose `hello` this is can link its agents.
pub fn supports(hello: &Value) -> bool {
    hello["intercom"] == true
}

/// A credential on its way from one server to the other. It shows nowhere:
/// not even in a `Debug` line.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    pub fn new(token: &str) -> Option<Self> {
        (!token.is_empty()
            && token.len() <= TEXT_LIMIT
            && token.chars().all(|letter| letter.is_ascii_graphic()))
        .then(|| Self(token.to_string()))
    }

    /// The token itself, for the program that keeps it.
    pub fn reveal(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(…)")
    }
}

/// What a server is asked to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    State,
    Start,
    Invite {
        address: IpAddr,
        name: String,
    },
    Accept {
        address: IpAddr,
        port: u16,
        name: String,
        token: Token,
        fingerprint: String,
    },
    Finish {
        address: IpAddr,
    },
    Stop {
        address: IpAddr,
    },
}

impl Ask {
    pub fn message(&self, id: &str) -> Value {
        let mut message = json!({"type": "intercom", "id": id});
        let mut put = |field: &str, value: Value| message[field] = value;
        match self {
            Self::State => put("do", json!("state")),
            Self::Start => put("do", json!("start")),
            Self::Invite { address, name } => {
                put("do", json!("invite"));
                put("address", json!(address));
                put("name", json!(name));
            }
            Self::Accept {
                address,
                port,
                name,
                token,
                fingerprint,
            } => {
                put("do", json!("accept"));
                put("address", json!(address));
                put("port", json!(port));
                put("name", json!(name));
                put("token", json!(token.reveal()));
                put("fingerprint", json!(fingerprint));
            }
            Self::Finish { address } => {
                put("do", json!("finish"));
                put("address", json!(address));
            }
            Self::Stop { address } => {
                put("do", json!("stop"));
                put("address", json!(address));
            }
        }
        message
    }

    /// The one in `message`; why it isn't one. Never says what a field held.
    pub fn parse(message: &Value) -> Result<Self, String> {
        let address = || {
            message["address"]
                .as_str()
                .and_then(|address| address.parse::<IpAddr>().ok())
                .filter(|address| !address.is_unspecified())
                .ok_or("address must be the machine's IP address")
        };
        let text = |field: &str| {
            message[field]
                .as_str()
                .filter(|text| !text.is_empty() && text.len() <= TEXT_LIMIT)
                .filter(|text| !text.chars().any(char::is_control))
                .map(str::to_string)
                .ok_or_else(|| format!("{field} must be text of 1 to {TEXT_LIMIT} bytes"))
        };
        Ok(match message["do"].as_str() {
            Some("state") => Self::State,
            Some("start") => Self::Start,
            Some("invite") => Self::Invite {
                address: address()?,
                name: text("name")?,
            },
            Some("accept") => Self::Accept {
                address: address()?,
                port: message["port"]
                    .as_u64()
                    .and_then(|port| u16::try_from(port).ok())
                    .filter(|port| *port > 0)
                    .ok_or("port must be a whole number from 1 to 65535")?,
                name: text("name")?,
                token: message["token"]
                    .as_str()
                    .and_then(Token::new)
                    .ok_or("token must be a credential")?,
                fingerprint: text("fingerprint")
                    .ok()
                    .filter(|print| {
                        print
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
                            && !print.starts_with('-')
                    })
                    .ok_or("fingerprint must be a certificate fingerprint")?,
            },
            Some("finish") => Self::Finish {
                address: address()?,
            },
            Some("stop") => Self::Stop {
                address: address()?,
            },
            _ => return Err("do must be state, start, invite, accept, finish or stop".into()),
        })
    }
}

/// How the link with one machine stands on this side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Being made, or being undone.
    Unfinished,
    On,
}

/// A machine this one is linked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub address: IpAddr,
    pub state: LinkState,
}

/// How a server's links stand.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State {
    /// Its tailnet address; `None` while it has none.
    pub address: Option<IpAddr>,
    /// The port its intercom listens on.
    pub port: u16,
    /// Its name on the tailnet, and the tailnet's.
    pub name: String,
    pub tailnet: Option<String>,
    /// Other machines can write to it. Windows can only write.
    pub receives: bool,
    /// Its intercom was started by a person and not by the server.
    pub by_hand: bool,
    pub links: Vec<Link>,
    /// Why its links don't work now although they are on.
    pub failed: Option<String>,
    /// Its saved links couldn't be read, so they are all off.
    pub unreadable: bool,
    /// Sessions whose agent is too old to be reached.
    pub old_sessions: usize,
}

impl State {
    pub fn message(&self) -> Value {
        let links: Vec<Value> = self
            .links
            .iter()
            .map(|link| json!({"address": link.address, "on": link.state == LinkState::On}))
            .collect();
        json!({
            "type": "intercom",
            "address": self.address,
            "port": self.port,
            "name": self.name,
            "tailnet": self.tailnet,
            "receives": self.receives,
            "byHand": self.by_hand,
            "links": links,
            "problem": self.failed,
            "unreadable": self.unreadable,
            "oldSessions": self.old_sessions,
        })
    }

    /// The one in an `intercom` answer; `None` in a failed one.
    pub fn parse(message: &Value) -> Option<Self> {
        if message["type"] != "intercom" || !message["failed"].is_null() {
            return None;
        }
        let address = |value: &Value| value.as_str()?.parse::<IpAddr>().ok();
        let text = |field: &str| message[field].as_str().map(str::to_string);
        Some(Self {
            address: address(&message["address"]),
            port: message["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .unwrap_or(0),
            name: text("name").unwrap_or_default(),
            tailnet: text("tailnet"),
            receives: message["receives"] == true,
            by_hand: message["byHand"] == true,
            links: message["links"]
                .as_array()?
                .iter()
                .filter_map(|link| {
                    Some(Link {
                        address: address(&link["address"])?,
                        state: if link["on"] == true {
                            LinkState::On
                        } else {
                            LinkState::Unfinished
                        },
                    })
                })
                .collect(),
            failed: text("problem"),
            unreadable: message["unreadable"] == true,
            old_sessions: message["oldSessions"].as_u64().unwrap_or(0) as usize,
        })
    }
}

/// The answer to an ask that failed, with why in `detail`.
pub fn failed(id: &str, code: &str, detail: &str) -> Value {
    json!({"type": "intercom", "id": id, "failed": code, "detail": detail})
}

/// The code of a failed answer, and why.
pub fn failure(message: &Value) -> Option<(&str, &str)> {
    Some((
        message["failed"].as_str()?,
        message["detail"].as_str().unwrap_or_default(),
    ))
}

/// What an `invite` was answered with, for the other server's `accept`.
pub fn invitation(message: &Value) -> Option<(Token, String)> {
    Some((
        Token::new(message["token"].as_str()?)?,
        message["fingerprint"].as_str()?.to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_and_states_cross_the_relay_whole() {
        let address: IpAddr = "100.64.0.2".parse().unwrap();
        for ask in [
            Ask::State,
            Ask::Start,
            Ask::Invite {
                address,
                name: "mini".into(),
            },
            Ask::Accept {
                address,
                port: 47473,
                name: "mini".into(),
                token: Token::new("gss_secret").unwrap(),
                fingerprint: "ab-_1".into(),
            },
            Ask::Finish { address },
            Ask::Stop { address },
        ] {
            assert_eq!(Ask::parse(&ask.message("i1")), Ok(ask));
        }
        let state = State {
            address: Some(address),
            port: 47473,
            name: "mini".into(),
            tailnet: Some("tail1.ts.net".into()),
            receives: true,
            by_hand: true,
            links: vec![Link {
                address,
                state: LinkState::On,
            }],
            failed: Some("not_running".into()),
            unreadable: true,
            old_sessions: 2,
        };
        assert_eq!(State::parse(&state.message()), Some(state));
        let refused = failed("i1", "old_shell", "why");
        assert_eq!(State::parse(&refused), None);
        assert_eq!(failure(&refused), Some(("old_shell", "why")));
    }

    #[test]
    fn a_bad_ask_is_refused_without_repeating_it() {
        let accept = |field: &str, value: Value| {
            let mut message = json!({"type": "intercom", "id": "i", "do": "accept",
                "address": "100.64.0.2", "port": 1, "name": "mini",
                "token": "gss_secret", "fingerprint": "abc"});
            message[field] = value;
            Ask::parse(&message)
        };
        assert!(accept("port", json!(1)).is_ok());
        for (field, value) in [
            ("address", json!("--evil")),
            ("address", json!("0.0.0.0")),
            ("port", json!(0)),
            ("name", json!("")),
            ("name", json!("two\nlines")),
            ("token", json!("gss_secret with spaces")),
            ("fingerprint", json!("--evil")),
            ("do", json!("other")),
        ] {
            let why = accept(field, value).unwrap_err();
            assert!(!why.contains("secret") && !why.contains("evil"), "{why}");
        }
    }

    #[test]
    fn a_token_never_shows_in_a_debug_line() {
        let ask = Ask::Accept {
            address: "100.64.0.2".parse().unwrap(),
            port: 1,
            name: "mini".into(),
            token: Token::new("gss_secret").unwrap(),
            fingerprint: "abc".into(),
        };
        assert!(!format!("{ask:?}").contains("gss_secret"));
    }
}
