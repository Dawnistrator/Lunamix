//! Zero-allocation 10-band stereo parametric equalizer (Low Shelf, Peaking, High Shelf, High Pass, Low Pass) with smooth preamp.

use std::f32::consts::{FRAC_1_SQRT_2, TAU};

use crate::{db_to_linear, SAMPLE_RATE};

/// Number of equalizer bands per channel strip (ISO 10-band centers, user-editable Hz).
pub const EQ_BAND_COUNT: usize = 10;

/// Minimum per-band gain and preamp in decibels.
pub const EQ_MIN_GAIN_DB: f32 = -12.0;

/// Maximum per-band gain and preamp in decibels.
pub const EQ_MAX_GAIN_DB: f32 = 12.0;

/// Minimum center/cutoff frequency in Hz.
pub const EQ_MIN_FREQ_HZ: f32 = 20.0;

/// Maximum center/cutoff frequency in Hz.
pub const EQ_MAX_FREQ_HZ: f32 = 18_000.0;

/// Minimum filter resonance (`Q`) factor.
pub const EQ_MIN_Q: f32 = 0.3;

/// Maximum filter resonance (`Q`) factor.
pub const EQ_MAX_Q: f32 = 8.0;

/// Default ISO 10-band center/shelf frequencies in Hz.
pub const EQ_BAND_FREQS: [f32; EQ_BAND_COUNT] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];

/// Filter topology for an individual parametric equalizer band.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "lowercase"))]
pub enum EqFilterKind {
    LowShelf = 0,
    #[default]
    Peak = 1,
    HighShelf = 2,
    HighPass = 3,
    LowPass = 4,
}

impl EqFilterKind {
    /// Converts a serialized/atomic `u8` tag into `EqFilterKind` (defaults unknown tags to `Peak`).
    #[must_use]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::LowShelf,
            2 => Self::HighShelf,
            3 => Self::HighPass,
            4 => Self::LowPass,
            _ => Self::Peak,
        }
    }
}

/// Complete parameter block for a single parametric EQ band.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct EqBandParams {
    pub enabled: bool,
    pub kind: EqFilterKind,
    pub freq_hz: f32,
    pub gain_db: f32,
    pub q: f32,
}

impl Default for EqBandParams {
    fn default() -> Self {
        Self {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: 1_000.0,
            gain_db: 0.0,
            q: 1.4,
        }
    }
}

/// Returns the default ISO 10-band parametric EQ layout (`32 Hz LS`, 8× `Peak`, `16 kHz HS`).
#[must_use]
pub const fn default_eq_bands() -> [EqBandParams; EQ_BAND_COUNT] {
    [
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::LowShelf,
            freq_hz: EQ_BAND_FREQS[0],
            gain_db: 0.0,
            q: FRAC_1_SQRT_2,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[1],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[2],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[3],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[4],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[5],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[6],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[7],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::Peak,
            freq_hz: EQ_BAND_FREQS[8],
            gain_db: 0.0,
            q: 1.4,
        },
        EqBandParams {
            enabled: true,
            kind: EqFilterKind::HighShelf,
            freq_hz: EQ_BAND_FREQS[9],
            gain_db: 0.0,
            q: FRAC_1_SQRT_2,
        },
    ]
}

/// Lock-free parameter snapshot for a channel's 10-band parametric equalizer.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct ChannelEqParams {
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands: [EqBandParams; EQ_BAND_COUNT],
}

impl Default for ChannelEqParams {
    fn default() -> Self {
        Self {
            enabled: false,
            preamp_db: 0.0,
            bands: default_eq_bands(),
        }
    }
}

impl ChannelEqParams {
    /// Returns `true` when global EQ is enabled and at least one band or preamp alters the signal.
    #[must_use]
    pub fn is_active(&self) -> bool {
        if !self.enabled {
            return false;
        }
        if self.preamp_db.is_finite() && self.preamp_db.abs() >= 0.05 {
            return true;
        }
        self.bands.iter().any(|band| {
            band.enabled
                && (matches!(band.kind, EqFilterKind::HighPass | EqFilterKind::LowPass)
                    || (band.gain_db.is_finite() && band.gain_db.abs() >= 0.05))
        })
    }
}

