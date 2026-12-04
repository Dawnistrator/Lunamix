//! Zero-allocation real-time audio processors: 80 Hz HPF, Noise Gate, and Soft Limiter.

use std::f32::consts::FRAC_1_SQRT_2;

use crate::{db_to_linear, SAMPLE_RATE};

/// 2nd-order Butterworth stereo high-pass filter using Direct Form II Transposed.
#[derive(Debug, Clone)]
pub struct BiquadHighPass {
    sample_rate: u32,
    cutoff_hz: f32,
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

impl BiquadHighPass {
    /// Creates a 2nd-order Butterworth stereo high-pass filter at `cutoff_hz`.
    #[must_use]
    pub fn new(sample_rate: u32, cutoff_hz: f32) -> Self {
        let mut hpf = Self {
            sample_rate: sample_rate.max(1),
            cutoff_hz: -1.0,
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
        };
        hpf.compute_coeffs(cutoff_hz.clamp(10.0, hpf.sample_rate as f32 * 0.45));
        hpf
    }

    /// Updates the high-pass cutoff (`40.0..=200.0` Hz), recomputing biquad coefficients only on change.
    pub fn set_cutoff_hz(&mut self, cutoff_hz: f32) {
        let clamped = if cutoff_hz.is_finite() {
            cutoff_hz.clamp(40.0, 200.0)
        } else {
            80.0
        };
        if (clamped - self.cutoff_hz).abs() > 0.5 {
            self.compute_coeffs(clamped);
        }
    }

    fn compute_coeffs(&mut self, fc: f32) {
        let sr = self.sample_rate as f32;
        let fc = fc.clamp(10.0, sr * 0.45);
        self.cutoff_hz = fc;
        let w0 = std::f32::consts::TAU * (fc / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * FRAC_1_SQRT_2);

        let a0 = 1.0 + alpha;
        let inv_a0 = 1.0 / a0;

        self.b0 = ((1.0 + cos_w0) * 0.5) * inv_a0;
        self.b1 = (-(1.0 + cos_w0)) * inv_a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) * inv_a0;
        self.a1 = (-2.0 * cos_w0) * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    /// Processes interleaved stereo samples in-place with zero allocations.
    pub fn process_interleaved(&mut self, stereo: &mut [f32]) {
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

    /// Resets filter delay lines to zero.
    pub fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }
}

impl Default for BiquadHighPass {
    fn default() -> Self {
        Self::new(SAMPLE_RATE, 80.0)
    }
}

/// Broadcast stereo noise gate with hysteresis, 2 ms smoothed detector, 3 ms attack, 80 ms hold, and configurable release.
#[derive(Debug, Clone)]
pub struct StereoNoiseGate {
    sample_rate: u32,
    open_thresh_db: f32,
    release_ms: f32,
    open_thresh: f32,
    close_thresh: f32,
    det_env: f32,
    det_coeff: f32,
    gain: f32,
    hold_remaining: u32,
    hold_frames: u32,
    attack_coeff: f32,
    release_coeff: f32,
    is_open: bool,
}

impl StereoNoiseGate {
    /// Creates a new stereo noise gate configured with open/close dBFS thresholds.
    #[must_use]
    pub fn new(sample_rate: u32, open_threshold_db: f32, close_threshold_db: f32) -> Self {
        let sr = (sample_rate.max(1)) as f32;
        let open_thresh = db_to_linear(open_threshold_db);
        let close_thresh = db_to_linear(close_threshold_db.min(open_threshold_db));
        let hold_frames = ((0.080 * sr).round() as u32).max(1);
        let det_coeff = (-1.0 / (0.002 * sr)).exp();
        let attack_coeff = (-1.0 / (0.003 * sr)).exp();
        let release_coeff = (-1.0 / (0.150 * sr)).exp();

        Self {
            sample_rate: sample_rate.max(1),
            open_thresh_db: open_threshold_db,
            release_ms: 150.0,
            open_thresh,
            close_thresh,
            det_env: 0.0,
            det_coeff,
            gain: 0.0,
            hold_remaining: 0,
            hold_frames,
            attack_coeff,
            release_coeff,
            is_open: false,
        }
    }

    /// Updates open threshold (`-70.0..=-15.0` dBFS, 5 dB hysteresis) and release (`30.0..=500.0` ms).
    pub fn set_params(&mut self, open_threshold_db: f32, release_ms: f32) {
        let clean_open = if open_threshold_db.is_finite() {
            open_threshold_db.clamp(-70.0, -15.0)
        } else {
            -45.0
        };
        let clean_release = if release_ms.is_finite() {
            release_ms.clamp(30.0, 500.0)
        } else {
            150.0
        };
        if (clean_open - self.open_thresh_db).abs() > 0.25 {
            self.open_thresh_db = clean_open;
            self.open_thresh = db_to_linear(clean_open);
            self.close_thresh = db_to_linear(clean_open - 5.0);
        }
        if (clean_release - self.release_ms).abs() > 1.0 {
            self.release_ms = clean_release;
            let sr = self.sample_rate as f32;
            self.release_coeff = (-1.0 / ((clean_release * 0.001) * sr)).exp();
        }
    }

