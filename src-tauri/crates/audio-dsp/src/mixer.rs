//! Dual-submix (Monitor + Stream) stereo mixer with broadcast voice FX, sidechain ducking, and PFL solo.

use crate::{
    normalized_to_linear, BiquadHighPass, BrickwallLimiter, BroadcastCompressor, ChannelDuckParams,
    ChannelEqParams, CompressorParams, DeEsser, DeEsserParams, MeterReading, MicLimiterParams,
    ParametricEq, PeakRmsMeter, RnnoiseParams, RnnoiseSuppressor, SidechainDucker, SoftLimiter,
    SpectrumAnalyzer, StereoNoiseGate, BLOCK_FRAMES, BLOCK_SAMPLES, CLIP_THRESHOLD_LINEAR,
    EQ_SPECTRUM_BINS, MAX_CHANNELS, SAMPLE_RATE, UNITY_GAIN_NORM,
};

/// Per-channel mixing parameters supplied by lock-free atomics.
#[derive(Debug, Clone, Copy)]
pub struct ChannelMixParams {
    pub stream_gain_norm: f32,
    pub monitor_gain_norm: f32,
    pub stream_mute: bool,
    pub monitor_mute: bool,
    pub solo: bool,
    pub duck: ChannelDuckParams,
    pub eq: ChannelEqParams,
}

impl Default for ChannelMixParams {
    fn default() -> Self {
        Self {
            stream_gain_norm: UNITY_GAIN_NORM,
            monitor_gain_norm: UNITY_GAIN_NORM,
            stream_mute: false,
            monitor_mute: false,
            solo: false,
            duck: ChannelDuckParams::default(),
            eq: ChannelEqParams::default(),
        }
    }
}

/// Channel 0 (MIC) real-time streaming voice FX chain parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "camelCase"))]
pub struct MicDspParams {
    pub hpf_enabled: bool,
    pub hpf_freq_hz: f32,
    pub rnnoise: RnnoiseParams,
    pub gate_enabled: bool,
    pub gate_threshold_db: f32,
    pub gate_release_ms: f32,
    pub deesser: DeEsserParams,
    pub compressor: CompressorParams,
    pub limiter: MicLimiterParams,
}

impl Default for MicDspParams {
    fn default() -> Self {
        Self {
            hpf_enabled: false,
            hpf_freq_hz: 80.0,
            rnnoise: RnnoiseParams::default(),
            gate_enabled: false,
            gate_threshold_db: -45.0,
            gate_release_ms: 150.0,
            deesser: DeEsserParams::default(),
            compressor: CompressorParams::default(),
            limiter: MicLimiterParams::default(),
        }
    }
}

impl MicDspParams {
    /// Returns `true` when at least one Voice FX module on channel 0 is enabled.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.hpf_enabled
            || self.rnnoise.enabled
            || self.gate_enabled
            || self.deesser.enabled
            || self.compressor.enabled
            || self.limiter.enabled
    }
}

/// Master bus mixing parameters for Monitor and Stream outputs.
#[derive(Debug, Clone, Copy)]
pub struct MasterMixParams {
    pub monitor_gain_norm: f32,
    pub stream_gain_norm: f32,
    pub monitor_mute: bool,
    pub stream_mute: bool,
    pub limiter_enabled: bool,
    pub mic_dsp: MicDspParams,
}

impl Default for MasterMixParams {
    fn default() -> Self {
        Self {
            monitor_gain_norm: UNITY_GAIN_NORM,
            stream_gain_norm: UNITY_GAIN_NORM,
            monitor_mute: false,
            stream_mute: false,
            limiter_enabled: true,
            mic_dsp: MicDspParams::default(),
        }
    }
}

/// Combined meter and voice telemetry readings produced after processing one audio block.
#[derive(Debug, Clone, Copy, Default)]
pub struct MixerMetersSnapshot {
    pub channels: [MeterReading; MAX_CHANNELS],
    pub master_monitor: MeterReading,
    pub master_stream: MeterReading,
    pub mic_comp_gr_db: f32,
    pub mic_rnnoise_vad: f32,
}

