//! `voice_status`, `voice_install`, `voice_start`, `voice_stop`,
//! `voice_cancel` and the `voice_update` event: local dictation through the
//! TS voice pipeline. The contract is async (spec L5): start and stop answer
//! immediately, and the recording state, failures and the one-shot transcript
//! travel in `voice_update`, so the serial Desktop session never blocks on
//! capture or decode. `error` is always a code, never a raw message; this
//! client passes codes through as strings and never interprets them. While
//! the mic is open the event also carries the one-shot live `partial` (the
//! full recognized text so far), which the composer shows above the input.
//!
//! `voice_settings`, `voice_set_settings`, `voice_test_start`,
//! `voice_test_stop` and the `voice_microphone` event serve the Dictation
//! settings page: the microphone, a test of it and the vocabulary.

use super::{DesktopRpcError, bool_field, string_field, text_field, u64_field};
use serde_json::{Value, json};

/// The model download's byte progress, as `voice_status` and `voice_update`
/// report it while an install runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceDownload {
    pub done_bytes: u64,
    pub total_bytes: u64,
}

impl VoiceDownload {
    fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            done_bytes: u64_field(data, "done_bytes")?,
            total_bytes: u64_field(data, "total_bytes")?,
        })
    }
}

/// The decoded `voice_status` data and the status shape of every
/// `voice_update` payload: the backend's actual state, never an echo of a
/// request. `error` is a code (`capture_failed`, `install_failed`, …) or
/// `None`; `transcribing` is reported so a reconnect mid-decode recovers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceStatus {
    pub installed: bool,
    pub installing: bool,
    pub download: Option<VoiceDownload>,
    pub recording: bool,
    pub transcribing: bool,
    pub error: Option<String>,
}

impl VoiceStatus {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        let download = optional_object(data, "download")?
            .map(VoiceDownload::from_data)
            .transpose()?;
        let error = text_field(data, "error")?;
        if error.as_deref() == Some("") {
            return Err(DesktopRpcError::MalformedPayload(
                "error must be a non-empty code".into(),
            ));
        }
        Ok(Self {
            installed: bool_field(data, "installed")?,
            installing: bool_field(data, "installing")?,
            download,
            recording: bool_field(data, "recording")?,
            transcribing: bool_field(data, "transcribing")?,
            error,
        })
    }
}

/// The `voice_install` answer: the pinned download started in the background.
/// Progress arrives through `voice_update`, never through this response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceInstallResult {
    pub started: bool,
}

impl VoiceInstallResult {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            started: bool_field(data, "started")?,
        })
    }
}

/// The `voice_start`, `voice_stop` and `voice_cancel` answer, which share the
/// same `{ ok }` shape: the synchronous checks passed and the action was
/// handed to the worker. The outcome itself arrives through `voice_update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceOkResult {
    pub ok: bool,
}

impl VoiceOkResult {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            ok: bool_field(data, "ok")?,
        })
    }
}

/// A finished decode's text, delivered exactly once per recording in a
/// `voice_update` payload. `truncated` marks text the pipeline cut at its
/// length limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceTranscript {
    pub text: String,
    pub truncated: bool,
}

impl VoiceTranscript {
    fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            text: string_field(data, "text")?,
            truncated: bool_field(data, "truncated")?,
        })
    }
}

/// The decoded `voice_update` data: the `voice_status` shape plus the
/// one-shot transcript when a decode finishes and the one-shot live partial
/// while the mic is open (the full recognized text so far, replaced by each
/// event). Emitted on install progress (throttled), recording state changes,
/// partials, transcript delivery and errors; the recording-limit auto-stop
/// delivers its transcript the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceUpdate {
    pub status: VoiceStatus,
    pub transcript: Option<VoiceTranscript>,
    pub partial: Option<String>,
    /// How loud the voice is while the mic is open, from 0 (none) to 10; sent
    /// when it changes.
    pub level: Option<u8>,
}

impl VoiceUpdate {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        let transcript = optional_object(data, "transcript")?
            .map(VoiceTranscript::from_data)
            .transpose()?;
        let partial = text_field(data, "partial")?;
        if partial.as_deref() == Some("") {
            return Err(DesktopRpcError::MalformedPayload(
                "partial must be a non-empty string".into(),
            ));
        }
        let level = match data.get("level") {
            None | Some(Value::Null) => None,
            Some(value) => Some(voice_level(value)?),
        };
        Ok(Self {
            status: VoiceStatus::from_data(data)?,
            transcript,
            partial,
            level,
        })
    }
}

