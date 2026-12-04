//! Zero-allocation real-time 512-point FFT spectrum analyzer mapped to 32 logarithmic RTA bands.

use std::f32::consts::TAU;

use crate::{linear_to_db, SAMPLE_RATE};

/// Number of log-spaced RTA spectrum bins emitted to the UI.
pub const EQ_SPECTRUM_BINS: usize = 32;

const FFT_SIZE: usize = 512;
const HALF_BINS: usize = FFT_SIZE / 2;
const MIN_SPECTRUM_DB: f32 = -72.0;
const ATTACK_ALPHA: f32 = 0.65;
const DECAY_FACTOR: f32 = 0.82;

/// Zero-allocation 512-point Radix-2 Cooley-Tukey FFT spectrum analyzer.
#[derive(Debug, Clone)]
pub struct SpectrumAnalyzer {
    ring: [f32; FFT_SIZE],
    hann: [f32; FFT_SIZE],
    re: [f32; FFT_SIZE],
    im: [f32; FFT_SIZE],
    bin_ranges: [(usize, usize); EQ_SPECTRUM_BINS],
    smoothed: [f32; EQ_SPECTRUM_BINS],
}

impl SpectrumAnalyzer {
    /// Pre-computes Hann window and 32 logarithmic frequency bin ranges for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(1)) as f32;
        let hann = std::array::from_fn(|n| {
            0.5 * (1.0 - (TAU * n as f32 / (FFT_SIZE - 1) as f32).cos())
        });

        let f_min = 20.0_f32;
        let f_max = (sr * 0.45).min(20_000.0);
        let ratio = f_max / f_min;
        let hz_per_bin = sr / FFT_SIZE as f32;

        let bin_ranges = std::array::from_fn(|band| {
            let t0 = band as f32 / EQ_SPECTRUM_BINS as f32;
            let t1 = (band + 1) as f32 / EQ_SPECTRUM_BINS as f32;
            let f0 = f_min * ratio.powf(t0);
            let f1 = f_min * ratio.powf(t1);
            let k0 = (f0 / hz_per_bin).floor() as usize;
            let k1 = (f1 / hz_per_bin).ceil() as usize;
            if k0 <= k1 {
                (k0.clamp(1, HALF_BINS - 1), k1.clamp(1, HALF_BINS - 1))
            } else {
                let center = (((0.5 * (f0 + f1)) / hz_per_bin).round() as usize)
                    .clamp(1, HALF_BINS - 1);
                (center, center)
            }
        });