/// Zero-allocation dual-bus stereo mixer.
pub struct DualSubmixMixer {
    channel_meters: [PeakRmsMeter; MAX_CHANNELS],
    master_monitor_meter: PeakRmsMeter,
    master_stream_meter: PeakRmsMeter,
    prev_stream_gain: [f32; MAX_CHANNELS],
    prev_monitor_gain: [f32; MAX_CHANNELS],
    prev_master_stream_gain: f32,
    prev_master_monitor_gain: f32,
    mic_hpf: BiquadHighPass,
    mic_rnnoise: RnnoiseSuppressor,
    mic_gate: StereoNoiseGate,
    mic_deesser: DeEsser,
    mic_comp: BroadcastCompressor,
    mic_limiter: BrickwallLimiter,
    ducker: SidechainDucker,
    channel_eqs: [ParametricEq; MAX_CHANNELS],
    channel_scratch: [f32; BLOCK_SAMPLES],
    spectrum: SpectrumAnalyzer,
    last_inspect_channel: Option<usize>,
    master_limiter: SoftLimiter,
}

impl DualSubmixMixer {
    /// Creates a new dual-submix mixer configured for `sample_rate` Hz.
    #[must_use]
    pub fn new(sample_rate: u32) -> Self {
        Self {
            channel_meters: std::array::from_fn(|_| PeakRmsMeter::new(sample_rate)),
            master_monitor_meter: PeakRmsMeter::new(sample_rate),
            master_stream_meter: PeakRmsMeter::new(sample_rate),
            prev_stream_gain: [1.0; MAX_CHANNELS],
            prev_monitor_gain: [1.0; MAX_CHANNELS],
            prev_master_stream_gain: 1.0,
            prev_master_monitor_gain: 1.0,
            mic_hpf: BiquadHighPass::new(sample_rate, 80.0),
            mic_rnnoise: RnnoiseSuppressor::new(sample_rate),
            mic_gate: StereoNoiseGate::new(sample_rate, -45.0, -50.0),
            mic_deesser: DeEsser::new(sample_rate),
            mic_comp: BroadcastCompressor::new(sample_rate),
            mic_limiter: BrickwallLimiter::new(sample_rate),
            ducker: SidechainDucker::new(sample_rate),
            channel_eqs: std::array::from_fn(|_| ParametricEq::new(sample_rate)),
            channel_scratch: [0.0; BLOCK_SAMPLES],
            spectrum: SpectrumAnalyzer::new(sample_rate),
            last_inspect_channel: None,
            master_limiter: SoftLimiter::new(CLIP_THRESHOLD_LINEAR),
        }
    }

    /// Mixes up to `MAX_CHANNELS` stereo input slices into pre-allocated `monitor_out` and `stream_out`.
    ///
    /// - Broadcast PFL solo (`solo == true`) isolates the Monitor bus only, never disrupting Stream.
    /// - Master meters are measured pre-clamp to detect clipping (`> -0.5 dB`) before hard limiting to `[-1.0, 1.0]`.
    pub fn process_block(
        &mut self,
        inputs: &[&[f32]; MAX_CHANNELS],
        channels: &[ChannelMixParams; MAX_CHANNELS],
        master: &MasterMixParams,
        monitor_out: &mut [f32],
        stream_out: &mut [f32],
    ) -> MixerMetersSnapshot {
        self.process_block_with_spectrum(
            inputs,
            channels,
            master,
            monitor_out,
            stream_out,
            None,
        )
    }

    /// Mixes all channels and optionally computes a 32-bin post-DSP FFT spectrum for the inspected slot.
    pub fn process_block_with_spectrum(
        &mut self,
        inputs: &[&[f32]; MAX_CHANNELS],
        channels: &[ChannelMixParams; MAX_CHANNELS],
        master: &MasterMixParams,
        monitor_out: &mut [f32],
        stream_out: &mut [f32],
        inspect: Option<(usize, &mut [f32; EQ_SPECTRUM_BINS])>,
    ) -> MixerMetersSnapshot {
        self.process_block_full(
            inputs,
            channels,
            master,
            (monitor_out, stream_out),
            inspect,
            ([false; MAX_CHANNELS], |_, _| {}),
        )
    }