/// How loud a voice is, from 0 (none) to 10.
fn voice_level(value: &Value) -> Result<u8, DesktopRpcError> {
    value
        .as_u64()
        .and_then(|level| u8::try_from(level).ok())
        .filter(|level| *level <= 10)
        .ok_or_else(|| {
            DesktopRpcError::MalformedPayload("level must be a whole number from 0 to 10".into())
        })
}

/// A microphone the computer has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceMicrophone {
    pub id: String,
    pub name: String,
    /// The one the system uses when nothing is chosen.
    pub is_default: bool,
}

impl VoiceMicrophone {
    /// The `microphones` list; `None` while no listing has finished.
    fn list(data: &Value) -> Result<Option<Vec<Self>>, DesktopRpcError> {
        match data.get("microphones") {
            None | Some(Value::Null) => Ok(None),
            Some(value) => array(value, "microphones")?
                .iter()
                .map(|item| {
                    Ok(Self {
                        id: string_field(item, "id")?,
                        name: string_field(item, "name")?,
                        is_default: bool_field(item, "default")?,
                    })
                })
                .collect::<Result<_, _>>()
                .map(Some),
        }
    }
}

/// The microphone the user chose, connected or not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceMicrophoneChoice {
    pub id: String,
    pub name: String,
}

/// The decoded `voice_settings` data, which `voice_set_settings` answers too.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSettings {
    pub installed: bool,
    /// `None`: the system's default microphone.
    pub microphone: Option<VoiceMicrophoneChoice>,
    pub microphones: Option<Vec<VoiceMicrophone>>,
    pub vocabulary: Vec<String>,
    pub vocabulary_limit: u64,
}

impl VoiceSettings {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        let words = data.get("vocabulary").unwrap_or(&Value::Null);
        Ok(Self {
            installed: bool_field(data, "installed")?,
            microphone: optional_object(data, "microphone")?
                .map(|choice| {
                    Ok::<_, DesktopRpcError>(VoiceMicrophoneChoice {
                        id: string_field(choice, "id")?,
                        name: string_field(choice, "name")?,
                    })
                })
                .transpose()?,
            microphones: VoiceMicrophone::list(data)?,
            vocabulary: array(words, "vocabulary")?
                .iter()
                .map(|word| {
                    word.as_str().map(str::to_owned).ok_or_else(|| {
                        DesktopRpcError::MalformedPayload("vocabulary must hold text".into())
                    })
                })
                .collect::<Result<_, _>>()?,
            vocabulary_limit: u64_field(data, "vocabulary_limit")?,
        })
    }
}

/// The one setting a `voice_set_settings` request changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoiceSettingsChange {
    /// `None`: back to the system's default microphone.
    Microphone(Option<VoiceMicrophoneChoice>),
    /// The whole list.
    Vocabulary(Vec<String>),
}

impl VoiceSettingsChange {
    pub(super) fn params(&self) -> Value {
        match self {
            Self::Microphone(choice) => json!({
                "microphone": choice
                    .as_ref()
                    .map(|choice| json!({ "id": choice.id, "name": choice.name })),
            }),
            Self::Vocabulary(words) => json!({ "vocabulary": words }),
        }
    }
}

/// The decoded `voice_microphone` data: the microphones, and the running test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceMicrophoneUpdate {
    pub microphones: Option<Vec<VoiceMicrophone>>,
    /// The test has the microphone open.
    pub testing: bool,
    pub level: u8,
    /// Why a listing or a test failed, always a code.
    pub error: Option<String>,
}

impl VoiceMicrophoneUpdate {
    pub(super) fn from_data(data: &Value) -> Result<Self, DesktopRpcError> {
        Ok(Self {
            microphones: VoiceMicrophone::list(data)?,
            testing: bool_field(data, "testing")?,
            level: voice_level(data.get("level").unwrap_or(&Value::Null))?,
            error: text_field(data, "error")?,
        })
    }
}

fn array<'a>(value: &'a Value, field: &'static str) -> Result<&'a Vec<Value>, DesktopRpcError> {
    value
        .as_array()
        .ok_or_else(|| DesktopRpcError::MalformedPayload(format!("{field} must be a list")))
}

/// An optional nested object field: absent and `null` both decode to `None`,
/// anything else must be an object, matching the other optional helpers.
fn optional_object<'a>(
    data: &'a Value,
    field: &'static str,
) -> Result<Option<&'a Value>, DesktopRpcError> {
    match data.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(value) if value.is_object() => Ok(Some(value)),
        Some(_) => Err(DesktopRpcError::MalformedPayload(format!(
            "{field} must be an object or null"
        ))),
    }
}
