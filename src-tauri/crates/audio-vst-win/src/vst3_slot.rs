//! Lock-free `vst3-host` real-time plugin wrapper with STA COM lifecycle isolation.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use audio_dsp::{BLOCK_FRAMES, SAMPLE_RATE};
use vst3_host::{AudioBuffers, RealtimePluginRunner, RtControl, Vst3Host};

use crate::{decode_hex, sanitize_vst_sample, VstHostError, VstParamInfo, MAX_EXPOSED_VST_PARAMS};

/// Real-time audio-thread VST3 runner wrapping `RealtimePluginRunner` + pre-allocated `AudioBuffers`.
pub struct Vst3AudioRunner {
    runner: RealtimePluginRunner,
    buffers: AudioBuffers,
    bypass: Arc<AtomicBool>,
}

impl Vst3AudioRunner {
    /// Processes interleaved 48 kHz stereo audio through the hosted VST3 plugin with zero steady-state allocations.
    pub fn process_interleaved(&mut self, stereo: &mut [f32]) {
        if self.bypass.load(Ordering::Relaxed) {
            return;
        }
        let frames = (stereo.len() / 2).min(self.buffers.block_size);
        if frames == 0 || self.buffers.inputs.is_empty() || self.buffers.outputs.is_empty() {
            return;
        }

        for f in 0..frames {
            self.buffers.inputs[0][f] = stereo[f * 2];
            if self.buffers.inputs.len() > 1 {
                self.buffers.inputs[1][f] = stereo[f * 2 + 1];
            }
            self.buffers.outputs[0][f] = 0.0;
            if self.buffers.outputs.len() > 1 {
                self.buffers.outputs[1][f] = 0.0;
            }
        }

        if self.runner.process(&mut self.buffers).is_ok() {
            let out_channels = self.buffers.outputs.len();
            for f in 0..frames {
                let l = sanitize_vst_sample(self.buffers.outputs[0][f]);
                let r = if out_channels > 1 {
                    sanitize_vst_sample(self.buffers.outputs[1][f])
                } else {
                    l
                };
                stereo[f * 2] = l;
                stereo[f * 2 + 1] = r;
            }
        }
    }
}

/// Control-plane handle owned strictly by the single VST STA manager thread.
pub(crate) struct Vst3ControlHandle {
    control: RtControl,
    bypass: Arc<AtomicBool>,
    name: String,
    params: Vec<VstParamInfo>,
}

impl Vst3ControlHandle {
    /// Loads a `.vst3` plugin bundle/file on the STA thread, restores saved state, and splits into `(runner, handle)`.
    pub(crate) fn load(
        path: &Path,
        bypassed: bool,
        saved_params: &[(u32, f32)],
        saved_state_hex: Option<&str>,
    ) -> Result<(Vst3AudioRunner, Self), VstHostError> {
        if !path.exists() {
            return Err(VstHostError::NotFound(path.display().to_string()));
        }

        let mut host = Vst3Host::builder()
            .sample_rate(f64::from(SAMPLE_RATE))
            .block_size(BLOCK_FRAMES)
            .input_channels(2)
            .output_channels(2)
            .with_process_isolation(false)
            .build()
            .map_err(|e| VstHostError::LoadFailed(e.to_string()))?;

        let mut plugin = host
            .load_plugin(path)
            .map_err(|e| VstHostError::LoadFailed(e.to_string()))?;

        if let Some(hex) = saved_state_hex {
            if let Some(bytes) = decode_hex(hex) {
                let _ = plugin.load_state(&bytes);
            }
        }
        for &(id, val) in saved_params {
            let _ = plugin.set_parameter(id, f64::from(val.clamp(0.0, 1.0)));
        }

        let name = if plugin.info().name.trim().is_empty() {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("VST3 Plugin")
                .to_string()
        } else {
            plugin.info().name.clone()
        };

        let in_ch = 2_usize;
        let out_ch = plugin.output_channel_count().clamp(1, 2);

        let raw_params = plugin.get_parameters().unwrap_or_default();
        let params: Vec<VstParamInfo> = raw_params
            .into_iter()
            .filter(|p| !p.is_read_only && !p.is_bypass)
            .take(MAX_EXPOSED_VST_PARAMS)
            .map(|p| {
                let formatted = plugin
                    .format_parameter(p.id, p.value)
                    .unwrap_or_else(|_| p.format_value(p.value));
                VstParamInfo {
                    id: p.id,
                    name: if p.name.trim().is_empty() {
                        format!("PARAM {}", p.id)
                    } else {
                        p.name
                    },
                    units: p.unit,
                    value: p.value.clamp(0.0, 1.0) as f32,
                    default_value: p.default.clamp(0.0, 1.0) as f32,
                    display_value: formatted,
                    step_count: p.step_count,
                }
            })
            .collect();

        let (mut runner, control) = RealtimePluginRunner::new(plugin, 256);
        runner
            .start()
            .map_err(|e| VstHostError::LoadFailed(format!("failed to start VST3 processor: {e}")))?;

        let bypass_arc = Arc::new(AtomicBool::new(bypassed));
        let audio_runner = Vst3AudioRunner {
            runner,
            buffers: AudioBuffers::new(in_ch, out_ch, BLOCK_FRAMES, f64::from(SAMPLE_RATE)),
            bypass: Arc::clone(&bypass_arc),
        };

        let handle = Self {
            control,
            bypass: bypass_arc,
            name,
            params,
        };
        Ok((audio_runner, handle))
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn set_bypass(&self, bypassed: bool) {
        self.bypass.store(bypassed, Ordering::Relaxed);
    }

    pub(crate) fn set_parameter(&mut self, id: u32, value: f32) -> Result<String, VstHostError> {
        let clamped = if value.is_finite() {
            value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if !self.control.set_parameter(id, f64::from(clamped)) {
            return Err(VstHostError::OperationFailed(
                "VST3 parameter control queue full".to_string(),
            ));
        }
        if let Some(p) = self.params.iter_mut().find(|p| p.id == id) {
            p.value = clamped;
            p.display_value = if p.units.is_empty() {
                format!("{clamped:.3}")
            } else {
                format!("{clamped:.3} {}", p.units)
            };
            return Ok(p.display_value.clone());
        }
        Ok(format!("{clamped:.3}"))
    }

    pub(crate) fn params(&self) -> &[VstParamInfo] {
        &self.params
    }

    /// Stops and drops `runner` on this STA owner thread, then destroys COM plugin via `service_teardown`.
    pub(crate) fn teardown(mut self, mut runner: Vst3AudioRunner) {
        let _ = runner.runner.stop();
        drop(runner);
        let _ = self.control.service_teardown();
    }
}