    /// Applies noise gating to interleaved stereo samples in-place with zero allocations.
    pub fn process_interleaved(&mut self, stereo: &mut [f32]) {
        for pair in stereo.chunks_exact_mut(2) {
            let l = if pair[0].is_finite() { pair[0] } else { 0.0 };
            let r = if pair[1].is_finite() { pair[1] } else { 0.0 };
            let raw_level = l.abs().max(r.abs());
            self.det_env = raw_level + self.det_coeff * (self.det_env - raw_level);
            let level = self.det_env;

            if self.is_open {
                if level >= self.close_thresh {
                    self.hold_remaining = self.hold_frames;
                } else if self.hold_remaining > 0 {
                    self.hold_remaining -= 1;
                } else {
                    self.is_open = false;
                }
            } else if level >= self.open_thresh {
                self.is_open = true;
                self.hold_remaining = self.hold_frames;
            }

            let target = if self.is_open { 1.0 } else { 0.0 };
            let coeff = if target > self.gain {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.gain = target + coeff * (self.gain - target);
            if self.gain < 1e-6 && !self.is_open {
                self.gain = 0.0;
            }

            pair[0] = l * self.gain;
            pair[1] = r * self.gain;
        }
    }

    /// Resets gate envelope and hysteresis state to closed.
    pub fn reset(&mut self) {
        self.det_env = 0.0;
        self.gain = 0.0;
        self.hold_remaining = 0;
        self.is_open = false;
    }
}

impl Default for StereoNoiseGate {
    fn default() -> Self {
        Self::new(SAMPLE_RATE, -45.0, -50.0)
    }
}

/// Transparent-below-knee soft limiter capping peaks smoothly at `ceiling` (-0.5 dBFS).
#[derive(Debug, Clone)]
pub struct SoftLimiter {
    knee: f32,
    ceiling: f32,
}

impl SoftLimiter {
    /// Creates a soft limiter with `ceiling` linear peak limit and knee at `0.80`.
    #[must_use]
    pub fn new(ceiling: f32) -> Self {
        let clamped_ceiling = ceiling.clamp(0.1, 1.0);
        let knee = (0.80_f32).min(clamped_ceiling * 0.85);
        Self {
            knee,
            ceiling: clamped_ceiling,
        }
    }

    /// Soft-limits interleaved stereo samples in-place with zero allocations.
    pub fn process_interleaved(&self, stereo: &mut [f32]) {
        let headroom = (self.ceiling - self.knee).max(1e-4);
        let inv_headroom = 1.0 / headroom;
        for s in stereo.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
                continue;
            }
            let abs_x = s.abs();
            if abs_x > self.knee {
                let compressed = self.knee + headroom * ((abs_x - self.knee) * inv_headroom).tanh();
                *s = s.signum() * compressed.min(self.ceiling);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CLIP_THRESHOLD_LINEAR;
    use std::f32::consts::TAU;

    #[test]
    fn hpf_blocks_dc_and_low_rumble_passes_1khz() {
        let mut hpf = BiquadHighPass::new(SAMPLE_RATE, 80.0);

        // Feed DC offset for 500 ms -> output settles near zero.
        let mut dc = [0.5_f32; 48_000];
        hpf.process_interleaved(&mut dc);
        let tail_max = dc[47_000..].iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(tail_max < 1e-3, "DC leaked through HPF: {tail_max}");

        // Feed 1 kHz sine -> passes nearly unattenuated.
        hpf.reset();
        let mut sine = [0.0_f32; 4_800];
        for (i, frame) in sine.chunks_exact_mut(2).enumerate() {
            let v = (TAU * 1000.0 * i as f32 / SAMPLE_RATE as f32).sin() * 0.5;
            frame[0] = v;
            frame[1] = v;
        }
        hpf.process_interleaved(&mut sine);
        let peak_out = sine[2_400..].iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(peak_out > 0.48, "1 kHz sine attenuated too much: {peak_out}");
    }

    #[test]
    fn noise_gate_attenuates_floor_and_passes_voice() {
        let mut gate = StereoNoiseGate::new(SAMPLE_RATE, -45.0, -50.0);

        // Noise floor at -60 dB (0.001) remains muted.
        let mut floor = [0.001_f32; 960];
        gate.process_interleaved(&mut floor);
        assert!(floor.iter().all(|&s| s.abs() < 1e-6));

        // Voice signal at -12 dB (0.25) opens gate quickly.
        let mut voice = [0.25_f32; 4_800];
        gate.process_interleaved(&mut voice);
        assert!(voice[4_798] > 0.24, "gate failed to open on voice: {}", voice[4_798]);
    }

    #[test]
    fn soft_limiter_bit_exact_below_knee_and_caps_overload() {
        let limiter = SoftLimiter::new(CLIP_THRESHOLD_LINEAR);

        // Below knee (0.80) is strictly bit-exact.
        let mut clean = [0.5_f32, -0.79, 0.0, 0.80];
        let expected = clean;
        limiter.process_interleaved(&mut clean);
        assert_eq!(clean, expected);

        // Heavy overload (+12 dB ~ 3.5) is smoothly capped below ceiling.
        let mut hot = [3.5_f32, -3.5, 1.2, -1.2];
        limiter.process_interleaved(&mut hot);
        assert!(hot.iter().all(|&s| s.abs() <= CLIP_THRESHOLD_LINEAR + 1e-6));
        assert!(hot[0] > 0.85 && hot[0] <= CLIP_THRESHOLD_LINEAR);
    }
}
