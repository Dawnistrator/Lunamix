//! Real-time zero-allocation RNNoise (Xiph / nnnoiseless) AI noise suppression with VAD gate.

use nnnoiseless::DenoiseState;

use crate::SAMPLE_RATE;

/// RNNoise frame size in mono samples (480 samples = 10 ms at 48 kHz).
pub const RNNOISE_FRAME_SIZE: usize = DenoiseState::FRAME_SIZE;

/// Minimum ambient attenuation (-36 dB) when optional VAD grace gate closes.
const VAD_CLOSED_FLOOR: f32 = 0.015_848_9;
const PCM16_SCALE: f32 = 32_768.0;
const INV_PCM16_SCALE: f32 = 1.0 / 32_768.0;

/// User-facing RNNoise noise suppression parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct RnnoiseParams {
    pub enabled: bool,
    /// Dry/wet mix (`0.0..=1.0`, default `1.0`).
    pub strength: f32,
    /// Optional VAD threshold (`0.0..=0.95`, `0.0` disables post-VAD gating).
    pub vad_threshold: f32,
}

impl Default for RnnoiseParams {
    fn default() -> Self {
        Self {
            enabled: false,
            strength: 1.0,
            vad_threshold: 0.0,
        }
    }
}

/// Zero-allocation stereo RNNoise neural noise suppressor with dual-mono optimization.
pub struct RnnoiseSuppressor {
    state_l: Box<DenoiseState<'static>>,
    state_r: Box<DenoiseState<'static>>,
    in_l: [f32; RNNOISE_FRAME_SIZE],
    out_l: [f32; RNNOISE_FRAME_SIZE],
    in_r: [f32; RNNOISE_FRAME_SIZE],
    out_r: [f32; RNNOISE_FRAME_SIZE],
    was_enabled: bool,
    wet_mix: f32,
    vad_gate_gain: f32,
    vad_hold_frames: u32,
    vad_max_hold_frames: u32,
    vad_attack_coeff: f32,
    vad_release_coeff: f32,
    last_vad: f32,
}