#[derive(Debug, Clone, Copy)]
struct StereoBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
}

impl StereoBiquad {
    const fn unity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        }
    }

    fn set_unity_coeffs(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
    }

    fn set_coefficients(&mut self, sample_rate: u32, band: &EqBandParams) {
        let is_pass = matches!(band.kind, EqFilterKind::HighPass | EqFilterKind::LowPass);
        if !band.enabled || (!is_pass && band.gain_db.abs() < 0.05) {
            self.set_unity_coeffs();
            return;
        }

        let sr = (sample_rate.max(1)) as f32;
        let fc = band.freq_hz.clamp(EQ_MIN_FREQ_HZ, (sr * 0.45).min(EQ_MAX_FREQ_HZ));
        let q = band.q.clamp(EQ_MIN_Q, EQ_MAX_Q);
        let w0 = TAU * (fc / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);
        let a = 10.0_f32.powf(band.gain_db * 0.025);

        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            EqFilterKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cos_w0,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos_w0,
                1.0 - alpha / a,
            ),
            EqFilterKind::LowShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                    a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                    (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            EqFilterKind::HighShelf => {
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                (
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                    a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                    (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                    2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                    (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
                )
            }
            EqFilterKind::HighPass => (
                (1.0 + cos_w0) * 0.5,
                -(1.0 + cos_w0),
                (1.0 + cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
            EqFilterKind::LowPass => (
                (1.0 - cos_w0) * 0.5,
                1.0 - cos_w0,
                (1.0 - cos_w0) * 0.5,
                1.0 + alpha,
                -2.0 * cos_w0,
                1.0 - alpha,
            ),
        };

        let inv_a0 = 1.0 / a0;
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b2 * inv_a0;
        self.a1 = a1 * inv_a0;
        self.a2 = a2 * inv_a0;
    }

    fn process_interleaved(&mut self, stereo: &mut [f32]) {
        for pair in stereo.chunks_exact_mut(2) {
            let xl = if pair[0].is_finite() { pair[0] } else { 0.0 };
            let yl = self.b0 * xl + self.z1_l;
            self.z1_l = self.b1 * xl - self.a1 * yl + self.z2_l;
            self.z2_l = self.b2 * xl - self.a2 * yl;
            if self.z1_l.abs() < 1e-20 {
                self.z1_l = 0.0;
            }
            if self.z2_l.abs() < 1e-20 {
                self.z2_l = 0.0;
            }
            pair[0] = yl;

            let xr = if pair[1].is_finite() { pair[1] } else { 0.0 };
            let yr = self.b0 * xr + self.z1_r;
            self.z1_r = self.b1 * xr - self.a1 * yr + self.z2_r;
            self.z2_r = self.b2 * xr - self.a2 * yr;
            if self.z1_r.abs() < 1e-20 {
                self.z1_r = 0.0;
            }
            if self.z2_r.abs() < 1e-20 {
                self.z2_r = 0.0;
            }
            pair[1] = yr;
        }
    }

    fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }
}

fn sanitize_band(raw: &EqBandParams, sample_rate: u32) -> EqBandParams {
    let max_freq = ((sample_rate.max(1) as f32) * 0.45).min(EQ_MAX_FREQ_HZ);
    let freq_hz = if raw.freq_hz.is_finite() {
        raw.freq_hz.clamp(EQ_MIN_FREQ_HZ, max_freq)
    } else {
        1_000.0
    };
    let gain_db = if raw.gain_db.is_finite() {
        raw.gain_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
    } else {
        0.0
    };
    let q = if raw.q.is_finite() {
        raw.q.clamp(EQ_MIN_Q, EQ_MAX_Q)
    } else {
        1.0
    };
    EqBandParams {
        enabled: raw.enabled,
        kind: raw.kind,
        freq_hz,
        gain_db,
        q,
    }
}

fn band_changed(a: &EqBandParams, b: &EqBandParams) -> bool {
    a.enabled != b.enabled
        || a.kind != b.kind
        || (a.freq_hz - b.freq_hz).abs() > 1e-2
        || (a.gain_db - b.gain_db).abs() > 1e-3
        || (a.q - b.q).abs() > 1e-3
}

/// Zero-allocation 10-band stereo parametric equalizer with smooth output preamp.
#[derive(Debug, Clone)]
pub struct ParametricEq {
    sample_rate: u32,
    stages: [StereoBiquad; EQ_BAND_COUNT],
    last_bands: [EqBandParams; EQ_BAND_COUNT],
    prev_preamp_lin: f32,
}

impl ParametricEq {
    /// Creates a new flat 10-band stereo parametric equalizer for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            stages: [StereoBiquad::unity(); EQ_BAND_COUNT],
            last_bands: default_eq_bands(),
            prev_preamp_lin: 1.0,
        }
    }

    /// Applies enabled parametric EQ bands and output preamp to interleaved stereo samples in-place.
    pub fn process_interleaved(&mut self, stereo: &mut [f32], params: &ChannelEqParams) {
        if !params.enabled {
            self.prev_preamp_lin = 1.0;
            return;
        }

        for (b, raw_band) in params.bands.iter().enumerate() {
            let clean = sanitize_band(raw_band, self.sample_rate);
            if band_changed(&clean, &self.last_bands[b]) {
                self.stages[b].set_coefficients(self.sample_rate, &clean);
                self.last_bands[b] = clean;
            }

            let is_pass = matches!(clean.kind, EqFilterKind::HighPass | EqFilterKind::LowPass);
            if clean.enabled && (is_pass || clean.gain_db.abs() >= 0.05) {
                self.stages[b].process_interleaved(stereo);
            }
        }

        let preamp_db = if params.preamp_db.is_finite() {
            params.preamp_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
        } else {
            0.0
        };
        let target_lin = if preamp_db.abs() < 0.05 {
            1.0
        } else {
            db_to_linear(preamp_db)
        };

        let frames = stereo.len() / 2;
        if frames > 0 && ((self.prev_preamp_lin - 1.0).abs() > 1e-4 || (target_lin - 1.0).abs() > 1e-4) {
            let start = self.prev_preamp_lin;
            let step = (target_lin - start) / frames as f32;
            for (f, pair) in stereo.chunks_exact_mut(2).enumerate() {
                let g = start + step * (f as f32 + 1.0);
                pair[0] *= g;
                pair[1] *= g;
            }
        }
        self.prev_preamp_lin = target_lin;
    }

    /// Zeros internal biquad delay lines across all 10 bands.
    pub fn reset(&mut self) {
        for stage in &mut self.stages {
            stage.reset();
        }
        self.prev_preamp_lin = 1.0;
    }
}

