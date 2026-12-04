//! Zero-allocation stereo linear-interpolation resampler to 48 kHz internal format.

use crate::SAMPLE_RATE;

/// Frame counts processed during a [`StereoResampler::process`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResampleResult {
    pub input_frames_consumed: usize,
    pub output_frames_written: usize,
}

/// Streaming, zero-allocation stereo resampler.
#[derive(Debug, Clone)]
pub struct StereoResampler {
    input_rate: u32,
    output_rate: u32,
    step: f64,
    frac_pos: f64,
    prev_frame: [f32; 2],
    has_prev: bool,
}

impl StereoResampler {
    /// Creates a new stereo resampler from `input_rate` Hz to `output_rate` Hz.
    #[must_use]
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        let mut resampler = Self {
            input_rate: SAMPLE_RATE,
            output_rate: SAMPLE_RATE,
            step: 1.0,
            frac_pos: 0.0,
            prev_frame: [0.0, 0.0],
            has_prev: false,
        };
        resampler.set_rates(input_rate, output_rate);
        resampler
    }

    /// Updates sample rates without allocating. Zero or invalid rates fall back to `48_000 Hz`.
    pub fn set_rates(&mut self, input_rate: u32, output_rate: u32) {
        let in_r = if input_rate == 0 { SAMPLE_RATE } else { input_rate };
        let out_r = if output_rate == 0 { SAMPLE_RATE } else { output_rate };
        self.input_rate = in_r;
        self.output_rate = out_r;
        self.step = f64::from(in_r) / f64::from(out_r);
    }

    /// Resets fractional phase and history state.
    pub fn reset(&mut self) {
        self.frac_pos = 0.0;
        self.prev_frame = [0.0, 0.0];
        self.has_prev = false;
    }

    /// Resamples interleaved stereo `input` into interleaved stereo `output` with zero allocations.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> ResampleResult {
        let in_frames = input.len() / 2;
        let out_capacity = output.len() / 2;
        if in_frames == 0 || out_capacity == 0 {
            return ResampleResult {
                input_frames_consumed: 0,
                output_frames_written: 0,
            };
        }

        if self.input_rate == self.output_rate {
            let frames = in_frames.min(out_capacity);
            let samples = frames * 2;
            output[..samples].copy_from_slice(&input[..samples]);
            self.prev_frame = [input[samples - 2], input[samples - 1]];
            self.has_prev = true;
            return ResampleResult {
                input_frames_consumed: frames,
                output_frames_written: frames,
            };
        }

        if !self.has_prev {
            self.prev_frame = [input[0], input[1]];
            self.has_prev = true;
        }

        // Virtual stream layout for this call: index -1 is `prev_frame`, indices `0..in_frames` are `input`.
        // `pos` tracks offset relative to `input[0]`, starting in `[0.0, 1.0)`.
        let mut pos = self.frac_pos;
        let mut written = 0usize;
        let max_pos = (in_frames as f64) - 1e-9;

        while written < out_capacity && pos < max_pos {
            let idx_floor = pos.floor() as isize;
            let t = (pos - idx_floor as f64) as f32;

            let (l0, r0) = if idx_floor < 0 {
                (self.prev_frame[0], self.prev_frame[1])
            } else {
                let base = (idx_floor as usize) * 2;
                (input[base], input[base + 1])
            };

            let next_idx = idx_floor + 1;
            let (l1, r1) = if next_idx >= in_frames as isize {
                let last = (in_frames - 1) * 2;
                (input[last], input[last + 1])
            } else if next_idx < 0 {
                (self.prev_frame[0], self.prev_frame[1])
            } else {
                let base = (next_idx as usize) * 2;
                (input[base], input[base + 1])
            };

            let out_base = written * 2;
            output[out_base] = l0 + (l1 - l0) * t;
            output[out_base + 1] = r0 + (r1 - r0) * t;
            written += 1;
            pos += self.step;
        }

        self.prev_frame = [input[(in_frames - 1) * 2], input[(in_frames - 1) * 2 + 1]];
        self.frac_pos = (pos - in_frames as f64).max(-1.0);

        ResampleResult {
            input_frames_consumed: in_frames,
            output_frames_written: written,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_48k_is_bit_exact() {
        let mut r = StereoResampler::new(48_000, 48_000);
        let input = [0.25_f32, -0.5, 0.75, -1.0, 0.1, 0.2];
        let mut out = [0.0_f32; 6];
        let res = r.process(&input, &mut out);
        assert_eq!(res.input_frames_consumed, 3);
        assert_eq!(res.output_frames_written, 3);
        assert_eq!(out, input);
    }

    #[test]
    fn upsample_44100_to_48000_preserves_dc_and_ratio() {
        let mut r = StereoResampler::new(44_100, 48_000);
        let input = [0.6_f32; 441 * 2];
        let mut out = [0.0_f32; 512 * 2];
        let res = r.process(&input, &mut out);
        assert_eq!(res.input_frames_consumed, 441);
        assert!((479..=481).contains(&res.output_frames_written));
        for &s in &out[..res.output_frames_written * 2] {
            assert!((s - 0.6).abs() < 1e-5);
        }
    }

    #[test]
    fn downsample_96k_to_48k_halves_frames() {
        let mut r = StereoResampler::new(96_000, 48_000);
        let input = [0.25_f32; 960 * 2];
        let mut out = [0.0_f32; 600 * 2];
        let res = r.process(&input, &mut out);
        assert_eq!(res.input_frames_consumed, 960);
        assert_eq!(res.output_frames_written, 480);
    }

    #[test]
    fn empty_buffers_are_safe() {
        let mut r = StereoResampler::new(44_100, 48_000);
        let mut out = [0.0_f32; 8];
        let res = r.process(&[], &mut out);
        assert_eq!(res.output_frames_written, 0);
    }
}
