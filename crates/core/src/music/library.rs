//! What a gentle-stream with a library adds: the piece you hear (its seed and
//! its grooves), the saved pieces and playlists, and the file name an export
//! proposes. An older one (af48631, v0.2.0) says nothing of this.
//!
//! The library is every library action's answer, after the change:
//!
//! ```json
//! {"ok": true, "pieces": [{"id": "1f6c1ca5313a", "name": "Late café",
//!   "mood": "rainy night", "style": {"genre": "lofi", "…": "…"}, "seed": 7,
//!   "engine": "0.2.0", "saved_at": "…"}],
//!  "playlists": [{"name": "Night work", "pieces": ["1f6c1ca5313a"]}]}
//! ```

use serde_json::Value;

use super::{CtlError, MusicState, envelope};

/// What makes a piece play the same notes: the style without its name, which
/// a saved piece may change, the seed and the version that composes it.
#[derive(Clone, Debug, PartialEq)]
struct Notes {
    style: Value,
    seed: Value,
    engine: Value,
}

impl Notes {
    /// `None` without a seed: an engine older than the library.
    fn of(piece: &Value) -> Option<Self> {
        let mut style = piece["style"].clone();
        style.as_object_mut()?.remove("name");
        Some(Self {
            style,
            seed: piece.get("seed").filter(|seed| seed.is_number())?.clone(),
            engine: piece["engine"].clone(),
        })
    }

    /// The same composition, perhaps on another groove.
    fn same_piece(&self, other: &Self) -> bool {
        self.seed == other.seed && self.engine == other.engine
    }
}

/// A rhythmic base of the current genre, in the engine's own words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Groove {
    pub name: String,
    pub description: String,
}

/// The grooves to choose from; none in a genre without them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Grooves {
    /// `None`: the genre's own patterns.
    pub current: Option<String>,
    pub choices: Vec<Groove>,
}

impl Grooves {
    /// From an answer's or a state's `groove` and `grooves`; `None` without
    /// them.
    fn of(value: &Value) -> Option<Self> {
        let choices = value["grooves"].as_array()?.iter();
        Some(Self {
            current: value["groove"].as_str().map(str::to_string),
            choices: choices
                .filter_map(|groove| {
                    Some(Groove {
                        name: text(groove, "name")?,
                        description: text(groove, "description")?,
                    })
                })
                .collect(),
        })
    }
}

/// The piece you hear, which may not be yet the one being rendered.
#[derive(Clone, Debug, PartialEq)]
pub struct Audible {
    pub name: String,
    notes: Notes,
    pub grooves: Grooves,
}

impl Audible {
    /// From the `now` of the player's state; `None` for an older engine.
    pub(super) fn of(now: &Value) -> Option<Self> {
        Some(Self {
            notes: Notes::of(now)?,
            name: text(&now["style"], "name")?,
            grooves: Grooves::of(now).unwrap_or_default(),
        })
    }

    /// Whether `other` is this same piece, perhaps on another groove.
    pub fn same_piece(&self, other: &Self) -> bool {
        self.notes.same_piece(&other.notes)
    }
}

/// A groove the user chose, until the player gets to it at the next bar.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingGroove {
    pub name: String,
    piece: Notes,
}

impl PendingGroove {
    pub fn new(name: &str, audible: &Audible) -> Self {
        Self {
            name: name.to_string(),
            piece: audible.notes.clone(),
        }
    }

    /// Whether `audible` still has to get to it: not once it plays, nor when
    /// another piece came, which left the choice behind.
    pub fn waits(&self, audible: &Audible) -> bool {
        self.piece.same_piece(&audible.notes)
            && audible.grooves.current.as_ref() != Some(&self.name)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub id: String,
    pub name: String,
    /// "lofi · D minor · 72 bpm": the engine names the next pieces of a mood
    /// alike, and this tells them apart.
    pub details: String,
    pub mood: String,
    notes: Notes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    pub name: String,
    /// Piece ids, in playing order.
    pub pieces: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub pieces: Vec<Piece>,
    pub playlists: Vec<Playlist>,
}

impl Library {
    /// The saved piece that plays what you hear, if there is one.
    pub fn saved(&self, audible: &Audible) -> Option<&Piece> {
        self.pieces
            .iter()
            .find(|piece| piece.notes == audible.notes)
    }

