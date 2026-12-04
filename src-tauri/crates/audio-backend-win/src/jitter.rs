//! Zero-allocation anti-click jitter buffer reader with priming, soft underrun fade, and drift crossfade.

use ringbuf::traits::{Consumer, Observer};

/// Default prefill target before audio starts draining: 20 ms at 48 kHz (960 stereo frames).
pub const DEFAULT_JITTER_TARGET_FRAMES: usize = 960;

/// Default high-water drift ceiling before trimming excess queued audio: 60 ms at 48 kHz (2,880 stereo frames).
pub const DEFAULT_JITTER_HIGH_WATER_FRAMES: usize = 2_880;

const CROSSFADE_FRAMES: usize = 64;
const CROSSFADE_SAMPLES: usize = CROSSFADE_FRAMES * 2;
const FADE_IN_FRAMES: usize = 64;
const FADE_OUT_FRAMES: usize = 32;

/// Outcome reported after reading one interleaved stereo block from a ring buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JitterReadStatus {
    /// Accumulating initial prefill cushion; output block was filled with silence.
    Priming,
    /// Healthy primed read completed cleanly.
    Active,
    /// Excess buffered audio from clock drift was trimmed back with a short crossfade.
    DriftTrimmed,
    /// Ring buffer ran dry; remaining frames were smoothly ramped to zero before re-priming.
    Underrun,
}

/// Lock-free, zero-allocation stereo jitter buffer consumer for inter-thread audio rings.
pub struct StereoJitterReader {
    target_samples: usize,
    high_water_samples: usize,
    primed: bool,
    fade_in_frames_left: usize,
    last_l: f32,
    last_r: f32,
    xfade_tail: [f32; CROSSFADE_SAMPLES],
}

impl StereoJitterReader {
    /// Creates a jitter reader pre-configured for `target_frames` prefill and `high_water_frames` trim limit.
    #[must_use]
    pub const fn new(target_frames: usize, high_water_frames: usize) -> Self {
        let target = if target_frames == 0 { 1 } else { target_frames };
        let high_water = if high_water_frames < target {
            target * 2
        } else {
            high_water_frames
        };
        Self {
            target_samples: target * 2,
            high_water_samples: high_water * 2,
            primed: false,
            fade_in_frames_left: 0,
            last_l: 0.0,
            last_r: 0.0,
            xfade_tail: [0.0; CROSSFADE_SAMPLES],
        }
    }

    /// Resets priming and fade state when attaching or detaching a stream.
    pub fn reset(&mut self) {
        self.primed = false;
        self.fade_in_frames_left = 0;
        self.last_l = 0.0;
        self.last_r = 0.0;
    }