    /// Full real-time mix pass supporting Voice FX, Sidechain Ducking, external VST hooks, and FFT spectrum.
    pub fn process_block_full<F>(
        &mut self,
        inputs: &[&[f32]; MAX_CHANNELS],
        channels: &[ChannelMixParams; MAX_CHANNELS],
        master: &MasterMixParams,
        outputs: (&mut [f32], &mut [f32]),
        mut inspect: Option<(usize, &mut [f32; EQ_SPECTRUM_BINS])>,
        external_fx: ([bool; MAX_CHANNELS], F),
    ) -> MixerMetersSnapshot
    where
        F: FnMut(usize, &mut [f32]),
    {
        let (monitor_out, stream_out) = outputs;
        let (has_external_fx, mut post_channel_fx) = external_fx;
        let frames = (monitor_out.len().min(stream_out.len())) / 2;
        let samples = frames * 2;
        monitor_out[..samples].fill(0.0);
        stream_out[..samples].fill(0.0);

        let inspect_channel = inspect.as_ref().map(|(ch, _)| *ch);
        if inspect_channel != self.last_inspect_channel {
            self.spectrum.reset();
            self.last_inspect_channel = inspect_channel;
        }

        let mut snapshot = MixerMetersSnapshot::default();
        if frames == 0 {
            return snapshot;
        }

        let any_solo = channels.iter().any(|c| c.solo);
        let inv_frames = 1.0 / frames as f32;

        for ch in 0..MAX_CHANNELS {
            let raw_input = inputs[ch];
            let params = channels[ch];

            let ch_frames = (raw_input.len() / 2).min(frames).min(BLOCK_SAMPLES / 2);
            let needs_mic_dsp = ch == 0 && master.mic_dsp.is_active();
            let needs_eq = params.eq.is_active();
            let needs_duck = ch > 0 && params.duck.enabled;
            let needs_ext = has_external_fx[ch];

            let input: &[f32] = if ch_frames > 0 && (needs_mic_dsp || needs_eq || needs_duck || needs_ext) {
                let ch_samples = ch_frames * 2;
                let buf = &mut self.channel_scratch[..ch_samples];
                buf.copy_from_slice(&raw_input[..ch_samples]);

                if ch == 0 {
                    if master.mic_dsp.hpf_enabled {
                        self.mic_hpf.set_cutoff_hz(master.mic_dsp.hpf_freq_hz);
                        self.mic_hpf.process_interleaved(buf);
                    } else {
                        self.mic_hpf.reset();
                    }
                    if master.mic_dsp.rnnoise.enabled {
                        snapshot.mic_rnnoise_vad =
                            self.mic_rnnoise.process_interleaved(buf, &master.mic_dsp.rnnoise);
                    } else {
                        let _ = self.mic_rnnoise.process_interleaved(buf, &master.mic_dsp.rnnoise);
                    }
                    if master.mic_dsp.gate_enabled {
                        self.mic_gate.set_params(
                            master.mic_dsp.gate_threshold_db,
                            master.mic_dsp.gate_release_ms,
                        );
                        self.mic_gate.process_interleaved(buf);
                    } else {
                        self.mic_gate.reset();
                    }
                    if master.mic_dsp.deesser.enabled {
                        self.mic_deesser
                            .process_interleaved(buf, &master.mic_dsp.deesser);
                    } else {
                        self.mic_deesser.reset();
                    }
                    if needs_eq {
                        self.channel_eqs[0].process_interleaved(buf, &params.eq);
                    }
                    if master.mic_dsp.compressor.enabled {
                        snapshot.mic_comp_gr_db =
                            self.mic_comp.process_interleaved(buf, &master.mic_dsp.compressor);
                    } else {
                        self.mic_comp.reset();
                    }
                    if master.mic_dsp.limiter.enabled {
                        self.mic_limiter
                            .process_interleaved(buf, &master.mic_dsp.limiter);
                    } else {
                        self.mic_limiter.reset();
                    }
                    if needs_ext {
                        post_channel_fx(0, buf);
                    }
                } else {
                    if needs_eq {
                        self.channel_eqs[ch].process_interleaved(buf, &params.eq);
                    }
                    if needs_ext {
                        post_channel_fx(ch, buf);
                    }
                    if needs_duck {
                        self.ducker.apply_to_channel(buf, &params.duck);
                    }
                }

                &self.channel_scratch[..ch_samples]
            } else {
                raw_input
            };

            if ch == 0 {
                if ch_frames > 0 {
                    self.ducker.update_detector(&input[..ch_frames * 2]);
                } else {
                    self.ducker.process_detector_silence(frames.min(BLOCK_FRAMES));
                }
            }

            if let Some((target_ch, ref mut spectrum_out)) = inspect {
                if target_ch == ch {
                    if ch_frames > 0 {
                        **spectrum_out =
                            *self.spectrum.process_interleaved(&input[..ch_frames * 2]);
                    } else {
                        **spectrum_out = *self.spectrum.process_silence();
                    }
                }
            }

            if ch_frames > 0 {
                snapshot.channels[ch] = self.channel_meters[ch].process_interleaved(&input[..ch_frames * 2]);
            } else {
                snapshot.channels[ch] = self.channel_meters[ch].process_silence(frames);
            }

            let target_stream = if params.stream_mute {
                0.0
            } else {
                normalized_to_linear(params.stream_gain_norm)
            };

            let monitor_allowed = !params.monitor_mute && (!any_solo || params.solo);
            let target_monitor = if monitor_allowed {
                normalized_to_linear(params.monitor_gain_norm)
            } else {
                0.0
            };

            let start_str = self.prev_stream_gain[ch];
            let start_mon = self.prev_monitor_gain[ch];
            let step_str = (target_stream - start_str) * inv_frames;
            let step_mon = (target_monitor - start_mon) * inv_frames;

            self.prev_stream_gain[ch] = target_stream;
            self.prev_monitor_gain[ch] = target_monitor;

            if ch_frames == 0 || (start_str == 0.0 && target_stream == 0.0 && start_mon == 0.0 && target_monitor == 0.0) {
                continue;
            }

            for f in 0..ch_frames {
                let idx = f * 2;
                let l = input[idx];
                let r = input[idx + 1];

                let g_str = start_str + step_str * (f as f32 + 1.0);
                let g_mon = start_mon + step_mon * (f as f32 + 1.0);

                stream_out[idx] += l * g_str;
                stream_out[idx + 1] += r * g_str;
                monitor_out[idx] += l * g_mon;
                monitor_out[idx + 1] += r * g_mon;
            }
        }

        // Apply master bus gain + mute with ramping, measure pre-clamp meters, then clamp output.
        let target_master_mon = if master.monitor_mute {
            0.0
        } else {
            normalized_to_linear(master.monitor_gain_norm)
        };
        let target_master_str = if master.stream_mute {
            0.0
        } else {
            normalized_to_linear(master.stream_gain_norm)
        };

        let start_m_mon = self.prev_master_monitor_gain;
        let start_m_str = self.prev_master_stream_gain;
        let step_m_mon = (target_master_mon - start_m_mon) * inv_frames;
        let step_m_str = (target_master_str - start_m_str) * inv_frames;

        self.prev_master_monitor_gain = target_master_mon;
        self.prev_master_stream_gain = target_master_str;

        for f in 0..frames {
            let idx = f * 2;
            let g_mon = start_m_mon + step_m_mon * (f as f32 + 1.0);
            let g_str = start_m_str + step_m_str * (f as f32 + 1.0);
            monitor_out[idx] *= g_mon;
            monitor_out[idx + 1] *= g_mon;
            stream_out[idx] *= g_str;
            stream_out[idx + 1] *= g_str;
        }

        snapshot.master_monitor = self
            .master_monitor_meter
            .process_interleaved(&monitor_out[..samples]);
        snapshot.master_stream = self
            .master_stream_meter
            .process_interleaved(&stream_out[..samples]);

        if master.limiter_enabled {
            self.master_limiter
                .process_interleaved(&mut monitor_out[..samples]);
            self.master_limiter
                .process_interleaved(&mut stream_out[..samples]);
        } else {
            for s in &mut monitor_out[..samples] {
                *s = s.clamp(-1.0, 1.0);
            }
            for s in &mut stream_out[..samples] {
                *s = s.clamp(-1.0, 1.0);
            }
        }

        snapshot
    }

