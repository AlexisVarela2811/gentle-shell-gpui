//! Desktop invitation progress and the exact scope of an explicit star action.
use serde::{Deserialize, Serialize};

pub const REPOS: [&str; 4] = ["gentle-shell", "gentle-ai", "engram", "gentle-shell-gpui"];
const THRESHOLD: u8 = 6;

#[derive(Default, Serialize, Deserialize)]
pub struct Progress {
    sent: u8,
    pub dismissed: bool,
}

impl Progress {
    /// Stop writing the counter once the offer can be shown.
    pub fn record_send(&mut self) -> bool {
        if self.dismissed || self.eligible() {
            return false;
        }
        self.sent += 1;
        true
    }

    pub fn eligible(&self) -> bool {
        self.sent >= THRESHOLD && !self.dismissed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Batch([bool; REPOS.len()]);

impl Batch {
    pub fn run(mut self, mut star: impl FnMut(&'static str) -> bool) -> Offer {
        for (pending, name) in self.0.iter_mut().zip(REPOS) {
            if *pending {
                *pending = !star(name);
            }
        }
        if self.0.contains(&true) {
            Offer::Retry(self)
        } else {
            Offer::Thanks
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Ready,
    Busy,
    Retry(Batch),
    Thanks,
}

impl Offer {
    pub fn begin(&mut self) -> Option<Batch> {
        let batch = match self {
            Self::Ready => Batch([true; REPOS.len()]),
            Self::Retry(batch) => *batch,
            Self::Busy | Self::Thanks => return None,
        };
        *self = Self::Busy;
        Some(batch)
    }

    pub fn completed(self) -> usize {
        match self {
            Self::Retry(batch) => batch.0.iter().filter(|pending| !**pending).count(),
            Self::Thanks => REPOS.len(),
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_sixth_send_and_later_can_offer_and_dismissal_is_final() {
        let mut state = Progress::default();
        for _ in 1..=5 {
            state.record_send();
            assert!(!state.eligible());
        }
        let saved = serde_json::to_string(&state).unwrap();
        let mut state: Progress = serde_json::from_str(&saved).unwrap();
        state.record_send();
        assert!(state.eligible());
        state.dismissed = true;
        let saved = serde_json::to_string(&state).unwrap();
        let mut loaded: Progress = serde_json::from_str(&saved).unwrap();
        assert!(!loaded.record_send());
        assert!(!loaded.eligible());
        assert_eq!(serde_json::to_string(&loaded).unwrap(), saved);
    }

    #[test]
    fn one_click_stars_exactly_the_advertised_repos_and_retry_skips_successes() {
        let mut offer = Offer::Ready;
        let mut calls = Vec::new();
        let batch = offer.begin().unwrap();
        assert!(offer.begin().is_none());
        offer = batch.run(|name| {
            calls.push(name);
            name != "engram"
        });
        assert_eq!(
            calls,
            ["gentle-shell", "gentle-ai", "engram", "gentle-shell-gpui"]
        );
        assert_eq!(offer.completed(), 3);
        calls.clear();
        offer = offer.begin().unwrap().run(|name| {
            calls.push(name);
            true
        });
        assert_eq!(calls, ["engram"]);
        assert_eq!(offer, Offer::Thanks);
        assert!(offer.begin().is_none());
    }
}
