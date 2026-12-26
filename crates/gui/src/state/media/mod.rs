//! Media handling for the WhatsApp UI.
//!
//! Contains [`RecordingState`] for the PTT voice-message state machine.

/// Recording state for PTT voice messages.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingState {
    /// Not recording.
    #[default]
    Idle,
    /// Currently recording audio.
    Recording,
    /// Processing recorded audio (encoding, sending).
    Processing,
}

impl RecordingState {
    /// Check if currently recording.
    pub fn is_recording(&self) -> bool {
        matches!(self, Self::Recording)
    }
}