impl Default for ParametricEq {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms_stereo(buf: &[f32]) -> f32 {
        let sum: f32 = buf.iter().map(|s| s * s).sum();
        (sum / buf.len().max(1) as f32).sqrt()
    }

    fn make_sine(freq_hz: f32, frames: usize, amp: f32) -> Vec<f32> {
        let mut out = vec![0.0_f32; frames * 2];
        for (i, lr) in out.chunks_exact_mut(2).enumerate() {
            let v = (TAU * freq_hz * (i as f32) / SAMPLE_RATE as f32).sin() * amp;
            lr[0] = v;
            lr[1] = v;
        }
        out
    }

    #[test]
    fn bypass_and_flat_eq_are_bit_exact() {
        let mut eq = ParametricEq::new(SAMPLE_RATE);
        let src = make_sine(1_000.0, 960, 0.25);

        let mut bands = default_eq_bands();
        bands[5].gain_db = 12.0;

        let mut bypassed = src.clone();
        eq.process_interleaved(
            &mut bypassed,
            &ChannelEqParams {
                enabled: false,
                preamp_db: 6.0,
                bands,
            },
        );
        assert_eq!(bypassed, src);

        let mut flat = src.clone();
        eq.process_interleaved(
            &mut flat,
            &ChannelEqParams {
                enabled: true,
                preamp_db: 0.0,
                bands: default_eq_bands(),
            },
        );
        assert_eq!(flat, src);
    }

