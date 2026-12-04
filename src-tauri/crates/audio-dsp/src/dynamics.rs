//! Zero-allocation streaming dynamics suite: Compressor, Split-Band De-Esser, Brickwall Limiter, and Sidechain Ducker.

use std::f32::consts::TAU;

use crate::{db_to_linear, linear_to_db, SAMPLE_RATE};

const SILENCE_FLOOR_LIN: f32 = 1e-6;
const COMP_KNEE_DB: f32 = 6.0;
const DEESSER_Q: f32 = 1.8;
const DUCK_THRESH_LIN: f32 = 0.015_848_9; // -36 dBFS

/// Streaming vocal compressor parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct CompressorParams {
    pub enabled: bool,
    /// Compression threshold in dBFS (`-40.0..=0.0`, default `-20.0`).
    pub threshold_db: f32,
    /// Compression ratio (`1.0..=20.0`, default `4.0`).
    pub ratio: f32,
    /// Attack time constant in ms (`1.0..=100.0`, default `8.0`).
    pub attack_ms: f32,
    /// Release time constant in ms (`20.0..=1000.0`, default `120.0`).
    pub release_ms: f32,
    /// Output make-up gain in dB (`0.0..=24.0`, default `6.0`).
    pub makeup_db: f32,
}

impl Default for CompressorParams {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 8.0,
            release_ms: 120.0,
            makeup_db: 6.0,
        }
    }
}

/// Feed-forward stereo-linked broadcast compressor with 6 dB soft knee and smooth make-up ramp.
#[derive(Debug, Clone)]
pub struct BroadcastCompressor {
    sample_rate: u32,
    env_lin: f32,
    prev_makeup_lin: f32,
}

impl BroadcastCompressor {
    /// Creates a new feed-forward compressor tuned for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            env_lin: 0.0,
            prev_makeup_lin: 1.0,
        }
    }

    /// Processes interleaved stereo audio in-place and returns peak gain reduction in positive dB (`0.0..=30.0`).
    pub fn process_interleaved(&mut self, stereo: &mut [f32], params: &CompressorParams) -> f32 {
        if !params.enabled {
            self.env_lin = 0.0;
            self.prev_makeup_lin = 1.0;
            return 0.0;
        }

        let frames = stereo.len() / 2;
        if frames == 0 {
            return 0.0;
        }

        let sr = self.sample_rate as f32;
        let thresh_db = if params.threshold_db.is_finite() {
            params.threshold_db.clamp(-40.0, 0.0)
        } else {
            -20.0
        };
        let ratio = if params.ratio.is_finite() {
            params.ratio.clamp(1.0, 20.0)
        } else {
            4.0
        };
        let attack_ms = if params.attack_ms.is_finite() {
            params.attack_ms.clamp(1.0, 100.0)
        } else {
            8.0
        };
        let release_ms = if params.release_ms.is_finite() {
            params.release_ms.clamp(20.0, 1000.0)
        } else {
            120.0
        };
        let makeup_db = if params.makeup_db.is_finite() {
            params.makeup_db.clamp(0.0, 24.0)
        } else {
            0.0
        };

        let attack_coeff = (-1.0 / ((attack_ms * 0.001) * sr)).exp();
        let release_coeff = (-1.0 / ((release_ms * 0.001) * sr)).exp();
        let target_makeup_lin = db_to_linear(makeup_db);
        let start_makeup_lin = self.prev_makeup_lin;
        let makeup_step = (target_makeup_lin - start_makeup_lin) / frames as f32;
        self.prev_makeup_lin = target_makeup_lin;

        let half_knee = COMP_KNEE_DB * 0.5;
        let slope = 1.0 - (1.0 / ratio);
        let mut max_gr_db = 0.0_f32;

        for (f, pair) in stereo.chunks_exact_mut(2).enumerate() {
            let l = if pair[0].is_finite() { pair[0] } else { 0.0 };
            let r = if pair[1].is_finite() { pair[1] } else { 0.0 };
            let det = l.abs().max(r.abs());

            let coeff = if det > self.env_lin {
                attack_coeff
            } else {
                release_coeff
            };
            self.env_lin = det + coeff * (self.env_lin - det);
            if self.env_lin < SILENCE_FLOOR_LIN {
                self.env_lin = 0.0;
            }

            let gr_db = if self.env_lin > SILENCE_FLOOR_LIN {
                let env_db = linear_to_db(self.env_lin);
                let over = env_db - thresh_db;
                if over <= -half_knee {
                    0.0
                } else if over >= half_knee {
                    slope * over
                } else {
                    let x = over + half_knee;
                    slope * (x * x) / (2.0 * COMP_KNEE_DB)
                }
            } else {
                0.0
            };

            let gr_clamped = gr_db.clamp(0.0, 30.0);
            if gr_clamped > max_gr_db {
                max_gr_db = gr_clamped;
            }

            let gain_comp = if gr_clamped > 0.01 {
                db_to_linear(-gr_clamped)
            } else {
                1.0
            };
            let makeup = start_makeup_lin + makeup_step * (f as f32 + 1.0);
            let total_gain = gain_comp * makeup;

            pair[0] = l * total_gain;
            pair[1] = r * total_gain;
        }

        max_gr_db
    }

    /// Resets envelope detector and make-up gain ramp state.
    pub fn reset(&mut self) {
        self.env_lin = 0.0;
        self.prev_makeup_lin = 1.0;
    }
}