    /// A playlist's pieces, in order.
    pub fn pieces_of<'a>(&'a self, playlist: &'a Playlist) -> impl Iterator<Item = &'a Piece> {
        playlist
            .pieces
            .iter()
            .filter_map(|id| self.pieces.iter().find(|piece| piece.id == *id))
    }
}

/// Parse the answer to a library action.
pub fn parse_library(stdout: &str) -> Result<Library, CtlError> {
    let value = envelope(stdout)?;
    let list = |key: &str| value[key].as_array().ok_or(CtlError::Malformed);
    Ok(Library {
        pieces: list("pieces")?.iter().filter_map(piece).collect(),
        playlists: list("playlists")?
            .iter()
            .filter_map(|playlist| {
                let ids = playlist["pieces"].as_array()?.iter();
                Some(Playlist {
                    name: text(playlist, "name")?,
                    pieces: ids.filter_map(|id| Some(id.as_str()?.into())).collect(),
                })
            })
            .collect(),
    })
}

fn piece(value: &Value) -> Option<Piece> {
    Some(Piece {
        notes: Notes::of(value)?,
        id: text(value, "id")?,
        name: text(value, "name")?,
        details: details(&value["style"]),
        mood: text(value, "mood")?,
    })
}

fn details(style: &Value) -> String {
    let word = |key: &str| style[key].as_str();
    let key = [word("key"), word("mode")].into_iter().flatten();
    let key = key.collect::<Vec<_>>().join(" ");
    let bpm = style["bpm"].as_f64().map(|bpm| format!("{bpm:.0} bpm"));
    let parts = [word("genre").map(str::to_string), Some(key), bpm];
    let parts = parts.into_iter().flatten().filter(|part| !part.is_empty());
    parts.collect::<Vec<_>>().join(" · ")
}

fn text(value: &Value, key: &str) -> Option<String> {
    value[key].as_str().map(str::to_string)
}

/// Parse the answer to `ctl grooves` or `ctl groove`.
pub fn parse_grooves(stdout: &str) -> Result<Grooves, CtlError> {
    Grooves::of(&envelope(stdout)?).ok_or(CtlError::Malformed)
}

/// Parse the answer to `ctl export`: whether it wrote the file.
pub fn parse_export(stdout: &str) -> Result<(), CtlError> {
    let answer = envelope(stdout)?;
    answer["file"].as_str().map(drop).ok_or(CtlError::Malformed)
}

/// The arguments of a library action: its options, then `--`, so a name that
/// starts with a dash is a name.
pub fn args<'a>(action: &'a str, options: &[&'a str], values: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["ctl", action, "--json"];
    args.extend(options);
    if !values.is_empty() {
        args.push("--");
        args.extend(values);
    }
    args
}

/// Whether this engine keeps pieces, so whether to offer it at all.
/// `told` is what its last library action showed: it answered (`true`) or
/// doesn't know the action (`false`). What plays knows better, unless it was
/// asked over the CLI (`over_cli`), whose snapshot never says.
pub fn keeps_pieces(state: Option<&MusicState>, over_cli: bool, told: Option<bool>) -> bool {
    match state {
        Some(state) if !over_cli => state.audible.is_some(),
        _ => told == Some(true),
    }
}

/// The file name an export of `name` proposes.
pub fn wav_name(name: &str) -> String {
    let name: String = name
        .trim()
        .chars()
        .map(|c| match c {
            c if c.is_alphanumeric() || " -_".contains(c) => c,
            _ => '-',
        })
        .collect();
    format!("{}.wav", if name.is_empty() { "music" } else { &name })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now(seed: Value, groove: &str) -> Value {
        json!({"style": {"name": "Café Rain", "genre": "lofi", "mood": "rain", "groove": groove},
            "piece": 1, "bar": 2, "seed": seed, "engine": "0.2.0", "playlist": null,
            "groove": groove, "grooves": [
                {"name": "boom-bap", "description": "classic head-nod"},
                {"name": "bossa", "description": "rim clave"}]})
    }

    fn heard(seed: u32, groove: &str) -> Audible {
        Audible::of(&now(json!(seed), groove)).unwrap()
    }

    fn library() -> Library {
        let piece = |id: &str, name: &str, seed: u32, engine: &str| {
            json!({"id": id, "name": name, "mood": "rain", "seed": seed, "engine": engine,
                "style": {"name": name, "genre": "lofi", "mood": "rain", "groove": "bossa"},
                "saved_at": "2026-12-29T18:28:30+00:00"})
        };
        let answer = json!({"ok": true,
            "piece": piece("a", "Late café", 7, "0.2.0"),
            "pieces": [piece("a", "Late café", 7, "0.2.0"), piece("b", "Old", 8, "0.1.0")],
            "playlists": [{"name": "Night work", "pieces": ["b", "a", "gone"]},
                {"name": "Empty", "pieces": []}]});
        parse_library(&answer.to_string()).unwrap()
    }

    #[test]
    fn the_piece_you_hear_has_its_grooves() {
        let heard = heard(7, "bossa");
        assert_eq!(heard.name, "Café Rain");
        assert_eq!(heard.grooves.current.as_deref(), Some("bossa"));
        let choice = &heard.grooves.choices[0];
        assert_eq!(
            (choice.name.as_str(), choice.description.as_str()),
            ("boom-bap", "classic head-nod")
        );
    }

    #[test]
    fn an_older_engine_has_no_piece_to_keep() {
        // af48631 and v0.2.0: `now` without a seed.
        let old = json!({"style": {"name": "Old", "genre": "lofi", "mood": ""}, "piece": 1});
        assert_eq!(Audible::of(&old), None);
        assert_eq!(Audible::of(&now(Value::Null, "bossa")), None);
        assert_eq!(Audible::of(&Value::Null), None);
    }

    #[test]
    fn a_library_has_pieces_and_playlists_in_order() {
        let library = library();
        let piece = &library.pieces[0];
        assert_eq!(
            [&piece.id, &piece.name, &piece.details, &piece.mood],
            ["a", "Late café", "lofi", "rain"]
        );
        let style = json!({"genre": "lofi", "key": "D", "mode": "minor", "bpm": 72.4});
        assert_eq!(details(&style), "lofi · D minor · 72 bpm");
        let names = |at: usize| -> Vec<&str> {
            let playlist = &library.playlists[at];
            library
                .pieces_of(playlist)
                .map(|piece| piece.name.as_str())
                .collect()
        };
        assert_eq!(library.playlists[0].name, "Night work");
        // An id without its piece is left out.
        assert_eq!(names(0), ["Old", "Late café"]);
        assert_eq!(names(1), Vec::<&str>::new());

        let empty = parse_library(r#"{"ok": true, "pieces": [], "playlists": []}"#);
        assert_eq!(empty, Ok(Library::default()));
    }

    #[test]
    fn a_library_action_fails_like_the_others() {
        let failed = |code: &str| {
            let answer = json!({"ok": false, "error": {"code": code, "message": "no"}});
            parse_library(&answer.to_string()).unwrap_err()
        };
        assert_eq!(failed("nothing_playing"), CtlError::NothingPlaying);
        assert_eq!(failed("not_found"), CtlError::Unavailable("no".into()));
        assert_eq!(failed("exists"), CtlError::Unavailable("no".into()));
        // An engine without the action prints its usage on stderr.
        assert_eq!(parse_library(""), Err(CtlError::Malformed));
        // An answer to something else.
        let other = r#"{"ok": true, "running": false}"#;
        assert_eq!(parse_library(other), Err(CtlError::Malformed));
        assert_eq!(parse_grooves(other), Err(CtlError::Malformed));
        assert_eq!(parse_export(other), Err(CtlError::Malformed));
    }

    #[test]
    fn what_you_hear_is_saved_when_it_plays_the_same_notes() {
        let library = library();
        // Under another name: it is the same piece.
        let saved = library.saved(&heard(7, "bossa"));
        assert_eq!(saved.map(|piece| piece.id.as_str()), Some("a"));
        // Another groove, another seed, or notes of another version aren't.
        assert_eq!(library.saved(&heard(7, "boom-bap")), None);
        assert_eq!(library.saved(&heard(9, "bossa")), None);
        assert_eq!(library.saved(&heard(8, "bossa")), None);
    }

    #[test]
    fn a_groove_waits_until_it_plays_or_another_piece_comes() {
        let pending = PendingGroove::new("bossa", &heard(7, "boom-bap"));
        assert_eq!(pending.name, "bossa");
        assert!(pending.waits(&heard(7, "boom-bap")));
        assert!(!pending.waits(&heard(7, "bossa")));
        assert!(!pending.waits(&heard(9, "boom-bap")));
        // Chosen while an earlier choice was still waiting for its bar.
        assert!(pending.waits(&heard(7, "half-time")));
    }

    #[test]
    fn a_piece_is_the_same_on_another_groove() {
        assert!(heard(7, "bossa").same_piece(&heard(7, "boom-bap")));
        assert!(!heard(7, "bossa").same_piece(&heard(9, "bossa")));
    }

    #[test]
    fn grooves_and_exports_parse() {
        let grooves = parse_grooves(
            r#"{"ok": true, "genre": "lofi", "groove": null, "grooves": [{"name": "bossa", "description": "rim clave"}]}"#,
        )
        .unwrap();
        assert_eq!(grooves.current, None);
        assert_eq!(grooves.choices.len(), 1);
        // A genre without them.
        let none = parse_grooves(r#"{"ok": true, "genre": "jazz", "groove": null, "grooves": []}"#);
        assert_eq!(none, Ok(Grooves::default()));
        assert_eq!(
            parse_export(r#"{"ok": true, "file": "/m/a.wav", "name": "A", "seconds": 91.2}"#),
            Ok(())
        );
    }

    #[test]
    fn names_are_never_options() {
        assert_eq!(
            args("rename", &[], &["a", "--force"]),
            ["ctl", "rename", "--json", "--", "a", "--force"]
        );
        assert_eq!(
            args("export", &["-o", "/m/a.wav", "--force"], &["a"]),
            [
                "ctl", "export", "--json", "-o", "/m/a.wav", "--force", "--", "a"
            ]
        );
        assert_eq!(args("library", &[], &[]), ["ctl", "library", "--json"]);
    }

    #[test]
    fn only_an_engine_with_a_library_offers_it() {
        let old = MusicState::default();
        let new = MusicState {
            audible: Some(heard(7, "bossa")),
            ..Default::default()
        };
        // The player over its socket says it, whatever is installed.
        assert!(keeps_pieces(Some(&new), false, None));
        assert!(!keeps_pieces(Some(&old), false, None));
        assert!(!keeps_pieces(Some(&old), false, Some(true)));
        // With nothing playing, or over the CLI, the library's answer does.
        for (state, over_cli) in [(None, false), (None, true), (Some(&old), true)] {
            assert!(!keeps_pieces(state, over_cli, None));
            assert!(!keeps_pieces(state, over_cli, Some(false)));
            assert!(keeps_pieces(state, over_cli, Some(true)));
        }
    }

    #[test]
    fn an_export_is_named_after_the_piece() {
        assert_eq!(wav_name("Café Rain"), "Café Rain.wav");
        assert_eq!(wav_name("a/b: c\\d?"), "a-b- c-d-.wav");
        assert_eq!(wav_name("..hidden"), "--hidden.wav");
        assert_eq!(wav_name("  "), "music.wav");
    }
}