    #[test]
    fn peaking_band_and_custom_hz_shift_target_frequency() {
        let frames = 4_800;
        let src_1k = make_sine(1_000.0, frames, 0.2);
        let ref_1k = rms_stereo(&src_1k[src_1k.len() / 2..]);

        let mut bands = default_eq_bands();
        bands[5].gain_db = 6.0; // Default Band 5 = 1,000 Hz

        let mut eq_boost = ParametricEq::new(SAMPLE_RATE);
        let mut boosted = src_1k.clone();
        eq_boost.process_interleaved(
            &mut boosted,
            &ChannelEqParams {
                enabled: true,
                preamp_db: 0.0,
                bands,
            },
        );
        let boost_db = 20.0 * (rms_stereo(&boosted[boosted.len() / 2..]) / ref_1k).log10();
        assert!(
            (boost_db - 6.0).abs() < 0.35,
            "expected ~+6 dB at 1 kHz, got {boost_db:.2} dB"
        );

        // Now retune Band 5 frequency from 1,000 Hz -> 1,500 Hz and verify 1,500 Hz receives ~+6 dB.
        bands[5].freq_hz = 1_500.0;
        let src_1k5 = make_sine(1_500.0, frames, 0.2);
        let ref_1k5 = rms_stereo(&src_1k5[src_1k5.len() / 2..]);
        let mut shifted = src_1k5;
        eq_boost.reset();
        eq_boost.process_interleaved(
            &mut shifted,
            &ChannelEqParams {
                enabled: true,
                preamp_db: 0.0,
                bands,
            },
        );
        let shifted_db = 20.0 * (rms_stereo(&shifted[shifted.len() / 2..]) / ref_1k5).log10();
        assert!(
            (shifted_db - 6.0).abs() < 0.35,
            "expected ~+6 dB at retuned 1,500 Hz, got {shifted_db:.2} dB"
        );
    }

    #[test]
    fn low_and_high_shelves_shape_extremes() {
        let frames = 9_600;
        let low_src = make_sine(30.0, frames, 0.2);
        let low_ref = rms_stereo(&low_src[low_src.len() / 2..]);

        let mut bands = default_eq_bands();
        bands[0].freq_hz = 80.0;
        bands[0].gain_db = 6.0;
        bands[9].freq_hz = 10_000.0;
        bands[9].gain_db = -6.0;
        let params = ChannelEqParams {
            enabled: true,
            preamp_db: 0.0,
            bands,
        };

        let mut eq = ParametricEq::new(SAMPLE_RATE);
        let mut low_boosted = low_src;
        eq.process_interleaved(&mut low_boosted, &params);
        let low_db = 20.0 * (rms_stereo(&low_boosted[low_boosted.len() / 2..]) / low_ref).log10();
        assert!(low_db > 4.5, "expected low shelf boost at 30 Hz, got {low_db:.2} dB");

        let high_src = make_sine(14_000.0, frames, 0.2);
        let high_ref = rms_stereo(&high_src[high_src.len() / 2..]);
        let mut high_cut = high_src;
        eq.reset();
        eq.process_interleaved(&mut high_cut, &params);
        let high_db = 20.0 * (rms_stereo(&high_cut[high_cut.len() / 2..]) / high_ref).log10();
        assert!(high_db < -4.0, "expected high shelf cut at 14 kHz, got {high_db:.2} dB");
    }

    #[test]
    fn high_pass_and_low_pass_filter_bands_attenuate_stopband() {
        let frames = 9_600;
        let mut bands = default_eq_bands();
        bands[0] = EqBandParams {
            enabled: true,
            kind: EqFilterKind::HighPass,
            freq_hz: 200.0,
            gain_db: 0.0,
            q: FRAC_1_SQRT_2,
        };
        bands[9] = EqBandParams {
            enabled: true,
            kind: EqFilterKind::LowPass,
            freq_hz: 2_000.0,
            gain_db: 0.0,
            q: FRAC_1_SQRT_2,
        };
        let params = ChannelEqParams {
            enabled: true,
            preamp_db: 0.0,
            bands,
        };

        let mut eq = ParametricEq::new(SAMPLE_RATE);

        let sub = make_sine(50.0, frames, 0.2);
        let sub_ref = rms_stereo(&sub[sub.len() / 2..]);
        let mut sub_out = sub;
        eq.process_interleaved(&mut sub_out, &params);
        let sub_db = 20.0 * (rms_stereo(&sub_out[sub_out.len() / 2..]) / sub_ref).log10();
        assert!(sub_db < -18.0, "expected HPF to attenuate 50 Hz, got {sub_db:.2} dB");

        let mid = make_sine(700.0, frames, 0.2);
        let mid_ref = rms_stereo(&mid[mid.len() / 2..]);
        let mut mid_out = mid;
        eq.reset();
        eq.process_interleaved(&mut mid_out, &params);
        let mid_db = 20.0 * (rms_stereo(&mid_out[mid_out.len() / 2..]) / mid_ref).log10();
        assert!(mid_db.abs() < 1.0, "expected passband at 700 Hz, got {mid_db:.2} dB");

        let air = make_sine(12_000.0, frames, 0.2);
        let air_ref = rms_stereo(&air[air.len() / 2..]);
        let mut air_out = air;
        eq.reset();
        eq.process_interleaved(&mut air_out, &params);
        let air_db = 20.0 * (rms_stereo(&air_out[air_out.len() / 2..]) / air_ref).log10();
        assert!(air_db < -24.0, "expected LPF to attenuate 12 kHz, got {air_db:.2} dB");
    }