/// Split-band vocal de-esser parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct DeEsserParams {
    pub enabled: bool,
    /// Sibilance detector center frequency (`4000.0..=10000.0`, default `6500.0`).
    pub freq_hz: f32,
    /// Sibilance detection threshold in dBFS (`-45.0..=-6.0`, default `-22.0`).
    pub threshold_db: f32,
    /// Maximum high-band attenuation in dB (`0.0..=12.0`, default `5.0`).
    pub max_reduction_db: f32,
}

impl Default for DeEsserParams {
    fn default() -> Self {
        Self {
            enabled: false,
            freq_hz: 6_500.0,
            threshold_db: -22.0,
            max_reduction_db: 5.0,
        }
    }
}

/// Split-band dynamic sibilance reducer using a stereo 2nd-order bandpass sidechain.
#[derive(Debug, Clone)]
pub struct DeEsser {
    sample_rate: u32,
    last_freq_hz: f32,
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
    env_lin: f32,
    attack_coeff: f32,
    release_coeff: f32,
}

impl DeEsser {
    /// Creates a new split-band de-esser for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(1)) as f32;
        let mut instance = Self {
            sample_rate: sample_rate.max(1),
            last_freq_hz: -1.0,
            b0: 0.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
            env_lin: 0.0,
            attack_coeff: (-1.0 / (0.001 * sr)).exp(),
            release_coeff: (-1.0 / (0.045 * sr)).exp(),
        };
        instance.update_bandpass(6_500.0);
        instance
    }

    fn update_bandpass(&mut self, freq_hz: f32) {
        let sr = self.sample_rate as f32;
        let fc = freq_hz.clamp(4_000.0, (sr * 0.45).min(10_000.0));
        if (fc - self.last_freq_hz).abs() < 1.0 {
            return;
        }
        self.last_freq_hz = fc;
        let w0 = TAU * (fc / sr);
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * DEESSER_Q);
        let inv_a0 = 1.0 / (1.0 + alpha);

        self.b0 = alpha * inv_a0;
        self.b1 = 0.0;
        self.b2 = -alpha * inv_a0;
        self.a1 = (-2.0 * cos_w0) * inv_a0;
        self.a2 = (1.0 - alpha) * inv_a0;
    }

    /// Subtracts only excess sibilant band energy in-place with zero allocations.
    pub fn process_interleaved(&mut self, stereo: &mut [f32], params: &DeEsserParams) {
        if !params.enabled {
            self.env_lin = 0.0;
            return;
        }

        let freq = if params.freq_hz.is_finite() {
            params.freq_hz
        } else {
            6_500.0
        };
        self.update_bandpass(freq);

        let thresh_db = if params.threshold_db.is_finite() {
            params.threshold_db.clamp(-45.0, -6.0)
        } else {
            -22.0
        };
        let max_cut_db = if params.max_reduction_db.is_finite() {
            params.max_reduction_db.clamp(0.0, 12.0)
        } else {
            5.0
        };
        if max_cut_db < 0.05 {
            return;
        }

        for pair in stereo.chunks_exact_mut(2) {
            let xl = if pair[0].is_finite() { pair[0] } else { 0.0 };
            let xr = if pair[1].is_finite() { pair[1] } else { 0.0 };

            let bl = self.b0 * xl + self.z1_l;
            self.z1_l = self.b1 * xl - self.a1 * bl + self.z2_l;
            self.z2_l = self.b2 * xl - self.a2 * bl;
            if self.z1_l.abs() < 1e-20 {
                self.z1_l = 0.0;
            }
            if self.z2_l.abs() < 1e-20 {
                self.z2_l = 0.0;
            }

            let br = self.b0 * xr + self.z1_r;
            self.z1_r = self.b1 * xr - self.a1 * br + self.z2_r;
            self.z2_r = self.b2 * xr - self.a2 * br;
            if self.z1_r.abs() < 1e-20 {
                self.z1_r = 0.0;
            }
            if self.z2_r.abs() < 1e-20 {
                self.z2_r = 0.0;
            }

            let det = bl.abs().max(br.abs());
            let coeff = if det > self.env_lin {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.env_lin = det + coeff * (self.env_lin - det);

            let reduction_db = if self.env_lin > SILENCE_FLOOR_LIN {
                let over = linear_to_db(self.env_lin) - thresh_db;
                if over > 0.0 {
                    (over * 0.75).min(max_cut_db)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            if reduction_db > 0.01 {
                let subtract_ratio = 1.0 - db_to_linear(-reduction_db);
                pair[0] = xl - subtract_ratio * bl;
                pair[1] = xr - subtract_ratio * br;
            } else {
                pair[0] = xl;
                pair[1] = xr;
            }
        }
    }

    /// Resets bandpass state and envelope follower.
    pub fn reset(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
        self.env_lin = 0.0;
    }
}

/// Per-mic safety brickwall limiter parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct MicLimiterParams {
    pub enabled: bool,
    /// Peak ceiling in dBFS (`-6.0..=-0.1`, default `-1.0`).
    pub ceiling_db: f32,
}

impl Default for MicLimiterParams {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -1.0,
        }
    }
}

