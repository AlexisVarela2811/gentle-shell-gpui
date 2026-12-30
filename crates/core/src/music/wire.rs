//! What gentle-stream's player speaks on its Unix socket: Python's
//! `multiprocessing.connection` frames and handshake, then JSON, one answer
//! per request and as many requests per connection as wanted. The app talks
//! to it without starting a process.
//!
//! A frame is a big-endian `i32` length and that many bytes. The player
//! challenges first, then the client does; each side proves it has the key
//! with an HMAC-SHA256 of the other's whole challenge, `{sha256}` included.

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::Sha256;

use super::library::Audible;
use super::{MusicState, cache_dir, state_of};

/// More than any answer: a state is a few KB, its genre's grooves included.
pub const MAX_ANSWER: usize = 64 * 1024;
/// Python takes no longer handshake message either.
const MAX_HANDSHAKE: usize = 256;
/// The random bytes of a challenge, as many as Python sends.
pub const NONCE: usize = 40;

const CHALLENGE: &[u8] = b"#CHALLENGE#";
const WELCOME: &[u8] = b"#WELCOME#";
const FAILURE: &[u8] = b"#FAILURE#";
const DIGEST: &[u8] = b"{sha256}";

/// Where the player keeps `player.sock` and `authkey`.
pub fn runtime_dir(runtime: Option<&OsStr>, cache: Option<&OsStr>, home: &Path) -> PathBuf {
    match runtime.filter(|dir| !dir.is_empty()) {
        Some(dir) => Path::new(dir).join("gentle-stream"),
        None => cache_dir(cache, home).join("run"),
    }
}

/// Send one frame, in one write.
pub fn write_frame(to: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    let size = i32::try_from(payload.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    to.write_all(&[&size.to_be_bytes(), payload].concat())
}

/// Read one frame of at most `max` bytes.
pub fn read_frame(from: &mut impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut size = [0; 4];
    from.read_exact(&mut size)?;
    // Negative: Python's mark for a length of 2 GB or more.
    let size = usize::try_from(i32::from_be_bytes(size))
        .ok()
        .filter(|size| *size <= max)
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut payload = vec![0; size];
    from.read_exact(&mut payload)?;
    Ok(payload)
}

/// Prove to the player that we have `key` and check that it has it too.
/// `nonce` is our challenge: fresh random bytes for every connection. A side
/// that fails its proof is [`io::ErrorKind::PermissionDenied`].
pub fn authenticate(
    stream: &mut (impl Read + Write),
    key: &[u8],
    nonce: &[u8; NONCE],
) -> io::Result<()> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let theirs = read_frame(stream, MAX_HANDSHAKE)?;
    let message = theirs
        .strip_prefix(CHALLENGE)
        .filter(|message| message.starts_with(DIGEST))
        .ok_or_else(denied)?;
    write_frame(stream, &proof(key, message))?;
    if read_frame(stream, MAX_HANDSHAKE)? != WELCOME {
        return Err(denied());
    }

    let message = [DIGEST, nonce].concat();
    write_frame(stream, &[CHALLENGE, &message[..]].concat())?;
    let answer = read_frame(stream, MAX_HANDSHAKE)?;
    // `verify_slice` compares in constant time.
    let proven = answer
        .strip_prefix(DIGEST)
        .is_some_and(|proof| mac(key, &message).verify_slice(proof).is_ok());
    if !proven {
        write_frame(stream, FAILURE)?;
        return Err(denied());
    }
    write_frame(stream, WELCOME)
}

/// The answer to a challenge's `message`.
pub fn proof(key: &[u8], message: &[u8]) -> Vec<u8> {
    [DIGEST, &mac(key, message).finalize().into_bytes()[..]].concat()
}

fn mac(key: &[u8], message: &[u8]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes a key of any length");
    mac.update(message);
    mac
}

/// The request for a ctl `action`, or `None` when only the CLI can do it:
/// `start` spawns the player and `mood` asks a model.
pub fn request(action: &str, value: Option<&str>) -> Option<Vec<u8>> {
    let request = match action {
        "status" => json!({"cmd": "state"}),
        "play" | "pause" | "toggle" | "next" | "stop" => json!({"cmd": action}),
        "volume" => {
            let percent: u32 = value?.parse().ok()?;
            json!({"cmd": "set_volume", "volume": f64::from(percent) / 100.})
        }
        "groove" => json!({"cmd": "set_groove", "groove": value?}),
        _ => return None,
    };
    Some(request.to_string().into_bytes())
}