    #[test]
    fn preamp_and_q_adjust_response_cleanly() {
        let frames = 4_800;
        let src = make_sine(1_000.0, frames, 0.2);
        let ref_rms = rms_stereo(&src[src.len() / 2..]);

        let mut eq = ParametricEq::new(SAMPLE_RATE);
        let pre_params = ChannelEqParams {
            enabled: true,
            preamp_db: 6.0,
            bands: default_eq_bands(),
        };
        let mut settle = src.clone();
        eq.process_interleaved(&mut settle, &pre_params);
        let mut pre_buf = src;
        eq.process_interleaved(&mut pre_buf, &pre_params);
        let pre_db = 20.0 * (rms_stereo(&pre_buf[pre_buf.len() / 2..]) / ref_rms).log10();
        assert!((pre_db - 6.0).abs() < 0.25, "expected +6 dB preamp, got {pre_db:.2} dB");

        // Compare skirt at 1.5 kHz for +10 dB peak at 1 kHz: narrow Q=5.0 must spill less than wide Q=0.5.
        let skirt_src = make_sine(1_500.0, frames, 0.2);
        let skirt_ref = rms_stereo(&skirt_src[skirt_src.len() / 2..]);

        let mut narrow_bands = default_eq_bands();
        narrow_bands[5].gain_db = 10.0;
        narrow_bands[5].q = 5.0;
        let mut eq_n = ParametricEq::new(SAMPLE_RATE);
        let mut out_n = skirt_src.clone();
        eq_n.process_interleaved(
            &mut out_n,
            &ChannelEqParams {
                enabled: true,
                preamp_db: 0.0,
                bands: narrow_bands,
            },
        );
        let spill_n = 20.0 * (rms_stereo(&out_n[out_n.len() / 2..]) / skirt_ref).log10();

        let mut wide_bands = default_eq_bands();
        wide_bands[5].gain_db = 10.0;
        wide_bands[5].q = 0.5;
        let mut eq_w = ParametricEq::new(SAMPLE_RATE);
        let mut out_w = skirt_src;
        eq_w.process_interleaved(
            &mut out_w,
            &ChannelEqParams {
                enabled: true,
                preamp_db: 0.0,
                bands: wide_bands,
            },
        );
        let spill_w = 20.0 * (rms_stereo(&out_w[out_w.len() / 2..]) / skirt_ref).log10();

        assert!(
            spill_n + 2.0 < spill_w,
            "expected narrow Q spill ({spill_n:.2} dB) < wide Q ({spill_w:.2} dB)"
        );
    }

    #[test]
    fn nan_and_out_of_range_params_are_safe() {
        let mut eq = ParametricEq::new(SAMPLE_RATE);
        let mut buf = make_sine(1_000.0, 960, 0.2);
        let mut bands = default_eq_bands();
        bands[0].freq_hz = f32::NAN;
        bands[0].gain_db = f32::INFINITY;
        bands[0].q = -5.0;
        bands[1].gain_db = 99.0;
        bands[5].freq_hz = 100_000.0;
        eq.process_interleaved(
            &mut buf,
            &ChannelEqParams {
                enabled: true,
                preamp_db: f32::NEG_INFINITY,
                bands,
            },
        );
        assert!(buf.iter().all(|s| s.is_finite()));
    }
}