/// Fast stereo-linked peak limiter preventing vocal shout clipping.
#[derive(Debug, Clone)]
pub struct BrickwallLimiter {
    attack_coeff: f32,
    release_coeff: f32,
    env_gain: f32,
}

impl BrickwallLimiter {
    /// Creates a new fast brickwall limiter for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(1)) as f32;
        Self {
            attack_coeff: (-1.0 / (0.0002 * sr)).exp(),
            release_coeff: (-1.0 / (0.050 * sr)).exp(),
            env_gain: 1.0,
        }
    }

    /// Smoothly reduces peaks above `ceiling_db` and strictly enforces the hard ceiling.
    pub fn process_interleaved(&mut self, stereo: &mut [f32], params: &MicLimiterParams) {
        if !params.enabled {
            self.env_gain = 1.0;
            return;
        }
        let ceiling_db = if params.ceiling_db.is_finite() {
            params.ceiling_db.clamp(-6.0, -0.1)
        } else {
            -1.0
        };
        let ceiling = db_to_linear(ceiling_db);

        for pair in stereo.chunks_exact_mut(2) {
            let l = if pair[0].is_finite() { pair[0] } else { 0.0 };
            let r = if pair[1].is_finite() { pair[1] } else { 0.0 };
            let peak = l.abs().max(r.abs());
            let target_gain = if peak > ceiling && peak > SILENCE_FLOOR_LIN {
                (ceiling / peak).clamp(0.0, 1.0)
            } else {
                1.0
            };

            let coeff = if target_gain < self.env_gain {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.env_gain = target_gain + coeff * (self.env_gain - target_gain);

            pair[0] = (l * self.env_gain).clamp(-ceiling, ceiling);
            pair[1] = (r * self.env_gain).clamp(-ceiling, ceiling);
        }
    }

    /// Resets limiter gain-reduction envelope.
    pub fn reset(&mut self) {
        self.env_gain = 1.0;
    }
}

/// Auto-ducking parameters on an App channel strip driven by post-FX microphone activity.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct ChannelDuckParams {
    pub enabled: bool,
    /// Ducking attenuation depth in negative dB (`-24.0..=-3.0`, default `-10.0`).
    pub amount_db: f32,
}