/// Map one answer to what `ctl <action> --json` would have given. `Ok(None)`
/// is the answer to `stop`, the only one without a state. The errors carry the
/// CLI's own messages.
pub fn parse_answer(answer: &[u8]) -> Result<Option<MusicState>, String> {
    let unexpected = || "unexpected error from the player".to_string();
    let answer: Value = serde_json::from_slice(answer).map_err(|_| unexpected())?;
    match (answer["ok"].as_bool(), answer.get("state")) {
        (Some(true), Some(state)) => snapshot(state).map(Some).ok_or_else(unexpected),
        (Some(true), None) => Ok(None),
        (Some(false), _) => Err("the player is unavailable".into()),
        (None, _) => Err(unexpected()),
    }
}

/// The CLI's snapshot of a raw state: the rendered style (what the controls
/// act on) and a whole percent, rounded as Python does; plus the piece you
/// hear, which the CLI leaves out.
fn snapshot(state: &Value) -> Option<MusicState> {
    let style = &state["style"];
    let percent = (state["volume"].as_f64()? * 100.).round_ties_even();
    Some(MusicState {
        audible: Audible::of(&state["now"]),
        ..state_of(&json!({
            "playing": state["playing"].as_bool()?,
            "volume": percent,
            "name": style["name"].as_str()?,
            "genre": style["genre"].as_str()?,
            "mood": style["mood"].as_str()?,
        }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// The player's side, already written; what we send is kept.
    struct Scripted {
        input: Cursor<Vec<u8>>,
        sent: Vec<u8>,
    }

    impl Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Scripted {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.sent.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn frame(payload: &[u8]) -> Vec<u8> {
        let mut out = (payload.len() as i32).to_be_bytes().to_vec();
        out.extend_from_slice(payload);
        out
    }

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap())
            .collect()
    }

    /// Python's `hmac.new(bytes(range(32)), b"{sha256}" + 40 * b"S", "sha256")`.
    const OURS: &str = "9ecba82b3076db7418dd5807bbadc8fd12c6dff75fd73dc42fea8fb63c8963f3";
    /// The same over `b"{sha256}" + 40 * b"C"`.
    const THEIRS: &str = "cecc33ea6c9e8f018ca54ad6685c516f83ef59c64549da842f47c27a864cc0c9";

    fn key() -> Vec<u8> {
        (0..32).collect()
    }

    fn handshake(frames: &[&[u8]]) -> (io::Result<()>, Vec<u8>) {
        let mut stream = Scripted {
            input: Cursor::new(frames.iter().flat_map(|f| frame(f)).collect()),
            sent: Vec::new(),
        };
        let result = authenticate(&mut stream, &key(), &[b'C'; NONCE]);
        (result, stream.sent)
    }

    fn challenge() -> Vec<u8> {
        [CHALLENGE, DIGEST, &[b'S'; NONCE]].concat()
    }

    fn prefixed(mac: &str) -> Vec<u8> {
        [DIGEST, &hex(mac)].concat()
    }

    #[test]
    fn mac_matches_rfc_4231() {
        // Test case 2.
        let mac = mac(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            mac.finalize().into_bytes().to_vec(),
            hex("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
    }

    #[test]
    fn handshake_proves_both_sides() {
        let (result, sent) = handshake(&[&challenge(), WELCOME, &prefixed(THEIRS)]);
        assert!(result.is_ok(), "{result:?}");
        let expected = [
            frame(&prefixed(OURS)),
            frame(&[CHALLENGE, DIGEST, &[b'C'; NONCE]].concat()),
            frame(WELCOME),
        ];
        assert_eq!(sent, expected.concat());
    }

    #[test]
    fn handshake_stops_when_either_side_fails() {
        let denied = |frames: &[&[u8]]| {
            let (result, sent) = handshake(frames);
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            sent
        };
        // The player refused our proof.
        assert_eq!(denied(&[&challenge(), FAILURE]), frame(&prefixed(OURS)));
        // The player failed its own.
        for wrong in [prefixed(OURS), hex(THEIRS), DIGEST.to_vec(), Vec::new()] {
            let sent = denied(&[&challenge(), WELCOME, &wrong]);
            assert!(sent.ends_with(&frame(FAILURE)));
        }
        // No challenge, or one for another digest: nothing is signed.
        assert_eq!(denied(&[b"hello"]), b"");
        let md5 = [CHALLENGE, &[b'S'; 20]].concat();
        assert_eq!(denied(&[&md5]), b"");
    }

    #[test]
    fn frames_round_trip_and_are_bounded() {
        let mut out = Vec::new();
        write_frame(&mut out, b"hi").unwrap();
        assert_eq!(out, b"\0\0\0\x02hi");
        assert_eq!(read_frame(&mut &out[..], 2).unwrap(), b"hi");

        let kind = |bytes: &[u8]| read_frame(&mut &bytes[..], 2).unwrap_err().kind();
        assert_eq!(kind(b"\0\0\0\x03abc"), io::ErrorKind::InvalidData);
        // -1 announces a 64-bit length, always past the limit.
        assert_eq!(kind(b"\xff\xff\xff\xff"), io::ErrorKind::InvalidData);
        assert_eq!(kind(b"\0\0\0\x02h"), io::ErrorKind::UnexpectedEof);
        assert_eq!(kind(b"\0\0"), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn requests_cover_what_needs_no_model_and_no_start() {
        let sent = |action, value| {
            request(action, value).map(|bytes| serde_json::from_slice::<Value>(&bytes).unwrap())
        };
        assert_eq!(sent("status", None), Some(json!({"cmd": "state"})));
        for action in ["play", "pause", "toggle", "next", "stop"] {
            assert_eq!(sent(action, None), Some(json!({"cmd": action})));
        }
        assert_eq!(
            sent("volume", Some("60")),
            Some(json!({"cmd": "set_volume", "volume": 0.6}))
        );
        assert_eq!(
            sent("groove", Some("bossa")),
            Some(json!({"cmd": "set_groove", "groove": "bossa"}))
        );
        assert_eq!(sent("groove", None), None);
        assert_eq!(sent("start", None), None);
        assert_eq!(sent("mood", Some("rain")), None);
    }

    #[test]
    fn a_state_maps_like_the_ctl_snapshot() {
        // The rendered style, not the one still in the buffer; v0.2.0 adds
        // the device, af48631 has none.
        let answer = br#"{"ok": true, "state": {"pid": 1, "playing": true, "volume": 0.5549,
            "level": 0.1, "backend": "synth",
            "now": {"style": {"name": "Old", "genre": "lofi", "mood": ""}, "piece": 1, "bar": 2},
            "style": {"name": "Cafe Rain", "genre": "jazz", "mood": "rainy cafe", "bpm": 90},
            "device": null, "device_missing": null}}"#;
        let ctl = r#"{"ok": true, "running": true, "playing": true, "volume": 55,
            "name": "Cafe Rain", "genre": "jazz", "mood": "rainy cafe"}"#
            .replace('\n', " ");
        let state = parse_answer(answer).unwrap();
        assert!(state.is_some());
        assert_eq!(state, super::super::parse_ctl(&ctl).unwrap());
    }

    #[test]
    fn a_state_brings_the_piece_you_hear() {
        // The audible one, not the one being rendered.
        let answer = br#"{"ok": true, "state": {"playing": true, "volume": 0.5,
            "now": {"style": {"name": "Heard", "genre": "lofi", "mood": ""}, "seed": 7,
                "engine": "0.2.0", "playlist": null, "groove": "bossa",
                "grooves": [{"name": "bossa", "description": "rim clave"}]},
            "style": {"name": "Next", "genre": "jazz", "mood": ""}}}"#;
        let state = parse_answer(answer).unwrap().unwrap();
        assert_eq!(state.name, "Next");
        let heard = state.audible.unwrap();
        assert_eq!(heard.name, "Heard");
        assert_eq!(heard.grooves.current.as_deref(), Some("bossa"));
    }

    #[test]
    fn other_answers() {
        assert_eq!(parse_answer(br#"{"ok": true}"#), Ok(None));
        assert_eq!(
            parse_answer(br#"{"ok": false, "error": "bad request: 'volume'"}"#),
            Err("the player is unavailable".into())
        );
        let unexpected = Err("unexpected error from the player".to_string());
        assert_eq!(parse_answer(b"not json"), unexpected);
        assert_eq!(parse_answer(b"[]"), unexpected);
        assert_eq!(
            parse_answer(br#"{"ok": true, "state": {"playing": true}}"#),
            unexpected
        );
    }

    #[test]
    fn runtime_dir_follows_gentle_stream() {
        let home = Path::new("/home/u");
        let dir = |runtime: Option<&str>, cache: Option<&str>| {
            runtime_dir(runtime.map(OsStr::new), cache.map(OsStr::new), home)
        };
        assert_eq!(
            dir(Some("/run/1"), Some("/c")),
            Path::new("/run/1/gentle-stream")
        );
        assert_eq!(dir(Some(""), Some("/c")), Path::new("/c/gentle-stream/run"));
        assert_eq!(
            dir(None, None),
            Path::new("/home/u/.cache/gentle-stream/run")
        );
    }
}