    /// Reads an interleaved stereo `f32` block from `consumer` into `dest` without heap allocation.
    pub fn read_interleaved<C>(&mut self, consumer: &mut C, dest: &mut [f32]) -> JitterReadStatus
    where
        C: Consumer<Item = f32> + Observer,
    {
        if dest.len() < 2 {
            dest.fill(0.0);
            return JitterReadStatus::Priming;
        }

        let valid_len = dest.len() & !1;
        if valid_len < dest.len() {
            dest[valid_len..].fill(0.0);
        }
        let buf = &mut dest[..valid_len];

        if !self.primed {
            let min_prime = self.target_samples.max(valid_len);
            if consumer.occupied_len() < min_prime {
                buf.fill(0.0);
                self.last_l = 0.0;
                self.last_r = 0.0;
                return JitterReadStatus::Priming;
            }
            self.primed = true;
            self.fade_in_frames_left = FADE_IN_FRAMES;
        }

        let occupied = consumer.occupied_len();
        let mut xfade_samples = 0_usize;
        let mut did_trim = false;

        if occupied > self.high_water_samples {
            let desired_pre_read = self.target_samples.max(valid_len) + valid_len;
            let excess = occupied.saturating_sub(desired_pre_read) & !1;
            if excess >= 2 {
                // Pop the first chunk at the old playback cursor to crossfade cleanly across the skipped gap.
                let k = excess.min(CROSSFADE_SAMPLES) & !1;
                let popped = consumer.pop_slice(&mut self.xfade_tail[..k]);
                if excess > popped {
                    let _ = consumer.skip(excess - popped);
                }
                xfade_samples = popped & !1;
                did_trim = true;
            }
        }

        let read = consumer.pop_slice(buf);
        if read < valid_len {
            let read_even = read & !1;
            apply_underrun_fade_out(buf, read_even, self.last_l, self.last_r);
            self.last_l = 0.0;
            self.last_r = 0.0;
            self.primed = false;
            self.fade_in_frames_left = 0;
            return JitterReadStatus::Underrun;
        }

        if xfade_samples >= 2 {
            let xfade_frames = (xfade_samples / 2).min(valid_len / 2);
            let denom = xfade_frames as f32 + 1.0;
            for f in 0..xfade_frames {
                let t = (f as f32 + 1.0) / denom;
                let idx = f * 2;
                buf[idx] = self.xfade_tail[idx] * (1.0 - t) + buf[idx] * t;
                buf[idx + 1] = self.xfade_tail[idx + 1] * (1.0 - t) + buf[idx + 1] * t;
            }
        }

        if self.fade_in_frames_left > 0 {
            let already_done = FADE_IN_FRAMES.saturating_sub(self.fade_in_frames_left);
            let apply_frames = self.fade_in_frames_left.min(valid_len / 2);
            let total = FADE_IN_FRAMES as f32;
            for f in 0..apply_frames {
                let gain = (already_done + f + 1) as f32 / total;
                let idx = f * 2;
                buf[idx] *= gain;
                buf[idx + 1] *= gain;
            }
            self.fade_in_frames_left -= apply_frames;
        }

        self.last_l = buf[valid_len - 2];
        self.last_r = buf[valid_len - 1];

        if did_trim {
            JitterReadStatus::DriftTrimmed
        } else {
            JitterReadStatus::Active
        }
    }
}