    /// Resets all meters, gain ramp state, and mic DSP state.
    pub fn reset(&mut self) {
        for m in &mut self.channel_meters {
            m.reset();
        }
        self.master_monitor_meter.reset();
        self.master_stream_meter.reset();
        self.prev_stream_gain.fill(1.0);
        self.prev_monitor_gain.fill(1.0);
        self.prev_master_stream_gain = 1.0;
        self.prev_master_monitor_gain = 1.0;
        self.mic_hpf.reset();
        self.mic_rnnoise.reset();
        self.mic_gate.reset();
        self.mic_deesser.reset();
        self.mic_comp.reset();
        self.mic_limiter.reset();
        self.ducker.reset();
        for eq in &mut self.channel_eqs {
            eq.reset();
        }
        self.spectrum.reset();
        self.last_inspect_channel = None;
    }
}

impl Default for DualSubmixMixer {
    fn default() -> Self {
        Self::new(SAMPLE_RATE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BLOCK_SAMPLES;

    #[test]
    fn dual_bus_separation_and_mute_isolation() {
        let mut mixer = DualSubmixMixer::new(SAMPLE_RATE);
        let ch0 = [0.5_f32; BLOCK_SAMPLES];
        let empty: &[f32] = &[];
        let inputs: [&[f32]; MAX_CHANNELS] = [ch0.as_slice(), empty, empty, empty, empty, empty, empty, empty];

        let mut params = [ChannelMixParams::default(); MAX_CHANNELS];
        params[0].stream_mute = true; // Stream muted, Monitor active at unity.

        let master = MasterMixParams::default();
        let mut mon_out = [0.0_f32; BLOCK_SAMPLES];
        let mut str_out = [0.0_f32; BLOCK_SAMPLES];

        // Run a second block so ramp settles cleanly at target.
        let _ = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);
        let _ = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);

        assert!(mon_out.iter().all(|&s| (s - 0.5).abs() < 1e-4));
        assert!(str_out.iter().all(|&s| s.abs() < 1e-6));
    }

