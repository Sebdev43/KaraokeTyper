//! What the overlay tells the user about a dictation: which engine runs it and,
//! when it fails, why — as a short code the overlay translates into an action.
//! Pure classification here; `lib.rs` does the emitting.

use crate::stt::EngineType;
use serde::Serialize;

/// A dictation failure the user can act on. Serialised as the code the overlay
/// looks up in its catalogue (`overlay.errors.<code>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayError {
    /// The microphone delivered nothing.
    NoAudio,
    /// The microphone stream never started.
    MicFailed,
    /// No usable model file for the configured engine.
    ModelMissing,
    /// A step ran past its deadline.
    Timeout,
    /// Any other transcription failure.
    TranscriptionFailed,
    /// The text was transcribed but could not be typed into the active window.
    TypingFailed,
}

impl OverlayError {
    /// Classify an error from the start or stop pipeline. The pipeline reports
    /// `String`s; these are the phrases it is known to use (see `lib.rs`,
    /// `stt/runtime.rs`).
    #[must_use]
    pub fn from_pipeline(message: &str) -> Self {
        let m = message.to_ascii_lowercase();
        if m.contains("timed out") || m.contains("timeout") {
            Self::Timeout
        } else if m.contains("no audio captured") {
            Self::NoAudio
        } else if m.contains("microphone") || m.contains("audio worker") {
            Self::MicFailed
        } else if m.contains("no model downloaded")
            || m.contains("is not installed")
            || m.contains("model not found")
            || m.contains("(ggml)")
        {
            Self::ModelMissing
        } else {
            Self::TranscriptionFailed
        }
    }
}

/// Short engine name for the overlay and the settings footer.
#[must_use]
pub fn engine_label(engine: EngineType) -> &'static str {
    match engine {
        EngineType::Whisper => "Whisper",
        EngineType::Parakeet => "Parakeet",
        EngineType::SenseVoice => "SenseVoice",
        EngineType::Moonshine => "Moonshine",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_errors_map_to_actionable_codes() {
        let cases = [
            ("No audio captured", OverlayError::NoAudio),
            (
                "Microphone did not deliver audio in time",
                OverlayError::MicFailed,
            ),
            ("Audio worker not running", OverlayError::MicFailed),
            ("Transcription timed out after 64s", OverlayError::Timeout),
            (
                "No model downloaded. Download a model from Settings → STT Models.",
                OverlayError::ModelMissing,
            ),
            (
                "Parakeet V3 (FR + UE) is not installed. Download it from Settings.",
                OverlayError::ModelMissing,
            ),
            ("model not found: /x.gguf", OverlayError::ModelMissing),
            (
                "STT engine not initialized",
                OverlayError::TranscriptionFailed,
            ),
        ];
        for (message, expected) in cases {
            assert_eq!(OverlayError::from_pipeline(message), expected, "{message}");
        }
    }

    #[test]
    fn error_codes_serialise_as_the_overlay_keys() {
        assert_eq!(
            serde_json::to_string(&OverlayError::ModelMissing).unwrap(),
            "\"model_missing\""
        );
        assert_eq!(
            serde_json::to_string(&OverlayError::TypingFailed).unwrap(),
            "\"typing_failed\""
        );
    }
}