fn apply_underrun_fade_out(buf: &mut [f32], read_even: usize, last_l: f32, last_r: f32) {
    let valid_len = buf.len();
    let missing_frames = (valid_len - read_even) / 2;

    if missing_frames >= FADE_OUT_FRAMES {
        let (edge_l, edge_r) = if read_even >= 2 {
            (buf[read_even - 2], buf[read_even - 1])
        } else {
            (last_l, last_r)
        };
        let ramp_samples = FADE_OUT_FRAMES * 2;
        for f in 0..FADE_OUT_FRAMES {
            // Decays strictly below edge toward 0.0 without an abrupt cliff.
            let gain = (FADE_OUT_FRAMES - 1 - f) as f32 / FADE_OUT_FRAMES as f32;
            let idx = read_even + f * 2;
            buf[idx] = edge_l * gain;
            buf[idx + 1] = edge_r * gain;
        }
        buf[read_even + ramp_samples..].fill(0.0);
    } else if read_even >= 2 {
        let fade_frames = (read_even / 2).min(FADE_OUT_FRAMES);
        let start_frame = (read_even / 2) - fade_frames;
        for f in 0..fade_frames {
            let gain = (fade_frames - 1 - f) as f32 / fade_frames as f32;
            let idx = (start_frame + f) * 2;
            buf[idx] *= gain;
            buf[idx + 1] *= gain;
        }
        buf[read_even..].fill(0.0);
    } else {
        for f in 0..missing_frames {
            let gain = (missing_frames - 1 - f) as f32 / missing_frames as f32;
            let idx = f * 2;
            buf[idx] = last_l * gain;
            buf[idx + 1] = last_r * gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::create_audio_ring_buffer;
    use ringbuf::traits::Producer;

    #[test]
    fn priming_waits_for_target_and_fades_in_smoothly() {
        let (mut prod, mut cons) = create_audio_ring_buffer(9_600);
        let mut reader = StereoJitterReader::new(960, 2_880);
        let mut out = [0.0_f32; 480 * 2]; // 10 ms block

        // Push 10 ms (< 20 ms target): must remain in Priming and output digital silence.
        let ones = [0.8_f32; 480 * 2];
        assert_eq!(prod.push_slice(&ones), ones.len());
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Priming
        );
        assert!(out.iter().all(|&s| s == 0.0));

        // Push another 10 ms to reach 20 ms target: transitions to Active with smooth fade-in.
        assert_eq!(prod.push_slice(&ones), ones.len());
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Active
        );

        assert!(out[0] > 0.0 && out[0] < 0.05, "first sample should fade in softly, got {}", out[0]);
        for f in 1..FADE_IN_FRAMES {
            assert!(
                out[f * 2] >= out[(f - 1) * 2],
                "fade-in must rise monotonically at frame {f}"
            );
        }
        assert!((out[FADE_IN_FRAMES * 2] - 0.8).abs() < 1e-6);
    }

    #[test]
    fn underrun_fades_out_smoothly_and_reprimes() {
        let (mut prod, mut cons) = create_audio_ring_buffer(9_600);
        let mut reader = StereoJitterReader::new(960, 2_880);
        let mut out = [0.0_f32; 480 * 2];

        // Prime cleanly with 20 ms of constant 0.6.
        let block = [0.6_f32; 960 * 2];
        assert_eq!(prod.push_slice(&block), block.len());
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Active
        );
        // Drain another full 10 ms block cleanly.
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Active
        );

        // Next read hits empty ring -> Underrun must ramp down from ~0.6 instead of snapping to 0.0.
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Underrun
        );
        let max_step = out
            .chunks_exact(2)
            .map(|lr| lr[0])
            .fold((0.6_f32, 0.0_f32), |(prev, max_d), cur| {
                (cur, max_d.max((cur - prev).abs()))
            })
            .1;
        assert!(
            max_step < 0.05,
            "underrun ramp step jump too large (click risk): {max_step}"
        );
        assert_eq!(out[out.len() - 2], 0.0);

        // Subsequent partial refill (< 20 ms) stays Priming until target cushion is rebuilt.
        let partial = [0.6_f32; 480 * 2];
        assert_eq!(prod.push_slice(&partial), partial.len());
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Priming
        );
    }

    #[test]
    fn high_water_drift_trims_to_target_with_crossfade() {
        let (mut prod, mut cons) = create_audio_ring_buffer(9_600);
        let mut reader = StereoJitterReader::new(960, 2_880);
        let mut out = [0.0_f32; 480 * 2];

        // Generate a continuous 440 Hz sine wave over 80 ms (3,840 frames > 60 ms high-water).
        let total_frames = 3_840;
        let mut sine = vec![0.0_f32; total_frames * 2];
        for f in 0..total_frames {
            let s = (2.0 * std::f32::consts::PI * 440.0 * (f as f32) / 48_000.0).sin() * 0.5;
            sine[f * 2] = s;
            sine[f * 2 + 1] = s;
        }
        assert_eq!(prod.push_slice(&sine[..960 * 2]), 960 * 2);
        assert_eq!(
            reader.read_interleaved(&mut cons, &mut out),
            JitterReadStatus::Active
        );

        // Simulate writer clock running fast so ring accumulates > high_water (2,880 frames).
        assert_eq!(prod.push_slice(&sine[960 * 2..]), (total_frames - 960) * 2);
        assert!(cons.occupied_len() > 2_880 * 2);

        let status = reader.read_interleaved(&mut cons, &mut out);
        assert_eq!(status, JitterReadStatus::DriftTrimmed);

        // Queue occupancy should now be trimmed down near target (<= target + 1 block jitter tolerance).
        assert!(
            cons.occupied_len() <= (960 + 480) * 2,
            "expected queue trimmed near target, remaining samples={}",
            cons.occupied_len()
        );
    }
}
