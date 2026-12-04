//! Pure-Rust, zero-allocation digital signal processing for Lunamix.
//!
//! All processing assumes 48 kHz, 32-bit floating-point interleaved stereo audio.

pub mod dynamics;
pub mod eq;
pub mod meter;
pub mod mixer;
pub mod processors;
pub mod resampler;
pub mod rnnoise;
pub mod spectrum;

pub use dynamics::{
    BrickwallLimiter, BroadcastCompressor, ChannelDuckParams, CompressorParams, DeEsser,
    DeEsserParams, MicLimiterParams, SidechainDucker,
};
pub use eq::{
    default_eq_bands, ChannelEqParams, EqBandParams, EqFilterKind, ParametricEq, EQ_BAND_COUNT,
    EQ_BAND_FREQS, EQ_MAX_FREQ_HZ, EQ_MAX_GAIN_DB, EQ_MAX_Q, EQ_MIN_FREQ_HZ, EQ_MIN_GAIN_DB,
    EQ_MIN_Q,
};
pub use meter::{MeterReading, PeakRmsMeter};
pub use mixer::{
    ChannelMixParams, DualSubmixMixer, MasterMixParams, MicDspParams, MixerMetersSnapshot,
};
pub use processors::{BiquadHighPass, SoftLimiter, StereoNoiseGate};
pub use resampler::{ResampleResult, StereoResampler};
pub use rnnoise::{RnnoiseParams, RnnoiseSuppressor, RNNOISE_FRAME_SIZE};
pub use spectrum::{SpectrumAnalyzer, EQ_SPECTRUM_BINS};

use std::sync::atomic::{AtomicU32, Ordering};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
pub const BLOCK_FRAMES: usize = 480;
pub const BLOCK_SAMPLES: usize = BLOCK_FRAMES * CHANNELS;
pub const MAX_CHANNELS: usize = 8;

pub const MIN_GAIN_DB: f32 = -60.0;
pub const MAX_GAIN_DB: f32 = 12.0;
pub const UNITY_GAIN_NORM: f32 = 60.0 / 72.0;
pub const ZERO_GAIN_EPSILON: f32 = 1e-6;
pub const CLIP_THRESHOLD_DB: f32 = -0.5;
/// Linear amplitude corresponding to `-0.5 dBFS` (`10^(-0.5 / 20)`).
pub const CLIP_THRESHOLD_LINEAR: f32 = 0.944_060_9;
/// Clip indicator hold duration at 48 kHz (2.0 seconds).
pub const CLIP_HOLD_FRAMES: u32 = SAMPLE_RATE * 2;

/// Target mix bus identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum MixBus {
    Monitor,
    Stream,
}

/// Lock-free atomic `f32` wrapper using bit-cast storage in `AtomicU32`.
#[repr(transparent)]
#[derive(Debug)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    /// Creates a new atomic `f32` initialized to `v`.
    #[must_use]
    pub fn new(v: f32) -> Self {
        Self(AtomicU32::new(v.to_bits()))
    }

    /// Loads the current `f32` value with the given memory ordering.
    #[inline]
    #[must_use]
    pub fn load(&self, ordering: Ordering) -> f32 {
        f32::from_bits(self.0.load(ordering))
    }

    /// Stores a new `f32` value with the given memory ordering.
    #[inline]
    pub fn store(&self, v: f32, ordering: Ordering) {
        self.0.store(v.to_bits(), ordering);
    }
}

impl Default for AtomicF32 {
    fn default() -> Self {
        Self::new(0.0)
    }
}

/// Converts a normalized UI fader position (`0.0..=1.0`) to decibels (`-60.0..=+12.0`).
///
/// Values `<= ZERO_GAIN_EPSILON` or non-finite values return `f32::NEG_INFINITY`.
#[inline]
#[must_use]
pub fn normalized_to_db(norm: f32) -> f32 {
    if !norm.is_finite() || norm <= ZERO_GAIN_EPSILON {
        return f32::NEG_INFINITY;
    }
    let clamped = norm.clamp(0.0, 1.0);
    MIN_GAIN_DB + clamped * (MAX_GAIN_DB - MIN_GAIN_DB)
}

/// Converts a decibel value to linear amplitude gain.
///
/// Non-finite negative values (`-inf`) return `0.0`.
#[inline]
#[must_use]
pub fn db_to_linear(db: f32) -> f32 {
    if !db.is_finite() {
        return if db.is_sign_negative() { 0.0 } else { 1.0 };
    }
    10.0_f32.powf(db * 0.05)
}

/// Converts a normalized UI fader value (`0.0..=1.0`) directly to linear amplitude gain.
#[inline]
#[must_use]
pub fn normalized_to_linear(norm: f32) -> f32 {
    let db = normalized_to_db(norm);
    db_to_linear(db)
}

/// Converts a linear amplitude (`>= 0.0`) to decibels (`dBFS`).
#[inline]
#[must_use]
pub fn linear_to_db(linear: f32) -> f32 {
    if !linear.is_finite() || linear <= ZERO_GAIN_EPSILON {
        return f32::NEG_INFINITY;
    }
    20.0 * linear.abs().log10()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_gain_curve_endpoints_and_unity() {
        assert_eq!(normalized_to_linear(0.0), 0.0);
        assert!(normalized_to_db(0.0).is_infinite() && normalized_to_db(0.0).is_sign_negative());

        let unity = normalized_to_linear(UNITY_GAIN_NORM);
        assert!((unity - 1.0).abs() < 1e-5, "unity gain was {unity}");

        let max_gain = normalized_to_linear(1.0);
        assert!((max_gain - 3.981_071_7).abs() < 1e-4, "+12 dB gain was {max_gain}");
    }

    #[test]
    fn gain_curve_is_monotonic_and_nan_safe() {
        assert_eq!(normalized_to_linear(f32::NAN), 0.0);
        assert_eq!(normalized_to_linear(-0.5), 0.0);
        assert!((normalized_to_linear(2.0) - normalized_to_linear(1.0)).abs() < 1e-6);

        let mut prev = 0.0;
        for step in 1..=100 {
            let norm = step as f32 / 100.0;
            let lin = normalized_to_linear(norm);
            assert!(lin > prev, "expected monotonic increase at step {step}");
            prev = lin;
        }
    }

    #[test]
    fn atomic_f32_roundtrip() {
        let a = AtomicF32::new(UNITY_GAIN_NORM);
        assert!((a.load(Ordering::Relaxed) - UNITY_GAIN_NORM).abs() < f32::EPSILON);
        a.store(0.42, Ordering::Relaxed);
        assert!((a.load(Ordering::Relaxed) - 0.42).abs() < f32::EPSILON);
    }
}