impl Default for ChannelDuckParams {
    fn default() -> Self {
        Self {
            enabled: false,
            amount_db: -10.0,
        }
    }
}

/// Sidechain voice ducker tracking MIC envelope (`20 ms` attack, `250 ms` hold, `400 ms` release).
#[derive(Debug, Clone)]
pub struct SidechainDucker {
    attack_coeff: f32,
    release_coeff: f32,
    hold_frames: u32,
    hold_remaining: u32,
    is_ducking: bool,
    activity_env: f32,
}

impl SidechainDucker {
    /// Creates a new sidechain ducker for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        let sr = (sample_rate.max(1)) as f32;
        Self {
            attack_coeff: (-1.0 / (0.020 * sr)).exp(),
            release_coeff: (-1.0 / (0.400 * sr)).exp(),
            hold_frames: ((0.250 * sr).round() as u32).max(1),
            hold_remaining: 0,
            is_ducking: false,
            activity_env: 0.0,
        }
    }

    /// Updates sidechain voice detection from the processed MIC block.
    pub fn update_detector(&mut self, mic_stereo: &[f32]) {
        let frames = mic_stereo.len() / 2;
        if frames == 0 {
            self.process_detector_silence(crate::BLOCK_FRAMES);
            return;
        }
        let mut peak = 0.0_f32;
        for &s in mic_stereo {
            if s.is_finite() {
                peak = peak.max(s.abs());
            }
        }
        self.advance_detector(peak, frames);
    }

    /// Advances sidechain release smoothly when the MIC input has no active frames.
    pub fn process_detector_silence(&mut self, frames: usize) {
        self.advance_detector(0.0, frames);
    }

    fn advance_detector(&mut self, block_peak: f32, frames: usize) {
        if block_peak >= DUCK_THRESH_LIN {
            self.is_ducking = true;
            self.hold_remaining = self.hold_frames;
        } else if self.is_ducking {
            if self.hold_remaining > frames as u32 {
                self.hold_remaining -= frames as u32;
            } else {
                self.hold_remaining = 0;
                self.is_ducking = false;
            }
        }

        let target = if self.is_ducking { 1.0 } else { 0.0 };
        let coeff = if target > self.activity_env {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        let block_coeff = coeff.powi((frames as i32).max(1));
        self.activity_env = target + block_coeff * (self.activity_env - target);
        if self.activity_env < 1e-4 && !self.is_ducking {
            self.activity_env = 0.0;
        }
    }

    /// Applies ducking attenuation to an App channel stereo slice when enabled.
    pub fn apply_to_channel(&self, stereo: &mut [f32], params: &ChannelDuckParams) {
        if !params.enabled || self.activity_env <= 1e-4 {
            return;
        }
        let amount_db = if params.amount_db.is_finite() {
            params.amount_db.clamp(-24.0, -3.0)
        } else {
            -10.0
        };
        let target_db = amount_db * self.activity_env;
        let gain = db_to_linear(target_db);
        for s in stereo.iter_mut() {
            *s *= gain;
        }
    }

    /// Resets detector hold and envelope.
    pub fn reset(&mut self) {
        self.hold_remaining = 0;
        self.is_ducking = false;
        self.activity_env = 0.0;
    }
}

impl Default for BroadcastCompressor {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

impl Default for DeEsser {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

impl Default for BrickwallLimiter {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

impl Default for SidechainDucker {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BLOCK_SAMPLES;