impl RnnoiseSuppressor {
    /// Pre-allocates both RNNoise RNN state machines and fixed 480-sample processing scratch buffers.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(1)) as f32;
        Self {
            state_l: DenoiseState::new(),
            state_r: DenoiseState::new(),
            in_l: [0.0; RNNOISE_FRAME_SIZE],
            out_l: [0.0; RNNOISE_FRAME_SIZE],
            in_r: [0.0; RNNOISE_FRAME_SIZE],
            out_r: [0.0; RNNOISE_FRAME_SIZE],
            was_enabled: false,
            wet_mix: 0.0,
            vad_gate_gain: 1.0,
            vad_hold_frames: 0,
            vad_max_hold_frames: ((0.200 * sr).round() as u32).max(1),
            vad_attack_coeff: (-1.0 / (0.005 * sr)).exp(),
            vad_release_coeff: (-1.0 / (0.150 * sr)).exp(),
            last_vad: 0.0,
        }
    }

    /// Processes interleaved 48 kHz stereo samples in-place with zero heap allocations.
    ///
    /// Returns the latest RNNoise speech probability (`0.0..=1.0`).
    pub fn process_interleaved(&mut self, stereo: &mut [f32], params: &RnnoiseParams) -> f32 {
        if !params.enabled {
            self.was_enabled = false;
            self.wet_mix = 0.0;
            self.vad_gate_gain = 1.0;
            self.vad_hold_frames = 0;
            self.last_vad = 0.0;
            return 0.0;
        }

        if !self.was_enabled {
            // Skip abrupt toggle click by starting wet_mix at 0 and ramping in on first block.
            self.was_enabled = true;
            self.wet_mix = 0.0;
            self.vad_gate_gain = 1.0;
            self.vad_hold_frames = self.vad_max_hold_frames;
        }

        let target_strength = if params.strength.is_finite() {
            params.strength.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let vad_thresh = if params.vad_threshold.is_finite() {
            params.vad_threshold.clamp(0.0, 0.95)
        } else {
            0.0
        };

        let chunk_samples = RNNOISE_FRAME_SIZE * 2;
        for chunk in stereo.chunks_exact_mut(chunk_samples) {
            let mut is_mono = true;
            for f in 0..RNNOISE_FRAME_SIZE {
                let l_raw = chunk[f * 2];
                let r_raw = chunk[f * 2 + 1];
                let l = if l_raw.is_finite() {
                    l_raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                let r = if r_raw.is_finite() {
                    r_raw.clamp(-1.0, 1.0)
                } else {
                    0.0
                };
                if (l - r).abs() >= 1e-6 {
                    is_mono = false;
                }
                // CRITICAL: nnnoiseless expects [-32768.0, 32767.0] PCM scale.
                self.in_l[f] = l * PCM16_SCALE;
                self.in_r[f] = r * PCM16_SCALE;
            }

            let vad_l = self.state_l.process_frame(&mut self.out_l, &self.in_l);
            let vad_prob = if is_mono {
                self.out_r.copy_from_slice(&self.out_l);
                vad_l
            } else {
                let vad_r = self.state_r.process_frame(&mut self.out_r, &self.in_r);
                vad_l.max(vad_r)
            };
            self.last_vad = if vad_prob.is_finite() {
                vad_prob.clamp(0.0, 1.0)
            } else {
                0.0
            };

            let vad_active = vad_thresh <= 0.01 || self.last_vad >= vad_thresh;
            if vad_active {
                self.vad_hold_frames = self.vad_max_hold_frames;
            }

            let start_wet = self.wet_mix;
            let wet_step = (target_strength - start_wet) / RNNOISE_FRAME_SIZE as f32;
            self.wet_mix = target_strength;

            for f in 0..RNNOISE_FRAME_SIZE {
                let wet = start_wet + wet_step * (f as f32 + 1.0);
                let vad_target = if vad_thresh <= 0.01 {
                    1.0
                } else if self.vad_hold_frames > 0 {
                    if !vad_active {
                        self.vad_hold_frames -= 1;
                    }
                    1.0
                } else {
                    VAD_CLOSED_FLOOR
                };

                let coeff = if vad_target > self.vad_gate_gain {
                    self.vad_attack_coeff
                } else {
                    self.vad_release_coeff
                };
                self.vad_gate_gain = vad_target + coeff * (self.vad_gate_gain - vad_target);

                let dry_l = chunk[f * 2];
                let dry_r = chunk[f * 2 + 1];
                let safe_dry_l = if dry_l.is_finite() { dry_l } else { 0.0 };
                let safe_dry_r = if dry_r.is_finite() { dry_r } else { 0.0 };

                let dn_l = if self.out_l[f].is_finite() {
                    self.out_l[f] * INV_PCM16_SCALE
                } else {
                    0.0
                };
                let dn_r = if self.out_r[f].is_finite() {
                    self.out_r[f] * INV_PCM16_SCALE
                } else {
                    0.0
                };

                let out_l = (safe_dry_l * (1.0 - wet) + dn_l * wet) * self.vad_gate_gain;
                let out_r = (safe_dry_r * (1.0 - wet) + dn_r * wet) * self.vad_gate_gain;

                chunk[f * 2] = if out_l.is_finite() { out_l } else { 0.0 };
                chunk[f * 2 + 1] = if out_r.is_finite() { out_r } else { 0.0 };
            }
        }

        self.last_vad
    }

    /// Resets suppressor smoothing and clears speech probability indicator.
    pub fn reset(&mut self) {
        self.state_l = DenoiseState::new();
        self.state_r = DenoiseState::new();
        self.in_l.fill(0.0);
        self.out_l.fill(0.0);
        self.in_r.fill(0.0);
        self.out_r.fill(0.0);
        self.was_enabled = false;
        self.wet_mix = 0.0;
        self.vad_gate_gain = 1.0;
        self.vad_hold_frames = 0;
        self.last_vad = 0.0;
    }
}

impl Default for RnnoiseSuppressor {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BLOCK_SAMPLES;
    use std::f32::consts::TAU;

    fn rms_stereo(buf: &[f32]) -> f32 {
        let sum: f32 = buf.iter().map(|&s| s * s).sum();
        (sum / buf.len().max(1) as f32).sqrt()
    }

    #[test]
    fn rnnoise_bypass_is_bit_exact() {
        let mut rn = RnnoiseSuppressor::new(SAMPLE_RATE);
        let src = [0.25_f32; BLOCK_SAMPLES];
        let mut out = src;
        let vad = rn.process_interleaved(&mut out, &RnnoiseParams::default());
        assert_eq!(vad, 0.0);
        assert_eq!(out, src);
    }

    #[test]
    fn rnnoise_attenuates_broadband_noise_and_preserves_harmonic_voice() {
        let mut rn = RnnoiseSuppressor::new(SAMPLE_RATE);
        let params = RnnoiseParams {
            enabled: true,
            strength: 1.0,
            vad_threshold: 0.0,
        };

        // Realistic room/fan broadband noise (1-pole pink-ish spectrum + 120 Hz AC hum around -34 dBFS).
        let mut seed: u32 = 0x1234_5678;
        let mut lp = 0.0_f32;
        let mut noise_blocks = Vec::with_capacity(80);
        let mut raw_rms_acc = 0.0_f32;
        for b in 0..80 {
            let mut block = [0.0_f32; BLOCK_SAMPLES];
            for (i, pair) in block.chunks_exact_mut(2).enumerate() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let u = ((seed >> 9) as f32 / (1_u32 << 23) as f32) * 2.0 - 1.0;
                lp = lp * 0.72 + u * 0.28;
                let t = (b * RNNOISE_FRAME_SIZE + i) as f32 / SAMPLE_RATE as f32;
                let hum = (TAU * 120.0 * t).sin() * 0.012 + (TAU * 240.0 * t).sin() * 0.006;
                let s = lp * 0.035 + hum;
                pair[0] = s;
                pair[1] = s;
            }
            if b >= 40 {
                raw_rms_acc += rms_stereo(&block);
            }
            rn.process_interleaved(&mut block, &params);
            noise_blocks.push(block);
        }

        let denoised_rms: f32 = noise_blocks[40..].iter().map(|b| rms_stereo(b)).sum::<f32>() / 40.0;
        let raw_rms = raw_rms_acc / 40.0;
        let reduction_db = 20.0 * (raw_rms / denoised_rms.max(1e-7)).log10();
        assert!(
            reduction_db > 12.0,
            "expected > 12 dB noise reduction, got {reduction_db:.2} dB (raw={raw_rms:.5}, out={denoised_rms:.5})"
        );

        // Now feed voiced harmonic signal (220 + 440 + 880 Hz) -> preserves voice energy.
        let mut rn_voice = RnnoiseSuppressor::new(SAMPLE_RATE);
        let mut max_vad = 0.0_f32;
        let mut voice_in_rms = 0.0_f32;
        let mut voice_out_rms = 0.0_f32;
        for b in 0..20 {
            let mut block = [0.0_f32; BLOCK_SAMPLES];
            for (i, pair) in block.chunks_exact_mut(2).enumerate() {
                let t = (b * RNNOISE_FRAME_SIZE + i) as f32 / SAMPLE_RATE as f32;
                let s = ((TAU * 220.0 * t).sin() * 0.14
                    + (TAU * 440.0 * t).sin() * 0.10
                    + (TAU * 880.0 * t).sin() * 0.06)
                    * 0.8;
                pair[0] = s;
                pair[1] = s;
            }
            if b >= 5 {
                voice_in_rms += rms_stereo(&block);
            }
            let vad = rn_voice.process_interleaved(&mut block, &params);
            max_vad = max_vad.max(vad);
            if b >= 5 {
                voice_out_rms += rms_stereo(&block);
            }
        }
        let ratio = (voice_out_rms / 15.0) / (voice_in_rms / 15.0).max(1e-6);
        assert!(ratio > 0.55, "expected harmonic voice preservation (>0.55), got {ratio:.2}");
        assert!(max_vad > 0.25, "expected VAD detection on harmonic speech, got {max_vad:.2}");
    }

    #[test]
    fn rnnoise_is_nan_safe() {
        let mut rn = RnnoiseSuppressor::new(SAMPLE_RATE);
        let mut buf = [f32::NAN; BLOCK_SAMPLES];
        buf[2] = f32::INFINITY;
        buf[3] = f32::NEG_INFINITY;
        let _ = rn.process_interleaved(
            &mut buf,
            &RnnoiseParams {
                enabled: true,
                strength: 1.0,
                vad_threshold: 0.5,
            },
        );
        assert!(buf.iter().all(|s| s.is_finite()));
    }
}
