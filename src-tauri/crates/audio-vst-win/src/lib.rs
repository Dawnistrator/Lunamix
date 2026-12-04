//! Crash-safe Windows VST3 & VST 2.4 plugin host for Lunamix.
//!
//! All plugin loading, COM interaction, native GUI hosting, and teardown run on a single
//! dedicated COM STA worker thread ([`VstManager`]), while [`RtVstPlugin`] runs lock-free and
//! allocation-free on the real-time audio mixing thread.

pub mod dialog;
pub mod manager;
pub mod scanner;
pub mod vst2;
pub mod vst3_slot;

pub use dialog::{pick_vst_file_dialog, pick_vst_folder_dialog};
pub use manager::{LoadedVstResult, VstManager};
pub use scanner::{default_vst_scan_paths, scan_vst_plugins_in_paths};
pub use vst2::Vst2AudioRunner;
pub use vst3_slot::Vst3AudioRunner;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum number of VST inserts per mixer channel strip.
pub const MAX_VST_SLOTS_PER_CHANNEL: usize = 4;

/// Maximum parameter count surfaced to the UI rack for responsive serialization.
pub(crate) const MAX_EXPOSED_VST_PARAMS: usize = 256;

/// Supported external plugin binary format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VstFormat {
    Vst3,
    Vst2,
}

/// Metadata discovered during safe static PE/bundle filesystem scanning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredVstPlugin {
    pub path: String,
    pub name: String,
    pub vendor: String,
    pub format: VstFormat,
}

/// Normalized plugin parameter descriptor + live formatted display value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VstParamInfo {
    pub id: u32,
    pub name: String,
    pub units: String,
    pub value: f32,
    pub default_value: f32,
    pub display_value: String,
    pub step_count: i32,
}

/// Complete UI snapshot of one active VST insert slot on a mixer channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VstSlotSnapshot {
    pub slot_id: u64,
    pub name: String,
    pub path: String,
    pub format: VstFormat,
    pub bypassed: bool,
    pub has_native_gui: bool,
    pub gui_open: bool,
    pub params: Vec<VstParamInfo>,
}

/// Serializable persistent plugin slot configuration stored in `config.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedVstSlotConfig {
    pub path: String,
    pub format: VstFormat,
    #[serde(default)]
    pub bypassed: bool,
    #[serde(default)]
    pub params: Vec<(u32, f32)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_hex: Option<String>,
}

/// Host-level errors surfaced synchronously back to Tauri UI commands.
#[derive(Debug, Error)]
pub enum VstHostError {
    #[error("plugin file not found: {0}")]
    NotFound(String),
    #[error("unsupported plugin format for path: {0}")]
    UnsupportedFormat(String),
    #[error("plugin host load failed: {0}")]
    LoadFailed(String),
    #[error("plugin host operation failed: {0}")]
    OperationFailed(String),
    #[error("VST host worker thread unavailable")]
    WorkerUnavailable,
}

/// Real-time audio-thread plugin runner (`Send`, zero heap allocations in `process_interleaved`).
pub enum RtVstPlugin {
    Vst3(Box<Vst3AudioRunner>),
    Vst2(Box<Vst2AudioRunner>),
}

impl RtVstPlugin {
    /// Processes interleaved 48 kHz stereo audio in-place with zero allocations and NaN protection.
    pub fn process_interleaved(&mut self, stereo: &mut [f32]) {
        match self {
            Self::Vst3(runner) => runner.process_interleaved(stereo),
            Self::Vst2(runner) => runner.process_interleaved(stereo),
        }
    }
}

/// Sanitizes an audio sample leaving a third-party plugin so NaNs or extreme spikes never corrupt the mixer bus.
#[inline]
pub(crate) fn sanitize_vst_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-4.0, 4.0)
    } else {
        0.0
    }
}

/// Encodes binary bytes as lowercase hexadecimal text without external crate overhead.
#[must_use]
pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decodes hexadecimal text produced by [`encode_hex`].
#[must_use]
pub fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let bytes = hex.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_works() {
        let raw = vec![0x00, 0x5f, 0xa2, 0xff, 0x10];
        let hex = encode_hex(&raw);
        assert_eq!(hex, "005fa2ff10");
        assert_eq!(decode_hex(&hex), Some(raw));
        assert_eq!(decode_hex("abc"), None);
        assert_eq!(decode_hex("zzzz"), None);
    }
}