        Self {
            ring: [0.0; FFT_SIZE],
            hann,
            re: [0.0; FFT_SIZE],
            im: [0.0; FFT_SIZE],
            bin_ranges,
            smoothed: [0.0; EQ_SPECTRUM_BINS],
        }
    }

    /// Clears history and decays smoothed bins back to zero.
    pub fn reset(&mut self) {
        self.ring.fill(0.0);
        self.smoothed.fill(0.0);
    }

    /// Feeds interleaved stereo samples, executes an in-place 512-pt FFT, and returns 32 normalized `[0.0, 1.0]` bins.
    pub fn process_interleaved(&mut self, stereo: &[f32]) -> &[f32; EQ_SPECTRUM_BINS] {
        let frames = stereo.len() / 2;
        if frames == 0 {
            return self.process_silence();
        }

        if frames >= FFT_SIZE {
            let start_frame = frames - FFT_SIZE;
            for i in 0..FFT_SIZE {
                let base = (start_frame + i) * 2;
                let l = if stereo[base].is_finite() { stereo[base] } else { 0.0 };
                let r = if stereo[base + 1].is_finite() { stereo[base + 1] } else { 0.0 };
                self.ring[i] = 0.5 * (l + r);
            }
        } else {
            self.ring.copy_within(frames..FFT_SIZE, 0);
            let write_start = FFT_SIZE - frames;
            for i in 0..frames {
                let base = i * 2;
                let l = if stereo[base].is_finite() { stereo[base] } else { 0.0 };
                let r = if stereo[base + 1].is_finite() { stereo[base + 1] } else { 0.0 };
                self.ring[write_start + i] = 0.5 * (l + r);
            }
        }

        for i in 0..FFT_SIZE {
            self.re[i] = self.ring[i] * self.hann[i];
            self.im[i] = 0.0;
        }

        fft_radix2_inplace(&mut self.re, &mut self.im);

        // With Hann window, a full-scale sine has bin magnitude ~ N / 4.
        let norm_scale = 4.0 / FFT_SIZE as f32;
        for (band, &(lo, hi)) in self.bin_ranges.iter().enumerate() {
            let mut max_mag_sq = 0.0_f32;
            for k in lo..=hi {
                let mag_sq = self.re[k] * self.re[k] + self.im[k] * self.im[k];
                if mag_sq > max_mag_sq {
                    max_mag_sq = mag_sq;
                }
            }
            let amp = max_mag_sq.sqrt() * norm_scale;
            let db = linear_to_db(amp);
            let target = if db.is_finite() {
                ((db - MIN_SPECTRUM_DB) / (-MIN_SPECTRUM_DB)).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let prev = self.smoothed[band];
            let next = if target > prev {
                prev + ATTACK_ALPHA * (target - prev)
            } else {
                (prev * DECAY_FACTOR).max(target)
            };
            self.smoothed[band] = if next < 1e-4 { 0.0 } else { next };
        }

        &self.smoothed
    }

    /// Smoothly decays all spectrum bins toward zero during digital silence.
    pub fn process_silence(&mut self) -> &[f32; EQ_SPECTRUM_BINS] {
        self.ring.fill(0.0);
        for v in &mut self.smoothed {
            *v *= DECAY_FACTOR;
            if *v < 1e-4 {
                *v = 0.0;
            }
        }
        &self.smoothed
    }
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

fn fft_radix2_inplace(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    let mut j = 0_usize;
    for i in 1..FFT_SIZE {
        let mut bit = FFT_SIZE >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2_usize;
    while len <= FFT_SIZE {
        let half = len >> 1;
        let angle_step = -TAU / len as f32;
        let mut start = 0_usize;
        while start < FFT_SIZE {
            for k in 0..half {
                let angle = angle_step * k as f32;
                let (sin_a, cos_a) = angle.sin_cos();
                let even = start + k;
                let odd = even + half;

                let tr = re[odd] * cos_a - im[odd] * sin_a;
                let ti = re[odd] * sin_a + im[odd] * cos_a;

                re[odd] = re[even] - tr;
                im[odd] = im[even] - ti;
                re[even] += tr;
                im[even] += ti;
            }
            start += len;
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BLOCK_FRAMES;

    fn make_tone(freq_hz: f32, frames: usize, amp: f32) -> Vec<f32> {
        let mut buf = vec![0.0_f32; frames * 2];
        for (i, lr) in buf.chunks_exact_mut(2).enumerate() {
            let v = (TAU * freq_hz * i as f32 / SAMPLE_RATE as f32).sin() * amp;
            lr[0] = v;
            lr[1] = v;
        }
        buf
    }

    #[test]
    fn sine_1khz_peaks_in_expected_mid_bin_and_silence_decays() {
        let mut analyzer = SpectrumAnalyzer::new(SAMPLE_RATE);
        let tone = make_tone(1_000.0, BLOCK_FRAMES, 0.8);
        for _ in 0..8 {
            let _ = analyzer.process_interleaved(&tone);
        }
        let bins = analyzer.process_interleaved(&tone);
        let (peak_idx, &peak_val) = bins
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .expect("non-empty spectrum bins");

        assert!(
            (16..=20).contains(&peak_idx),
            "expected 1 kHz peak around band 18, got bin {peak_idx}"
        );
        assert!(peak_val > 0.75, "expected strong mid peak, got {peak_val}");

        for _ in 0..60 {
            let _ = analyzer.process_silence();
        }
        let quiet = analyzer.process_silence();
        assert!(quiet.iter().all(|&v| v < 0.02));
    }

    #[test]
    fn low_and_high_tones_separate_cleanly() {
        let mut analyzer = SpectrumAnalyzer::new(SAMPLE_RATE);
        let low = make_tone(150.0, BLOCK_FRAMES, 0.7);
        for _ in 0..6 {
            let _ = analyzer.process_interleaved(&low);
        }
        let low_bins = *analyzer.process_interleaved(&low);
        let low_peak = low_bins
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        assert!(low_peak <= 12, "expected 150 Hz in low bins, got {low_peak}");

        analyzer.reset();
        let high = make_tone(8_000.0, BLOCK_FRAMES, 0.7);
        for _ in 0..6 {
            let _ = analyzer.process_interleaved(&high);
        }
        let high_bins = *analyzer.process_interleaved(&high);
        let high_peak = high_bins
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap_or(0);
        assert!(high_peak >= 24, "expected 8 kHz in high bins, got {high_peak}");
    }
}