    fn rms_stereo(buf: &[f32]) -> f32 {
        let sum: f32 = buf.iter().map(|&s| s * s).sum();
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
    fn compressor_boosts_quiet_far_mic_and_reduces_hot_peaks() {
        let mut comp = BroadcastCompressor::new(SAMPLE_RATE);
        let params = CompressorParams {
            enabled: true,
            threshold_db: -20.0,
            ratio: 4.0,
            attack_ms: 5.0,
            release_ms: 100.0,
            makeup_db: 12.0,
        };

        // Quiet distant voice (~ -30 dBFS, well below -20 dBFS threshold): lifts by ~+12 dB makeup.
        let mut quiet = make_sine(300.0, 2_400, 0.03);
        let quiet_in_rms = rms_stereo(&quiet);
        let gr_quiet = comp.process_interleaved(&mut quiet, &params);
        let mut quiet_tail = make_sine(300.0, 2_400, 0.03);
        let _ = comp.process_interleaved(&mut quiet_tail, &params);
        let quiet_boost_db = 20.0 * (rms_stereo(&quiet_tail) / quiet_in_rms).log10();
        assert!(gr_quiet < 0.2, "quiet signal should stay below threshold, got GR {gr_quiet}");
        assert!(
            (quiet_boost_db - 12.0).abs() < 0.5,
            "expected +12 dB makeup lift on quiet signal, got {quiet_boost_db:.2} dB"
        );

        // Hot close signal (~ -2 dBFS, 18 dB above -20 threshold): compresses heavily (~13.5 dB GR).
        comp.reset();
        let mut hot = make_sine(300.0, 9_600, 0.8);
        let gr_hot = comp.process_interleaved(&mut hot, &params);
        assert!(gr_hot > 10.0, "expected heavy gain reduction on hot signal, got {gr_hot:.2} dB");
    }

    #[test]
    fn deesser_attenuates_7khz_sibilance_more_than_400hz_voice() {
        let mut de = DeEsser::new(SAMPLE_RATE);
        let params = DeEsserParams {
            enabled: true,
            freq_hz: 6_500.0,
            threshold_db: -24.0,
            max_reduction_db: 8.0,
        };

        let body_src = make_sine(400.0, 4_800, 0.25);
        let body_ref = rms_stereo(&body_src[2_400..]);
        let mut body_out = body_src;
        de.process_interleaved(&mut body_out, &params);
        let body_loss_db = 20.0 * (body_ref / rms_stereo(&body_out[2_400..]).max(1e-6)).log10();

        de.reset();
        let sib_src = make_sine(6_800.0, 4_800, 0.35);
        let sib_ref = rms_stereo(&sib_src[2_400..]);
        let mut sib_out = sib_src;
        de.process_interleaved(&mut sib_out, &params);
        let sib_loss_db = 20.0 * (sib_ref / rms_stereo(&sib_out[2_400..]).max(1e-6)).log10();

        assert!(
            sib_loss_db > body_loss_db + 3.0,
            "expected 6.8 kHz attenuation ({sib_loss_db:.2} dB) > 400 Hz ({body_loss_db:.2} dB)"
        );
    }

    #[test]
    fn brickwall_limiter_caps_overload_below_ceiling() {
        let mut lim = BrickwallLimiter::new(SAMPLE_RATE);
        let params = MicLimiterParams {
            enabled: true,
            ceiling_db: -1.0,
        };
        let ceiling_lin = db_to_linear(-1.0);
        let mut hot = [3.9_f32; BLOCK_SAMPLES];
        lim.process_interleaved(&mut hot, &params);
        assert!(hot.iter().all(|&s| s.is_finite() && s.abs() <= ceiling_lin + 1e-6));
    }

    #[test]
    fn sidechain_ducker_reduces_channel_during_mic_speech_and_recovers() {
        let mut ducker = SidechainDucker::new(SAMPLE_RATE);
        let duck_params = ChannelDuckParams {
            enabled: true,
            amount_db: -12.0,
        };

        // Feed ~300 ms of speech on MIC (0.25 amplitude >> -36 dBFS).
        let mic_speech = [0.25_f32; BLOCK_SAMPLES];
        for _ in 0..30 {
            ducker.update_detector(&mic_speech);
        }

        let mut music = [0.5_f32; BLOCK_SAMPLES];
        ducker.apply_to_channel(&mut music, &duck_params);
        let ducked_amp = music[0].abs();
        let ducked_db = 20.0 * (ducked_amp / 0.5).log10();
        assert!(
            ducked_db < -9.0,
            "expected substantial ducking toward -12 dB, got {ducked_db:.2} dB"
        );

        // Feed 2 seconds of silence -> recovers cleanly.
        for _ in 0..200 {
            ducker.process_detector_silence(crate::BLOCK_FRAMES);
        }
        let mut recovered = [0.5_f32; BLOCK_SAMPLES];
        ducker.apply_to_channel(&mut recovered, &duck_params);
        assert!(
            (recovered[0] - 0.5).abs() < 0.02,
            "expected ducking recovery after silence, got {}",
            recovered[0]
        );
    }
}
