//! Lock-free, zero-allocation stereo peak and RMS meter.

use crate::{CLIP_THRESHOLD_LINEAR, SAMPLE_RATE};

/// Instantaneous stereo peak, RMS, and clip-hold snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MeterReading {
    pub peak_l: f32,
    pub peak_r: f32,
    pub rms_l: f32,
    pub rms_r: f32,
    pub is_clipping: bool,
}

/// Stereo Peak & RMS ballistics meter with 2-second peak-clip hold.
#[derive(Debug, Clone)]
pub struct PeakRmsMeter {
    peak_l: f32,
    peak_r: f32,
    rms_l: f32,
    rms_r: f32,
    clip_hold_remaining: u32,
    clip_hold_frames: u32,
    release_coeff_per_frame: f32,
}

impl PeakRmsMeter {
    /// Creates a new stereo meter configured for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sr = sample_rate.max(1);
        // Smooth decay (~300 ms release time constant) per sample frame.
        let release_coeff_per_frame = (-1.0 / (0.300 * sr as f32)).exp();
        Self {
            peak_l: 0.0,
            peak_r: 0.0,
            rms_l: 0.0,
            rms_r: 0.0,
            clip_hold_remaining: 0,
            clip_hold_frames: sr.saturating_mul(2),
            release_coeff_per_frame,
        }
    }

    /// Processes an interleaved stereo buffer `[L0, R0, L1, R1, ...]` with zero allocations.
    pub fn process_interleaved(&mut self, stereo: &[f32]) -> MeterReading {
        let frames = stereo.len() / 2;
        if frames == 0 {
            return self.reading();
        }

        let mut block_peak_l = 0.0_f32;
        let mut block_peak_r = 0.0_f32;
        let mut sum_sq_l = 0.0_f64;
        let mut sum_sq_r = 0.0_f64;
        let mut clipped = false;

        for pair in stereo.chunks_exact(2) {
            let l = if pair[0].is_finite() { pair[0].abs() } else { 0.0 };
            let r = if pair[1].is_finite() { pair[1].abs() } else { 0.0 };
            if l > block_peak_l {
                block_peak_l = l;
            }
            if r > block_peak_r {
                block_peak_r = r;
            }
            if l > CLIP_THRESHOLD_LINEAR || r > CLIP_THRESHOLD_LINEAR {
                clipped = true;
            }
            sum_sq_l += f64::from(l) * f64::from(l);
            sum_sq_r += f64::from(r) * f64::from(r);
        }

        let decay = self.release_coeff_per_frame.powi(frames as i32);
        self.peak_l = block_peak_l.max(self.peak_l * decay);
        self.peak_r = block_peak_r.max(self.peak_r * decay);

        let inv_frames = 1.0 / frames as f64;
        self.rms_l = (sum_sq_l * inv_frames).sqrt() as f32;
        self.rms_r = (sum_sq_r * inv_frames).sqrt() as f32;

        if clipped {
            self.clip_hold_remaining = self.clip_hold_frames;
        } else {
            self.clip_hold_remaining = self.clip_hold_remaining.saturating_sub(frames as u32);
        }

        self.reading()
    }

    /// Advances meter decay and clip-hold across `frames` of silence with zero allocations.
    pub fn process_silence(&mut self, frames: usize) -> MeterReading {
        if frames == 0 {
            return self.reading();
        }
        let decay = self.release_coeff_per_frame.powi(frames as i32);
        self.peak_l *= decay;
        self.peak_r *= decay;
        self.rms_l = 0.0;
        self.rms_r = 0.0;
        self.clip_hold_remaining = self.clip_hold_remaining.saturating_sub(frames as u32);
        self.reading()
    }

    /// Returns the latest computed meter reading.
    #[must_use]
    pub fn reading(&self) -> MeterReading {
        MeterReading {
            peak_l: self.peak_l,
            peak_r: self.peak_r,
            rms_l: self.rms_l,
            rms_r: self.rms_r,
            is_clipping: self.clip_hold_remaining > 0,
        }
    }

    /// Resets all peak, RMS, and clip-hold state to silence.
    pub fn reset(&mut self) {
        self.peak_l = 0.0;
        self.peak_r = 0.0;
        self.rms_l = 0.0;
        self.rms_r = 0.0;
        self.clip_hold_remaining = 0;
    }
}

impl Default for PeakRmsMeter {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn silence_reads_zero_and_not_clipping() {
        let mut meter = PeakRmsMeter::new(SAMPLE_RATE);
        let silence = [0.0_f32; 960];
        let r = meter.process_interleaved(&silence);
        assert_eq!(r.peak_l, 0.0);
        assert_eq!(r.peak_r, 0.0);
        assert_eq!(r.rms_l, 0.0);
        assert_eq!(r.rms_r, 0.0);
        assert!(!r.is_clipping);
    }

    #[test]
    fn full_scale_sine_reads_unity_peak_rms_and_clips() {
        let mut meter = PeakRmsMeter::new(SAMPLE_RATE);
        let mut buf = [0.0_f32; 960];
        for (i, frame) in buf.chunks_exact_mut(2).enumerate() {
            let s = (TAU * 1000.0 * i as f32 / SAMPLE_RATE as f32).sin();
            frame[0] = s;
            frame[1] = s;
        }
        let r = meter.process_interleaved(&buf);
        assert!(r.peak_l > 0.99, "peak_l was {}", r.peak_l);
        assert!((r.rms_l - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
        assert!(r.is_clipping);
    }

    #[test]
    fn minus_six_db_does_not_clip() {
        let mut meter = PeakRmsMeter::new(SAMPLE_RATE);
        let buf = [0.5_f32; 960];
        let r = meter.process_interleaved(&buf);
        assert!((r.peak_l - 0.5).abs() < 1e-6);
        assert!(!r.is_clipping);
    }

    #[test]
    fn clip_hold_persists_two_seconds_then_clears() {
        let mut meter = PeakRmsMeter::new(SAMPLE_RATE);
        let hot = [1.0_f32; 960];
        assert!(meter.process_interleaved(&hot).is_clipping);

        let silence = [0.0_f32; 960];
        // 2 seconds at 48 kHz = 96_000 frames = 200 blocks of 480 frames.
        for _ in 0..199 {
            assert!(meter.process_interleaved(&silence).is_clipping);
        }
        // 200th silent block expires the 2.0s hold.
        assert!(!meter.process_interleaved(&silence).is_clipping);
    }

    #[test]
    fn silence_decay_reduces_peaks_and_expires_clip_hold() {
        let mut meter = PeakRmsMeter::new(SAMPLE_RATE);
        let hot = [1.0_f32; 960];
        let initial = meter.process_interleaved(&hot);
        assert!(initial.is_clipping);
        assert!((initial.peak_l - 1.0).abs() < 1e-6);

        let after_one = meter.process_silence(480);
        assert!(after_one.peak_l < initial.peak_l);
        assert_eq!(after_one.rms_l, 0.0);
        assert!(after_one.is_clipping);

        for _ in 0..199 {
            let _ = meter.process_silence(480);
        }
        let settled = meter.reading();
        assert!(!settled.is_clipping);
        assert!(settled.peak_l < 0.01);
    }
}