    #[test]
    fn broadcast_solo_isolates_monitor_without_affecting_stream() {
        let mut mixer = DualSubmixMixer::new(SAMPLE_RATE);
        let ch0 = [0.25_f32; BLOCK_SAMPLES];
        let ch1 = [0.5_f32; BLOCK_SAMPLES];
        let empty: &[f32] = &[];
        let inputs: [&[f32]; MAX_CHANNELS] = [
            ch0.as_slice(),
            ch1.as_slice(),
            empty,
            empty,
            empty,
            empty,
            empty,
            empty,
        ];

        let mut params = [ChannelMixParams::default(); MAX_CHANNELS];
        params[0].solo = true;

        let master = MasterMixParams::default();
        let mut mon_out = [0.0_f32; BLOCK_SAMPLES];
        let mut str_out = [0.0_f32; BLOCK_SAMPLES];

        let _ = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);
        let _ = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);

        // Monitor hears only ch0 (0.25), Stream still receives ch0 + ch1 (0.75).
        assert!(mon_out.iter().all(|&s| (s - 0.25).abs() < 1e-4));
        assert!(str_out.iter().all(|&s| (s - 0.75).abs() < 1e-4));
    }

    #[test]
    fn logarithmic_gain_accuracy_and_clipping_clamp() {
        let mut mixer = DualSubmixMixer::new(SAMPLE_RATE);
        let ch0 = [0.8_f32; BLOCK_SAMPLES];
        let empty: &[f32] = &[];
        let inputs: [&[f32]; MAX_CHANNELS] = [ch0.as_slice(), empty, empty, empty, empty, empty, empty, empty];

        let mut params = [ChannelMixParams::default(); MAX_CHANNELS];
        params[0].stream_gain_norm = 1.0; // +12 dB -> ~3.98x => 0.8 * 3.98 > 1.0 (clips)
        params[0].monitor_gain_norm = (60.0 - 6.0) / 72.0; // -6 dB -> ~0.501187x

        let master = MasterMixParams::default();
        let mut mon_out = [0.0_f32; BLOCK_SAMPLES];
        let mut str_out = [0.0_f32; BLOCK_SAMPLES];

        let _ = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);
        let snap = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);

        assert!((mon_out[0] - (0.8 * 0.501_187_2)).abs() < 1e-3);
        assert!(snap.master_stream.is_clipping);
        assert!(str_out.iter().all(|&s| s.abs() <= CLIP_THRESHOLD_LINEAR + 1e-6));
    }

    #[test]
    fn mic_hpf_and_gate_process_channel_zero() {
        let mut mixer = DualSubmixMixer::new(SAMPLE_RATE);
        let mic_floor = [0.001_f32; BLOCK_SAMPLES];
        let empty: &[f32] = &[];
        let inputs: [&[f32]; MAX_CHANNELS] =
            [mic_floor.as_slice(), empty, empty, empty, empty, empty, empty, empty];

        let params = [ChannelMixParams::default(); MAX_CHANNELS];
        let master = MasterMixParams {
            mic_dsp: MicDspParams {
                hpf_enabled: true,
                gate_enabled: true,
                ..MicDspParams::default()
            },
            ..MasterMixParams::default()
        };
        let mut mon_out = [0.0_f32; BLOCK_SAMPLES];
        let mut str_out = [0.0_f32; BLOCK_SAMPLES];

        let _ = mixer.process_block(&inputs, &params, &master, &mut mon_out, &mut str_out);
        assert!(str_out.iter().all(|&s| s.abs() < 1e-6));
    }

    #[test]
    fn channel_eq_affects_both_monitor_and_stream_buses() {
        let mut mixer = DualSubmixMixer::new(SAMPLE_RATE);
        let mut tone = [0.0_f32; BLOCK_SAMPLES];
        for (i, lr) in tone.chunks_exact_mut(2).enumerate() {
            let v = (std::f32::consts::TAU * 1_000.0 * (i as f32) / SAMPLE_RATE as f32).sin() * 0.15;
            lr[0] = v;
            lr[1] = v;
        }
        let empty: &[f32] = &[];
        let inputs: [&[f32]; MAX_CHANNELS] =
            [empty, tone.as_slice(), empty, empty, empty, empty, empty, empty];

        let mut bands = crate::default_eq_bands();
        bands[5].gain_db = 6.0;
        let mut params = [ChannelMixParams::default(); MAX_CHANNELS];
        params[1].eq = ChannelEqParams {
            enabled: true,
            preamp_db: 0.0,
            bands,
        };
        let master = MasterMixParams::default();
        let mut mon_out = [0.0_f32; BLOCK_SAMPLES];
        let mut str_out = [0.0_f32; BLOCK_SAMPLES];
        let mut spectrum = [0.0_f32; EQ_SPECTRUM_BINS];

        for _ in 0..8 {
            let _ = mixer.process_block_with_spectrum(
                &inputs,
                &params,
                &master,
                &mut mon_out,
                &mut str_out,
                Some((1, &mut spectrum)),
            );
        }
        let peak_mon = mon_out.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        let peak_str = str_out.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
        assert!(peak_mon > 0.25, "expected +6 dB 1kHz boost on Monitor, got {peak_mon}");
        assert!(peak_str > 0.25, "expected +6 dB 1kHz boost on Stream, got {peak_str}");
        assert!(
            spectrum.iter().any(|&b| b > 0.5),
            "expected post-DSP FFT spectrum activity on inspected channel"
        );
    }
}
