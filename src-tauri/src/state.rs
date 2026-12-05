//! Lock-free shared audio engine state and real-time mixing thread.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use audio_backend_win::capture::{
    enumerate_audio_sessions, is_process_alive, ProcessLoopbackCapture,
};
use audio_backend_win::game_detect::{
    detect_best_game_session, foreground_window_pid, is_known_non_game_pid,
};
use audio_backend_win::mic::{enumerate_input_devices, MicCaptureStream};
use audio_backend_win::output::{enumerate_output_devices, WasapiOutputStream};
use audio_backend_win::{
    create_audio_ring_buffer, elevate_current_thread_rt, is_autostart_enabled, AudioRingConsumer,
    AudioRingProducer, AudioSessionInfo, HighResTimer, JitterReadStatus, StereoJitterReader,
    DEFAULT_JITTER_HIGH_WATER_FRAMES, DEFAULT_JITTER_TARGET_FRAMES, DEFAULT_RING_FRAMES,
};
use audio_dsp::{
    default_eq_bands, AtomicF32, ChannelDuckParams, ChannelEqParams, ChannelMixParams,
    CompressorParams, DeEsserParams, DualSubmixMixer, EqBandParams, EqFilterKind, MasterMixParams,
    MicDspParams, MicLimiterParams, MixBus, RnnoiseParams, BLOCK_FRAMES, BLOCK_SAMPLES,
    EQ_BAND_COUNT, EQ_MAX_FREQ_HZ, EQ_MAX_GAIN_DB, EQ_MAX_Q, EQ_MIN_FREQ_HZ, EQ_MIN_GAIN_DB,
    EQ_MIN_Q, EQ_SPECTRUM_BINS, MAX_CHANNELS, SAMPLE_RATE, UNITY_GAIN_NORM,
};
use audio_vst_win::{
    pick_vst_file_dialog, pick_vst_folder_dialog, scan_vst_plugins_in_paths, DiscoveredVstPlugin,
    RtVstPlugin, SavedVstSlotConfig, VstManager, VstSlotSnapshot, MAX_VST_SLOTS_PER_CHANNEL,
};
use ringbuf::traits::{Consumer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};

use crate::config::{
    default_config_path, load_config, make_unique_eq_preset_id, sanitize_eq_preset_name,
    save_config, ChannelMixPreset, LunamixConfig, ProfilePreset, SavedEqPreset,
    MAX_CUSTOM_EQ_PRESETS,
};

pub const MONITOR_MASTER_METER_IDX: usize = 8;
pub const STREAM_MASTER_METER_IDX: usize = 9;
pub const TOTAL_METER_SLOTS: usize = MAX_CHANNELS + 2;

const CMD_QUEUE_CAPACITY: usize = 64;
const RETIRE_QUEUE_CAPACITY: usize = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Mic,
    App,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSessionDto {
    pub pid: u32,
    pub process_name: String,
    pub display_name: String,
    pub assigned_channel_id: Option<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceDto {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelStateDto {
    pub id: String,
    pub index: usize,
    pub kind: ChannelKind,
    pub label: String,
    pub assigned_pid: Option<u32>,
    pub assigned_app_name: Option<String>,
    pub saved_app_name: Option<String>,
    pub assigned_device_id: Option<String>,
    pub assigned_device_name: Option<String>,
    pub stream_gain: f32,
    pub monitor_gain: f32,
    pub stream_mute: bool,
    pub monitor_mute: bool,
    pub solo: bool,
    pub linked: bool,
    pub auto_game: bool,
    pub duck_enabled: bool,
    pub duck_amount_db: f32,
    pub eq_enabled: bool,
    pub eq_preamp_db: f32,
    pub eq_bands: [EqBandParams; EQ_BAND_COUNT],
    pub vst_slots: Vec<VstSlotSnapshot>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MasterBusStateDto {
    pub bus: MixBus,
    pub meter_index: usize,
    pub gain: f32,
    pub muted: bool,
    pub device_id: Option<String>,
    pub device_name: String,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatusDto {
    pub sample_rate: u32,
    pub block_frames: usize,
    pub latency_ms: f32,
    pub bit_depth: &'static str,
    pub running: bool,
    pub xrun_count: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomEqPresetDto {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub preamp_db: f32,
    pub bands: [EqBandParams; EQ_BAND_COUNT],
}

impl From<&SavedEqPreset> for CustomEqPresetDto {
    fn from(preset: &SavedEqPreset) -> Self {
        let resolved = preset.resolved_eq_params();
        Self {
            id: preset.id.clone(),
            name: preset.name.clone(),
            enabled: resolved.enabled,
            preamp_db: resolved.preamp_db,
            bands: resolved.bands,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshotDto {
    pub active_profile: String,
    pub profiles: Vec<String>,
    pub channels: Vec<ChannelStateDto>,
    pub master_monitor: MasterBusStateDto,
    pub master_stream: MasterBusStateDto,
    pub mic_hpf: bool,
    pub mic_gate: bool,
    pub mic_dsp: MicDspParams,
    pub master_limiter: bool,
    pub can_add_channel: bool,
    pub auto_start: bool,
    pub vst_scan_paths: Vec<String>,
    pub custom_eq_presets: Vec<CustomEqPresetDto>,
    pub status: EngineStatusDto,
}

#[derive(Debug)]
struct EqBandAtomics {
    enabled: AtomicBool,
    kind: AtomicU8,
    freq_hz: AtomicF32,
    gain_db: AtomicF32,
    q: AtomicF32,
}

impl EqBandAtomics {
    fn from_params(band: &EqBandParams) -> Self {
        Self {
            enabled: AtomicBool::new(band.enabled),
            kind: AtomicU8::new(band.kind as u8),
            freq_hz: AtomicF32::new(band.freq_hz),
            gain_db: AtomicF32::new(band.gain_db),
            q: AtomicF32::new(band.q),
        }
    }

    fn load(&self) -> EqBandParams {
        EqBandParams {
            enabled: self.enabled.load(Ordering::Relaxed),
            kind: EqFilterKind::from_u8(self.kind.load(Ordering::Relaxed)),
            freq_hz: self.freq_hz.load(Ordering::Relaxed),
            gain_db: self.gain_db.load(Ordering::Relaxed),
            q: self.q.load(Ordering::Relaxed),
        }
    }

    fn store(&self, band: &EqBandParams) {
        let freq_hz = if band.freq_hz.is_finite() {
            band.freq_hz.clamp(EQ_MIN_FREQ_HZ, EQ_MAX_FREQ_HZ)
        } else {
            1_000.0
        };
        let gain_db = if band.gain_db.is_finite() {
            band.gain_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
        } else {
            0.0
        };
        let q = if band.q.is_finite() {
            band.q.clamp(EQ_MIN_Q, EQ_MAX_Q)
        } else {
            1.4
        };
        self.enabled.store(band.enabled, Ordering::Relaxed);
        self.kind.store(band.kind as u8, Ordering::Relaxed);
        self.freq_hz.store(freq_hz, Ordering::Relaxed);
        self.gain_db.store(gain_db, Ordering::Relaxed);
        self.q.store(q, Ordering::Relaxed);
    }
}

#[derive(Debug)]
struct MicDspAtomics {
    hpf_enabled: AtomicBool,
    hpf_freq_hz: AtomicF32,
    rnnoise_enabled: AtomicBool,
    rnnoise_strength: AtomicF32,
    rnnoise_vad_threshold: AtomicF32,
    gate_enabled: AtomicBool,
    gate_threshold_db: AtomicF32,
    gate_release_ms: AtomicF32,
    deesser_enabled: AtomicBool,
    deesser_freq_hz: AtomicF32,
    deesser_threshold_db: AtomicF32,
    deesser_max_reduction_db: AtomicF32,
    comp_enabled: AtomicBool,
    comp_threshold_db: AtomicF32,
    comp_ratio: AtomicF32,
    comp_attack_ms: AtomicF32,
    comp_release_ms: AtomicF32,
    comp_makeup_db: AtomicF32,
    limiter_enabled: AtomicBool,
    limiter_ceiling_db: AtomicF32,
}

impl MicDspAtomics {
    fn from_params(dsp: &MicDspParams) -> Self {
        Self {
            hpf_enabled: AtomicBool::new(dsp.hpf_enabled),
            hpf_freq_hz: AtomicF32::new(dsp.hpf_freq_hz),
            rnnoise_enabled: AtomicBool::new(dsp.rnnoise.enabled),
            rnnoise_strength: AtomicF32::new(dsp.rnnoise.strength),
            rnnoise_vad_threshold: AtomicF32::new(dsp.rnnoise.vad_threshold),
            gate_enabled: AtomicBool::new(dsp.gate_enabled),
            gate_threshold_db: AtomicF32::new(dsp.gate_threshold_db),
            gate_release_ms: AtomicF32::new(dsp.gate_release_ms),
            deesser_enabled: AtomicBool::new(dsp.deesser.enabled),
            deesser_freq_hz: AtomicF32::new(dsp.deesser.freq_hz),
            deesser_threshold_db: AtomicF32::new(dsp.deesser.threshold_db),
            deesser_max_reduction_db: AtomicF32::new(dsp.deesser.max_reduction_db),
            comp_enabled: AtomicBool::new(dsp.compressor.enabled),
            comp_threshold_db: AtomicF32::new(dsp.compressor.threshold_db),
            comp_ratio: AtomicF32::new(dsp.compressor.ratio),
            comp_attack_ms: AtomicF32::new(dsp.compressor.attack_ms),
            comp_release_ms: AtomicF32::new(dsp.compressor.release_ms),
            comp_makeup_db: AtomicF32::new(dsp.compressor.makeup_db),
            limiter_enabled: AtomicBool::new(dsp.limiter.enabled),
            limiter_ceiling_db: AtomicF32::new(dsp.limiter.ceiling_db),
        }
    }

    fn load(&self) -> MicDspParams {
        MicDspParams {
            hpf_enabled: self.hpf_enabled.load(Ordering::Relaxed),
            hpf_freq_hz: self.hpf_freq_hz.load(Ordering::Relaxed),
            rnnoise: RnnoiseParams {
                enabled: self.rnnoise_enabled.load(Ordering::Relaxed),
                strength: self.rnnoise_strength.load(Ordering::Relaxed),
                vad_threshold: self.rnnoise_vad_threshold.load(Ordering::Relaxed),
            },
            gate_enabled: self.gate_enabled.load(Ordering::Relaxed),
            gate_threshold_db: self.gate_threshold_db.load(Ordering::Relaxed),
            gate_release_ms: self.gate_release_ms.load(Ordering::Relaxed),
            deesser: DeEsserParams {
                enabled: self.deesser_enabled.load(Ordering::Relaxed),
                freq_hz: self.deesser_freq_hz.load(Ordering::Relaxed),
                threshold_db: self.deesser_threshold_db.load(Ordering::Relaxed),
                max_reduction_db: self.deesser_max_reduction_db.load(Ordering::Relaxed),
            },
            compressor: CompressorParams {
                enabled: self.comp_enabled.load(Ordering::Relaxed),
                threshold_db: self.comp_threshold_db.load(Ordering::Relaxed),
                ratio: self.comp_ratio.load(Ordering::Relaxed),
                attack_ms: self.comp_attack_ms.load(Ordering::Relaxed),
                release_ms: self.comp_release_ms.load(Ordering::Relaxed),
                makeup_db: self.comp_makeup_db.load(Ordering::Relaxed),
            },
            limiter: MicLimiterParams {
                enabled: self.limiter_enabled.load(Ordering::Relaxed),
                ceiling_db: self.limiter_ceiling_db.load(Ordering::Relaxed),
            },
        }
    }

    fn store(&self, dsp: &MicDspParams) {
        let clamp = |v: f32, lo: f32, hi: f32, def: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        self.hpf_enabled.store(dsp.hpf_enabled, Ordering::Relaxed);
        self.hpf_freq_hz
            .store(clamp(dsp.hpf_freq_hz, 40.0, 200.0, 80.0), Ordering::Relaxed);
        self.rnnoise_enabled
            .store(dsp.rnnoise.enabled, Ordering::Relaxed);
        self.rnnoise_strength
            .store(clamp(dsp.rnnoise.strength, 0.0, 1.0, 1.0), Ordering::Relaxed);
        self.rnnoise_vad_threshold.store(
            clamp(dsp.rnnoise.vad_threshold, 0.0, 0.95, 0.0),
            Ordering::Relaxed,
        );
        self.gate_enabled.store(dsp.gate_enabled, Ordering::Relaxed);
        self.gate_threshold_db.store(
            clamp(dsp.gate_threshold_db, -70.0, -15.0, -45.0),
            Ordering::Relaxed,
        );
        self.gate_release_ms.store(
            clamp(dsp.gate_release_ms, 30.0, 500.0, 150.0),
            Ordering::Relaxed,
        );
        self.deesser_enabled
            .store(dsp.deesser.enabled, Ordering::Relaxed);
        self.deesser_freq_hz.store(
            clamp(dsp.deesser.freq_hz, 4_000.0, 10_000.0, 6_500.0),
            Ordering::Relaxed,
        );
        self.deesser_threshold_db.store(
            clamp(dsp.deesser.threshold_db, -45.0, -6.0, -22.0),
            Ordering::Relaxed,
        );
        self.deesser_max_reduction_db.store(
            clamp(dsp.deesser.max_reduction_db, 0.0, 12.0, 5.0),
            Ordering::Relaxed,
        );
        self.comp_enabled
            .store(dsp.compressor.enabled, Ordering::Relaxed);
        self.comp_threshold_db.store(
            clamp(dsp.compressor.threshold_db, -40.0, 0.0, -20.0),
            Ordering::Relaxed,
        );
        self.comp_ratio.store(
            clamp(dsp.compressor.ratio, 1.0, 20.0, 4.0),
            Ordering::Relaxed,
        );
        self.comp_attack_ms.store(
            clamp(dsp.compressor.attack_ms, 1.0, 100.0, 8.0),
            Ordering::Relaxed,
        );
        self.comp_release_ms.store(
            clamp(dsp.compressor.release_ms, 20.0, 1000.0, 120.0),
            Ordering::Relaxed,
        );
        self.comp_makeup_db.store(
            clamp(dsp.compressor.makeup_db, 0.0, 24.0, 6.0),
            Ordering::Relaxed,
        );
        self.limiter_enabled
            .store(dsp.limiter.enabled, Ordering::Relaxed);
        self.limiter_ceiling_db.store(
            clamp(dsp.limiter.ceiling_db, -6.0, -0.1, -1.0),
            Ordering::Relaxed,
        );
    }
}

#[derive(Debug)]
struct ChannelControlAtomics {
    stream_gain: AtomicF32,
    monitor_gain: AtomicF32,
    stream_mute: AtomicBool,
    monitor_mute: AtomicBool,
    solo: AtomicBool,
    duck_enabled: AtomicBool,
    duck_amount_db: AtomicF32,
    eq_enabled: AtomicBool,
    eq_preamp_db: AtomicF32,
    eq_bands: [EqBandAtomics; EQ_BAND_COUNT],
}

impl ChannelControlAtomics {
    fn load_eq(&self) -> ChannelEqParams {
        ChannelEqParams {
            enabled: self.eq_enabled.load(Ordering::Relaxed),
            preamp_db: self.eq_preamp_db.load(Ordering::Relaxed),
            bands: std::array::from_fn(|b| self.eq_bands[b].load()),
        }
    }

    fn store_eq(&self, eq: &ChannelEqParams) {
        self.eq_enabled.store(eq.enabled, Ordering::Relaxed);
        let preamp_db = if eq.preamp_db.is_finite() {
            eq.preamp_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
        } else {
            0.0
        };
        self.eq_preamp_db.store(preamp_db, Ordering::Relaxed);
        for (slot, band) in self.eq_bands.iter().zip(eq.bands.iter()) {
            slot.store(band);
        }
    }
}

impl Default for ChannelControlAtomics {
    fn default() -> Self {
        let defaults = default_eq_bands();
        Self {
            stream_gain: AtomicF32::new(UNITY_GAIN_NORM),
            monitor_gain: AtomicF32::new(UNITY_GAIN_NORM),
            stream_mute: AtomicBool::new(false),
            monitor_mute: AtomicBool::new(false),
            solo: AtomicBool::new(false),
            duck_enabled: AtomicBool::new(false),
            duck_amount_db: AtomicF32::new(-10.0),
            eq_enabled: AtomicBool::new(false),
            eq_preamp_db: AtomicF32::new(0.0),
            eq_bands: std::array::from_fn(|b| EqBandAtomics::from_params(&defaults[b])),
        }
    }
}

#[derive(Debug, Default)]
pub struct AtomicMeterSlot {
    pub peak_l: AtomicF32,
    pub peak_r: AtomicF32,
    pub is_clipping: AtomicBool,
}

/// Lock-free atomic state shared between Tauri IPC handlers and the RT mixing thread.
pub struct SharedEngineAtomics {
    channels: [ChannelControlAtomics; MAX_CHANNELS],
    master_monitor_gain: AtomicF32,
    master_stream_gain: AtomicF32,
    master_monitor_mute: AtomicBool,
    master_stream_mute: AtomicBool,
    mic_dsp: MicDspAtomics,
    master_limiter: AtomicBool,
    pub eq_inspect_slot: AtomicIsize,
    pub eq_spectrum: [AtomicF32; EQ_SPECTRUM_BINS],
    pub mic_fx_inspect: AtomicBool,
    pub mic_comp_gr_db: AtomicF32,
    pub mic_rnnoise_vad: AtomicF32,
    pub meters: [AtomicMeterSlot; TOTAL_METER_SLOTS],
    pub running: AtomicBool,
    pub xrun_count: AtomicU64,
}

impl Default for SharedEngineAtomics {
    fn default() -> Self {
        let def_mic = MicDspParams::default();
        Self {
            channels: std::array::from_fn(|_| ChannelControlAtomics::default()),
            master_monitor_gain: AtomicF32::new(UNITY_GAIN_NORM),
            master_stream_gain: AtomicF32::new(UNITY_GAIN_NORM),
            master_monitor_mute: AtomicBool::new(false),
            master_stream_mute: AtomicBool::new(false),
            mic_dsp: MicDspAtomics::from_params(&def_mic),
            master_limiter: AtomicBool::new(true),
            eq_inspect_slot: AtomicIsize::new(-1),
            eq_spectrum: std::array::from_fn(|_| AtomicF32::new(0.0)),
            mic_fx_inspect: AtomicBool::new(false),
            mic_comp_gr_db: AtomicF32::new(0.0),
            mic_rnnoise_vad: AtomicF32::new(0.0),
            meters: std::array::from_fn(|_| AtomicMeterSlot::default()),
            running: AtomicBool::new(false),
            xrun_count: AtomicU64::new(0),
        }
    }
}

enum RtCommand {
    AttachCapture {
        slot: usize,
        consumer: AudioRingConsumer,
    },
    DetachCapture {
        slot: usize,
    },
    AttachOutput {
        bus: MixBus,
        producer: AudioRingProducer,
    },
    DetachOutput {
        bus: MixBus,
    },
    AttachVst {
        slot: usize,
        vst_index: usize,
        slot_id: u64,
        plugin: Box<RtVstPlugin>,
    },
    DetachVst {
        slot: usize,
        vst_index: usize,
    },
    MoveVst {
        slot: usize,
        from_index: usize,
        to_index: usize,
    },
}

enum RtRetired {
    CaptureConsumer(AudioRingConsumer),
    OutputProducer(AudioRingProducer),
    VstPlugin {
        slot_id: u64,
        plugin: Box<RtVstPlugin>,
    },
}

enum ActiveCapture {
    Process(ProcessLoopbackCapture),
    Mic(MicCaptureStream),
}

impl ActiveCapture {
    fn is_running(&self) -> bool {
        match self {
            Self::Process(cap) => cap.is_running(),
            Self::Mic(mic) => mic.is_running(),
        }
    }

    fn stop(&mut self) {
        match self {
            Self::Process(cap) => cap.stop(),
            Self::Mic(mic) => mic.stop(),
        }
    }
}

struct ChannelAssignment {
    id: String,
    kind: ChannelKind,
    label: String,
    enabled: bool,
    linked: bool,
    auto_game: bool,
    pid: Option<u32>,
    app_name: Option<String>,
    saved_app_name: Option<String>,
    device_id: Option<String>,
    device_name: Option<String>,
    capture: Option<ActiveCapture>,
}

struct OutputSlot {
    device_id: Option<String>,
    device_name: String,
    stream: Option<WasapiOutputStream>,
}

struct ControlPlane {
    channels: Vec<ChannelAssignment>,
    monitor_out: OutputSlot,
    stream_out: OutputSlot,
    vst_manager: VstManager,
    vst_slot_ids: [Vec<u64>; MAX_CHANNELS],
    cmd_tx: HeapProd<RtCommand>,
    retire_rx: HeapCons<RtRetired>,
    config_path: PathBuf,
    config: LunamixConfig,
}

impl ControlPlane {
    fn drain_retired(&mut self) {
        while let Some(retired) = self.retire_rx.try_pop() {
            match retired {
                RtRetired::CaptureConsumer(cons) => drop(cons),
                RtRetired::OutputProducer(prod) => drop(prod),
                RtRetired::VstPlugin { slot_id, plugin } => {
                    self.vst_manager.retire_runner(slot_id, plugin);
                }
            }
        }
    }

    fn send_rt(&mut self, cmd: RtCommand) -> Result<(), String> {
        self.drain_retired();
        self.cmd_tx
            .try_push(cmd)
            .map_err(|_| "real-time command queue is full".to_string())
    }

    fn send_rt_or_return(&mut self, cmd: RtCommand) -> Result<(), RtCommand> {
        self.drain_retired();
        self.cmd_tx.try_push(cmd)
    }

    fn capture_atomics_into_active_profile(&mut self, atomics: &SharedEngineAtomics) {
        let mut ch_map = std::collections::BTreeMap::new();
        for (idx, ch) in self.channels.iter().enumerate() {
            let a = &atomics.channels[idx];
            let eq = a.load_eq();
            ch_map.insert(
                ch.id.clone(),
                ChannelMixPreset {
                    stream_gain: a.stream_gain.load(Ordering::Relaxed),
                    monitor_gain: a.monitor_gain.load(Ordering::Relaxed),
                    stream_mute: a.stream_mute.load(Ordering::Relaxed),
                    monitor_mute: a.monitor_mute.load(Ordering::Relaxed),
                    solo: a.solo.load(Ordering::Relaxed),
                    linked: ch.linked,
                    duck_enabled: a.duck_enabled.load(Ordering::Relaxed),
                    duck_amount_db: a.duck_amount_db.load(Ordering::Relaxed),
                    eq_enabled: eq.enabled,
                    eq_preamp_db: eq.preamp_db,
                    eq_bands: eq.bands.to_vec(),
                    eq_gains: Vec::new(),
                },
            );
        }
        let mic_dsp = atomics.mic_dsp.load();
        let preset = ProfilePreset {
            channels: ch_map,
            master_monitor_gain: atomics.master_monitor_gain.load(Ordering::Relaxed),
            master_stream_gain: atomics.master_stream_gain.load(Ordering::Relaxed),
            master_monitor_mute: atomics.master_monitor_mute.load(Ordering::Relaxed),
            master_stream_mute: atomics.master_stream_mute.load(Ordering::Relaxed),
            mic_hpf: mic_dsp.hpf_enabled,
            mic_gate: mic_dsp.gate_enabled,
            mic_dsp: Some(mic_dsp),
            master_limiter: atomics.master_limiter.load(Ordering::Relaxed),
        };
        let active = self.config.active_profile.clone();
        self.config.profiles.insert(active, preset);

        for (idx, ch) in self.channels.iter().enumerate() {
            if let Some(meta) = self.config.channel_metas.iter_mut().find(|m| m.index == idx) {
                meta.label = ch.label.clone();
                meta.enabled = ch.enabled;
                meta.auto_game = Some(ch.auto_game);
            }
            let saved_vsts: Vec<SavedVstSlotConfig> = self.vst_slot_ids[idx]
                .iter()
                .filter_map(|&slot_id| self.vst_manager.export_slot_config(slot_id))
                .collect();
            if saved_vsts.is_empty() {
                self.config.channel_vsts.remove(&ch.id);
            } else {
                self.config.channel_vsts.insert(ch.id.clone(), saved_vsts);
            }
        }
    }

    fn persist_config(&mut self, atomics: &SharedEngineAtomics) -> Result<(), String> {
        self.capture_atomics_into_active_profile(atomics);
        save_config(&self.config_path, &self.config)
    }
}

fn apply_profile_to_control_and_atomics(
    preset: &ProfilePreset,
    channels: &mut [ChannelAssignment],
    atomics: &SharedEngineAtomics,
) {
    for (idx, slot) in channels.iter_mut().enumerate() {
        let key = format!("ch-{idx}");
        let ch = preset.channels.get(&key).cloned().unwrap_or_default();
        let a = &atomics.channels[idx];
        a.stream_gain
            .store(ch.stream_gain.clamp(0.0, 1.0), Ordering::Relaxed);
        a.monitor_gain
            .store(ch.monitor_gain.clamp(0.0, 1.0), Ordering::Relaxed);
        a.stream_mute.store(ch.stream_mute, Ordering::Relaxed);
        a.monitor_mute.store(ch.monitor_mute, Ordering::Relaxed);
        a.solo.store(ch.solo, Ordering::Relaxed);
        a.duck_enabled.store(ch.duck_enabled, Ordering::Relaxed);
        let duck_db = if ch.duck_amount_db.is_finite() {
            ch.duck_amount_db.clamp(-24.0, -3.0)
        } else {
            -10.0
        };
        a.duck_amount_db.store(duck_db, Ordering::Relaxed);
        a.store_eq(&ChannelEqParams {
            enabled: ch.eq_enabled,
            preamp_db: ch.eq_preamp_db,
            bands: ch.resolved_eq_bands(),
        });
        slot.linked = ch.linked;
    }
    atomics
        .master_monitor_gain
        .store(preset.master_monitor_gain.clamp(0.0, 1.0), Ordering::Relaxed);
    atomics
        .master_stream_gain
        .store(preset.master_stream_gain.clamp(0.0, 1.0), Ordering::Relaxed);
    atomics
        .master_monitor_mute
        .store(preset.master_monitor_mute, Ordering::Relaxed);
    atomics
        .master_stream_mute
        .store(preset.master_stream_mute, Ordering::Relaxed);
    atomics.mic_dsp.store(&preset.resolved_mic_dsp());
    atomics
        .master_limiter
        .store(preset.master_limiter, Ordering::Relaxed);
}

/// Top-level managed Tauri state coordinating the RT mixer and Windows WASAPI streams.
pub struct AudioEngineState {
    pub atomics: Arc<SharedEngineAtomics>,
    control: Mutex<ControlPlane>,
    mix_thread: Option<JoinHandle<()>>,
}

impl AudioEngineState {
    /// Initializes shared atomics, loads persisted config/profile, spawns the RT mixing thread,
    /// and best-effort attaches the physical mic, saved app routes, and Monitor/Stream outputs.
    #[must_use]
    pub fn new() -> Self {
        let config_path = default_config_path();
        let config = load_config(&config_path);

        let atomics = Arc::new(SharedEngineAtomics::default());
        let mut channels: Vec<ChannelAssignment> = config
            .channel_metas
            .iter()
            .map(|meta| {
                let id = format!("ch-{}", meta.index);
                let kind = if meta.index == 0 {
                    ChannelKind::Mic
                } else {
                    ChannelKind::App
                };
                let saved_app_name = if kind == ChannelKind::App && meta.enabled {
                    config.channel_app_names.get(&id).cloned()
                } else {
                    None
                };
                ChannelAssignment {
                    id,
                    kind,
                    label: meta.label.clone(),
                    enabled: if meta.index == 0 { true } else { meta.enabled },
                    linked: false,
                    auto_game: if kind == ChannelKind::App {
                        meta.auto_game.unwrap_or(meta.index == 1)
                    } else {
                        false
                    },
                    pid: None,
                    app_name: None,
                    saved_app_name,
                    device_id: None,
                    device_name: None,
                    capture: None,
                }
            })
            .collect();

        if let Some(preset) = config.profiles.get(&config.active_profile) {
            apply_profile_to_control_and_atomics(preset, &mut channels, &atomics);
        }
        atomics.running.store(true, Ordering::Release);

        let (cmd_tx, cmd_rx) = HeapRb::<RtCommand>::new(CMD_QUEUE_CAPACITY).split();
        let (retire_tx, retire_rx) = HeapRb::<RtRetired>::new(RETIRE_QUEUE_CAPACITY).split();

        let atomics_rt = Arc::clone(&atomics);
        let mix_thread = thread::Builder::new()
            .name("lunamix-rt-mixer".to_string())
            .spawn(move || {
                rt_mixing_loop(atomics_rt, cmd_rx, retire_tx);
            })
            .ok();

        let mut control = ControlPlane {
            channels,
            monitor_out: OutputSlot {
                device_id: None,
                device_name: "UNASSIGNED".to_string(),
                stream: None,
            },
            stream_out: OutputSlot {
                device_id: None,
                device_name: "UNASSIGNED (SELECT VIRTUAL CABLE)".to_string(),
                stream: None,
            },
            vst_manager: VstManager::new(),
            vst_slot_ids: std::array::from_fn(|_| Vec::new()),
            cmd_tx,
            retire_rx,
            config_path,
            config,
        };

        hydrate_initial_mic(&mut control);
        hydrate_initial_apps(&mut control);
        hydrate_initial_outputs(&mut control);
        hydrate_initial_vsts(&mut control);

        Self {
            atomics,
            control: Mutex::new(control),
            mix_thread,
        }
    }

    /// Returns a full immutable snapshot of enabled channels, master, DSP, and engine status.
    pub fn snapshot(&self) -> EngineSnapshotDto {
        let Ok(mut control) = self.control.lock() else {
            return self.fallback_snapshot();
        };
        control.drain_retired();

        let channels = control
            .channels
            .iter()
            .enumerate()
            .filter(|(_, ch)| ch.enabled)
            .map(|(idx, ch)| {
                let a = &self.atomics.channels[idx];
                let eq = a.load_eq();
                let vst_slots = control.vst_slot_ids[idx]
                    .iter()
                    .filter_map(|&slot_id| control.vst_manager.slot_snapshot(slot_id))
                    .collect();
                ChannelStateDto {
                    id: ch.id.clone(),
                    index: idx,
                    kind: ch.kind,
                    label: ch.label.clone(),
                    assigned_pid: ch.pid,
                    assigned_app_name: ch.app_name.clone(),
                    saved_app_name: ch.saved_app_name.clone(),
                    assigned_device_id: ch.device_id.clone(),
                    assigned_device_name: ch.device_name.clone(),
                    stream_gain: a.stream_gain.load(Ordering::Relaxed),
                    monitor_gain: a.monitor_gain.load(Ordering::Relaxed),
                    stream_mute: a.stream_mute.load(Ordering::Relaxed),
                    monitor_mute: a.monitor_mute.load(Ordering::Relaxed),
                    solo: a.solo.load(Ordering::Relaxed),
                    linked: ch.linked,
                    auto_game: ch.auto_game,
                    duck_enabled: a.duck_enabled.load(Ordering::Relaxed),
                    duck_amount_db: a.duck_amount_db.load(Ordering::Relaxed),
                    eq_enabled: eq.enabled,
                    eq_preamp_db: eq.preamp_db,
                    eq_bands: eq.bands,
                    vst_slots,
                }
            })
            .collect();

        let can_add_channel = control.channels.iter().any(|ch| !ch.enabled);
        let profiles = control.config.profiles.keys().cloned().collect();
        let mic_dsp = self.atomics.mic_dsp.load();

        EngineSnapshotDto {
            active_profile: control.config.active_profile.clone(),
            profiles,
            channels,
            master_monitor: MasterBusStateDto {
                bus: MixBus::Monitor,
                meter_index: MONITOR_MASTER_METER_IDX,
                gain: self.atomics.master_monitor_gain.load(Ordering::Relaxed),
                muted: self.atomics.master_monitor_mute.load(Ordering::Relaxed),
                device_id: control.monitor_out.device_id.clone(),
                device_name: control.monitor_out.device_name.clone(),
            },
            master_stream: MasterBusStateDto {
                bus: MixBus::Stream,
                meter_index: STREAM_MASTER_METER_IDX,
                gain: self.atomics.master_stream_gain.load(Ordering::Relaxed),
                muted: self.atomics.master_stream_mute.load(Ordering::Relaxed),
                device_id: control.stream_out.device_id.clone(),
                device_name: control.stream_out.device_name.clone(),
            },
            mic_hpf: mic_dsp.hpf_enabled,
            mic_gate: mic_dsp.gate_enabled,
            mic_dsp,
            master_limiter: self.atomics.master_limiter.load(Ordering::Relaxed),
            can_add_channel,
            auto_start: is_autostart_enabled(),
            vst_scan_paths: control.config.vst_scan_paths.clone(),
            custom_eq_presets: control
                .config
                .custom_eq_presets
                .iter()
                .map(CustomEqPresetDto::from)
                .collect(),
            status: EngineStatusDto {
                sample_rate: SAMPLE_RATE,
                block_frames: BLOCK_FRAMES,
                latency_ms: (BLOCK_FRAMES as f32 / SAMPLE_RATE as f32) * 1000.0,
                bit_depth: "32-BIT FLOAT",
                running: self.atomics.running.load(Ordering::Relaxed),
                xrun_count: self.atomics.xrun_count.load(Ordering::Relaxed),
            },
        }
    }

    fn fallback_snapshot(&self) -> EngineSnapshotDto {
        EngineSnapshotDto {
            active_profile: "STREAM".to_string(),
            profiles: vec!["STREAM".to_string(), "GAME".to_string(), "VOICE".to_string()],
            channels: Vec::new(),
            master_monitor: MasterBusStateDto {
                bus: MixBus::Monitor,
                meter_index: MONITOR_MASTER_METER_IDX,
                gain: UNITY_GAIN_NORM,
                muted: false,
                device_id: None,
                device_name: "UNAVAILABLE".to_string(),
            },
            master_stream: MasterBusStateDto {
                bus: MixBus::Stream,
                meter_index: STREAM_MASTER_METER_IDX,
                gain: UNITY_GAIN_NORM,
                muted: false,
                device_id: None,
                device_name: "UNAVAILABLE".to_string(),
            },
            mic_hpf: false,
            mic_gate: false,
            mic_dsp: MicDspParams::default(),
            master_limiter: true,
            can_add_channel: false,
            auto_start: is_autostart_enabled(),
            vst_scan_paths: Vec::new(),
            custom_eq_presets: Vec::new(),
            status: EngineStatusDto {
                sample_rate: SAMPLE_RATE,
                block_frames: BLOCK_FRAMES,
                latency_ms: 10.0,
                bit_depth: "32-BIT FLOAT",
                running: false,
                xrun_count: 0,
            },
        }
    }

    /// Enumerates active Windows audio sessions and auto-attaches any saved-but-unattached app rules.
    pub fn list_audio_sessions(&self) -> Result<Vec<AppSessionDto>, String> {
        let raw_sessions = enumerate_audio_sessions().map_err(|e| e.to_string())?;
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control.drain_retired();

        for slot in 0..control.channels.len() {
            if !control.channels[slot].enabled
                || control.channels[slot].kind != ChannelKind::App
                || control.channels[slot].pid.is_some()
            {
                continue;
            }
            let Some(saved_name) = control.channels[slot].saved_app_name.clone() else {
                continue;
            };
            if let Some(session) = raw_sessions.iter().find(|s| {
                s.process_name.eq_ignore_ascii_case(&saved_name)
                    && !control.channels.iter().any(|c| c.pid == Some(s.pid))
            }) {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                if let Ok(capture) = ProcessLoopbackCapture::start(session.pid, prod) {
                    if control
                        .send_rt(RtCommand::AttachCapture {
                            slot,
                            consumer: cons,
                        })
                        .is_ok()
                    {
                        control.channels[slot].pid = Some(session.pid);
                        control.channels[slot].app_name = Some(session.process_name.clone());
                        control.channels[slot].capture = Some(ActiveCapture::Process(capture));
                    }
                }
            }
        }

        let _ = reconcile_auto_game_slots(&mut control, &raw_sessions);

        Ok(raw_sessions
            .into_iter()
            .map(|s| {
                let assigned_channel_id = control
                    .channels
                    .iter()
                    .find(|c| c.enabled && c.pid == Some(s.pid))
                    .map(|c| c.id.clone());
                AppSessionDto {
                    pid: s.pid,
                    process_name: s.process_name,
                    display_name: s.display_name,
                    assigned_channel_id,
                    is_active: s.is_active,
                }
            })
            .collect())
    }

    /// Assigns a Windows PID to an enabled App channel strip (or detaches when `pid == 0`).
    pub fn assign_app_to_channel(
        &self,
        pid: u32,
        channel_id: &str,
    ) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;

        let resolved_name = if pid > 0 {
            enumerate_audio_sessions()
                .ok()
                .and_then(|list| {
                    list.into_iter()
                        .find(|s| s.pid == pid)
                        .map(|s| s.process_name)
                })
                .unwrap_or_else(|| format!("PID {pid}"))
        } else {
            String::new()
        };

        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if !control.channels[slot].enabled {
                return Err(format!("channel {channel_id} is disabled"));
            }
            if control.channels[slot].kind != ChannelKind::App {
                return Err(format!("channel {channel_id} is reserved for physical mic input"));
            }
            control.drain_retired();

            if pid > 0 {
                for idx in 0..control.channels.len() {
                    if idx != slot && control.channels[idx].pid == Some(pid) {
                        control.send_rt(RtCommand::DetachCapture { slot: idx })?;
                        let cleared_id = control.channels[idx].id.clone();
                        if let Some(mut cap) = control.channels[idx].capture.take() {
                            cap.stop();
                        }
                        control.channels[idx].pid = None;
                        control.channels[idx].app_name = None;
                        control.channels[idx].saved_app_name = None;
                        control.config.channel_app_names.remove(&cleared_id);
                    }
                }
            }

            control.send_rt(RtCommand::DetachCapture { slot })?;
            let target_id = control.channels[slot].id.clone();
            if let Some(mut cap) = control.channels[slot].capture.take() {
                cap.stop();
            }
            control.channels[slot].pid = None;
            control.channels[slot].app_name = None;
            control.channels[slot].auto_game = false;

            if pid > 0 {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                let capture = ProcessLoopbackCapture::start(pid, prod).map_err(|e| e.to_string())?;
                control.send_rt(RtCommand::AttachCapture {
                    slot,
                    consumer: cons,
                })?;
                control.channels[slot].capture = Some(ActiveCapture::Process(capture));
                control.channels[slot].pid = Some(pid);
                control.channels[slot].app_name = Some(resolved_name.clone());
                control.channels[slot].saved_app_name = Some(resolved_name.clone());
                control
                    .config
                    .channel_app_names
                    .insert(target_id, resolved_name);
            } else {
                control.channels[slot].saved_app_name = None;
                control.config.channel_app_names.remove(&target_id);
            }

            let _ = control.persist_config(&self.atomics);
        }

        Ok(self.snapshot())
    }

    /// Assigns a physical WASAPI input microphone to `channel_id` (or detaches when `None`).
    pub fn assign_mic_to_channel(
        &self,
        channel_id: &str,
        device_id: Option<String>,
    ) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;

        let input_devices = enumerate_input_devices().unwrap_or_default();
        let resolved_name = device_id.as_deref().map(|id| {
            input_devices
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "MICROPHONE".to_string())
        });

        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if control.channels[slot].kind != ChannelKind::Mic {
                return Err(format!("channel {channel_id} does not accept microphone input"));
            }
            control.drain_retired();

            control.send_rt(RtCommand::DetachCapture { slot })?;
            if let Some(mut cap) = control.channels[slot].capture.take() {
                cap.stop();
            }
            control.channels[slot].device_id = None;
            control.channels[slot].device_name = None;

            if let Some(ref id) = device_id {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                let stream = MicCaptureStream::start(Some(id), prod).map_err(|e| e.to_string())?;
                let actual_id = stream.device_id().to_string();
                control.send_rt(RtCommand::AttachCapture {
                    slot,
                    consumer: cons,
                })?;
                control.channels[slot].capture = Some(ActiveCapture::Mic(stream));
                control.channels[slot].device_id = Some(actual_id.clone());
                control.channels[slot].device_name = resolved_name;
                control.config.mic_device_id = Some(actual_id);
            } else {
                control.config.mic_device_id = None;
            }

            let _ = control.persist_config(&self.atomics);
        }

        Ok(self.snapshot())
    }

    /// Switches active mixing profile, persisting the outgoing profile's fader/mute/DSP state first.
    pub fn select_profile(&self, profile_name: &str) -> Result<EngineSnapshotDto, String> {
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if !control.config.profiles.contains_key(profile_name) {
                return Err(format!("unknown profile: {profile_name}"));
            }

            control.capture_atomics_into_active_profile(&self.atomics);
            control.config.active_profile = profile_name.to_string();
            if let Some(target_preset) = control.config.profiles.get(profile_name).cloned() {
                apply_profile_to_control_and_atomics(
                    &target_preset,
                    &mut control.channels,
                    &self.atomics,
                );
            }
            let _ = save_config(&control.config_path, &control.config);
        }

        Ok(self.snapshot())
    }

    /// Reconciles MIC, MONITOR, and STREAM streams after a Windows audio endpoint hotplug event.
    pub fn handle_hotplug_event(&self) -> bool {
        let input_devices = enumerate_input_devices().unwrap_or_default();
        let output_devices = enumerate_output_devices().unwrap_or_default();

        let Ok(mut control) = self.control.lock() else {
            return false;
        };
        control.drain_retired();
        let mut changed = false;

        let mic_dead = match control.channels[0].capture.as_ref() {
            Some(cap) => !cap.is_running(),
            None => control.config.mic_device_id.is_some() || !input_devices.is_empty(),
        };
        if mic_dead {
            if let Some(mut old) = control.channels[0].capture.take() {
                old.stop();
                let _ = control.send_rt(RtCommand::DetachCapture { slot: 0 });
                control.channels[0].device_id = None;
                control.channels[0].device_name = None;
                changed = true;
            }
            let target_id = control
                .config
                .mic_device_id
                .as_deref()
                .filter(|id| input_devices.iter().any(|d| d.id == *id))
                .map(ToOwned::to_owned)
                .or_else(|| {
                    if control.config.mic_device_id.is_none() {
                        input_devices.first().map(|d| d.id.clone())
                    } else {
                        None
                    }
                });

            if let Some(ref id) = target_id {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                if let Ok(stream) = MicCaptureStream::start(Some(id), prod) {
                    let actual_id = stream.device_id().to_string();
                    if control
                        .send_rt(RtCommand::AttachCapture {
                            slot: 0,
                            consumer: cons,
                        })
                        .is_ok()
                    {
                        let name = input_devices
                            .iter()
                            .find(|d| d.id == actual_id)
                            .map(|d| d.name.clone())
                            .unwrap_or_else(|| "MICROPHONE".to_string());
                        control.channels[0].capture = Some(ActiveCapture::Mic(stream));
                        control.channels[0].device_id = Some(actual_id);
                        control.channels[0].device_name = Some(name);
                        changed = true;
                    }
                }
            }
        }

        let mon_dead = match control.monitor_out.stream.as_ref() {
            Some(s) => !s.is_running(),
            None => !output_devices.is_empty(),
        };
        if mon_dead {
            if let Some(mut old) = control.monitor_out.stream.take() {
                old.stop();
                let _ = control.send_rt(RtCommand::DetachOutput {
                    bus: MixBus::Monitor,
                });
                control.monitor_out.device_id = None;
                control.monitor_out.device_name = "UNASSIGNED".to_string();
                changed = true;
            }
            let target = control
                .config
                .monitor_device_id
                .as_deref()
                .and_then(|id| output_devices.iter().find(|d| d.id == id))
                .or_else(|| output_devices.iter().find(|d| d.is_default))
                .or_else(|| output_devices.first());

            if let Some(dev) = target {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                if let Ok(stream) = WasapiOutputStream::start(Some(&dev.id), cons) {
                    if control
                        .send_rt(RtCommand::AttachOutput {
                            bus: MixBus::Monitor,
                            producer: prod,
                        })
                        .is_ok()
                    {
                        control.monitor_out.device_id = Some(dev.id.clone());
                        control.monitor_out.device_name = dev.name.clone();
                        control.monitor_out.stream = Some(stream);
                        changed = true;
                    }
                }
            }
        }

        let str_dead = match control.stream_out.stream.as_ref() {
            Some(s) => !s.is_running(),
            None => control.config.stream_device_id.is_some(),
        };
        if str_dead {
            if let Some(mut old) = control.stream_out.stream.take() {
                old.stop();
                let _ = control.send_rt(RtCommand::DetachOutput {
                    bus: MixBus::Stream,
                });
                control.stream_out.device_id = None;
                control.stream_out.device_name = "UNASSIGNED (SELECT VIRTUAL CABLE)".to_string();
                changed = true;
            }
            if let Some(saved_id) = control.config.stream_device_id.clone() {
                if let Some(dev) = output_devices.iter().find(|d| d.id == saved_id) {
                    let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                    if let Ok(stream) = WasapiOutputStream::start(Some(&dev.id), cons) {
                        if control
                            .send_rt(RtCommand::AttachOutput {
                                bus: MixBus::Stream,
                                producer: prod,
                            })
                            .is_ok()
                        {
                            control.stream_out.device_id = Some(dev.id.clone());
                            control.stream_out.device_name = dev.name.clone();
                            control.stream_out.stream = Some(stream);
                            changed = true;
                        }
                    }
                }
            }
        }

        changed
    }

    /// Cleans up exited target processes and auto-attaches newly launched saved apps.
    pub fn reconcile_app_sessions(&self) -> bool {
        let mut changed = false;
        let mut needs_session_scan = false;

        {
            let Ok(mut control) = self.control.lock() else {
                return false;
            };
            control.drain_retired();

            for slot in 0..control.channels.len() {
                if !control.channels[slot].enabled
                    || control.channels[slot].kind != ChannelKind::App
                {
                    continue;
                }
                if let Some(pid) = control.channels[slot].pid {
                    let cap_running = control.channels[slot]
                        .capture
                        .as_ref()
                        .is_some_and(ActiveCapture::is_running);
                    if !is_process_alive(pid) || !cap_running {
                        let _ = control.send_rt(RtCommand::DetachCapture { slot });
                        if let Some(mut old) = control.channels[slot].capture.take() {
                            old.stop();
                        }
                        control.channels[slot].pid = None;
                        control.channels[slot].app_name = None;
                        changed = true;
                    }
                }
                if (control.channels[slot].pid.is_none()
                    && control.channels[slot].saved_app_name.is_some())
                    || (control.channels[slot].auto_game && control.channels[slot].pid.is_none())
                    || (control.channels[slot].auto_game
                        && control.channels[slot].pid.is_some()
                        && foreground_window_pid().is_some_and(|fg| {
                            Some(fg) != control.channels[slot].pid && !is_known_non_game_pid(fg)
                        }))
                {
                    needs_session_scan = true;
                }
            }
        }

        if !needs_session_scan {
            return changed;
        }

        let Ok(sessions) = enumerate_audio_sessions() else {
            return changed;
        };

        let Ok(mut control) = self.control.lock() else {
            return changed;
        };
        control.drain_retired();

        for slot in 0..control.channels.len() {
            if !control.channels[slot].enabled
                || control.channels[slot].kind != ChannelKind::App
                || control.channels[slot].pid.is_some()
            {
                continue;
            }
            let Some(saved_name) = control.channels[slot].saved_app_name.clone() else {
                continue;
            };
            if let Some(session) = sessions.iter().find(|s| {
                s.process_name.eq_ignore_ascii_case(&saved_name)
                    && !control.channels.iter().any(|c| c.pid == Some(s.pid))
            }) {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                if let Ok(capture) = ProcessLoopbackCapture::start(session.pid, prod) {
                    if control
                        .send_rt(RtCommand::AttachCapture {
                            slot,
                            consumer: cons,
                        })
                        .is_ok()
                    {
                        control.channels[slot].pid = Some(session.pid);
                        control.channels[slot].app_name = Some(session.process_name.clone());
                        control.channels[slot].capture = Some(ActiveCapture::Process(capture));
                        changed = true;
                    }
                }
            }
        }

        if reconcile_auto_game_slots(&mut control, &sessions) {
            changed = true;
        }

        changed
    }

    /// Enables or disables automatic active-game detection on an App channel strip.
    pub fn set_channel_auto_game(
        &self,
        channel_id: &str,
        enabled: bool,
    ) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        let scanned_sessions = if enabled {
            enumerate_audio_sessions().ok()
        } else {
            None
        };

        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if !control.channels[slot].enabled {
                return Err(format!("channel {channel_id} is disabled"));
            }
            if control.channels[slot].kind != ChannelKind::App {
                return Err(format!(
                    "channel {channel_id} is reserved for physical mic input"
                ));
            }
            control.drain_retired();

            let was_auto = control.channels[slot].auto_game;
            control.channels[slot].auto_game = enabled;
            if enabled {
                let target_id = control.channels[slot].id.clone();
                control.channels[slot].saved_app_name = None;
                control.config.channel_app_names.remove(&target_id);
                if !was_auto && control.channels[slot].pid.is_some() {
                    let _ = control.send_rt(RtCommand::DetachCapture { slot });
                    if let Some(mut cap) = control.channels[slot].capture.take() {
                        cap.stop();
                    }
                    control.channels[slot].pid = None;
                    control.channels[slot].app_name = None;
                }
                if let Some(ref sessions) = scanned_sessions {
                    let _ = reconcile_auto_game_slots(&mut control, sessions);
                }
            }

            let _ = control.persist_config(&self.atomics);
        }

        Ok(self.snapshot())
    }

    /// Saves current atomic fader/mute/solo/DSP parameters to the active profile on disk.
    pub fn save_current_profile(&self) -> Result<(), String> {
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control.persist_config(&self.atomics)
    }

    /// Saves or overwrites a shared custom 10-band EQ preset on disk.
    pub fn save_custom_eq_preset(
        &self,
        name: &str,
        eq: ChannelEqParams,
    ) -> Result<EngineSnapshotDto, String> {
        let clean_name =
            sanitize_eq_preset_name(name).ok_or_else(|| "preset name cannot be empty".to_string())?;
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if let Some(existing) = control
                .config
                .custom_eq_presets
                .iter_mut()
                .find(|p| p.name == clean_name)
            {
                let id = existing.id.clone();
                *existing = SavedEqPreset::from_params(id, clean_name, &eq);
            } else {
                if control.config.custom_eq_presets.len() >= MAX_CUSTOM_EQ_PRESETS {
                    return Err(format!(
                        "maximum {MAX_CUSTOM_EQ_PRESETS} custom EQ presets reached"
                    ));
                }
                let id = {
                    let existing_ids: Vec<&str> = control
                        .config
                        .custom_eq_presets
                        .iter()
                        .map(|p| p.id.as_str())
                        .collect();
                    make_unique_eq_preset_id(&clean_name, &existing_ids)
                };
                control
                    .config
                    .custom_eq_presets
                    .push(SavedEqPreset::from_params(id, clean_name, &eq));
            }
            control.persist_config(&self.atomics)?;
        }
        Ok(self.snapshot())
    }

    /// Deletes a shared custom 10-band EQ preset by ID and persists the updated config.
    pub fn delete_custom_eq_preset(&self, preset_id: &str) -> Result<EngineSnapshotDto, String> {
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            let before = control.config.custom_eq_presets.len();
            control
                .config
                .custom_eq_presets
                .retain(|p| p.id != preset_id);
            if control.config.custom_eq_presets.len() == before {
                return Err(format!("custom EQ preset {preset_id} not found"));
            }
            control.persist_config(&self.atomics)?;
        }
        Ok(self.snapshot())
    }

    /// Updates channel 0 (MIC) legacy HPF and Noise Gate DSP toggles atomically and persists.
    pub fn set_mic_dsp(&self, hpf_enabled: bool, gate_enabled: bool) -> Result<(), String> {
        self.atomics
            .mic_dsp
            .hpf_enabled
            .store(hpf_enabled, Ordering::Relaxed);
        self.atomics
            .mic_dsp
            .gate_enabled
            .store(gate_enabled, Ordering::Relaxed);
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control.persist_config(&self.atomics)
    }

    /// Updates the complete channel 0 (MIC) Streaming Voice FX chain parameters atomically.
    pub fn set_mic_voice_fx(&self, dsp: MicDspParams) {
        self.atomics.mic_dsp.store(&dsp);
    }

    /// Enables or disables live Voice FX GR & RNNoise VAD telemetry streaming.
    pub fn set_mic_fx_inspect(&self, enabled: bool) {
        self.atomics.mic_fx_inspect.store(enabled, Ordering::Relaxed);
    }

    /// Updates per-channel sidechain voice ducking settings atomically and persists.
    pub fn set_channel_ducking(
        &self,
        channel_id: &str,
        enabled: bool,
        amount_db: f32,
    ) -> Result<(), String> {
        let slot = parse_channel_index(channel_id)?;
        let clamped_db = if amount_db.is_finite() {
            amount_db.clamp(-24.0, -3.0)
        } else {
            -10.0
        };
        let a = &self.atomics.channels[slot];
        a.duck_enabled.store(enabled, Ordering::Relaxed);
        a.duck_amount_db.store(clamped_db, Ordering::Relaxed);
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control.persist_config(&self.atomics)
    }

    /// Returns user-configured custom VST scan folders.
    pub fn get_vst_scan_paths(&self) -> Result<Vec<String>, String> {
        let control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        Ok(control.config.vst_scan_paths.clone())
    }

    /// Adds a custom VST scan folder (`None` opens a native Windows folder picker) and persists.
    pub fn add_vst_scan_path(&self, path: Option<String>) -> Result<Vec<String>, String> {
        let picked = match path {
            Some(p) => p,
            None => pick_vst_folder_dialog().unwrap_or_default(),
        };
        let trimmed = picked.trim().to_string();
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        if trimmed.is_empty() {
            return Ok(control.config.vst_scan_paths.clone());
        }
        if !std::path::Path::new(&trimmed).is_dir() {
            return Err(format!("folder not found: {trimmed}"));
        }
        if !control
            .config
            .vst_scan_paths
            .iter()
            .any(|p| p.eq_ignore_ascii_case(&trimmed))
        {
            control.config.vst_scan_paths.push(trimmed);
            control.persist_config(&self.atomics)?;
        }
        Ok(control.config.vst_scan_paths.clone())
    }

    /// Removes a user-configured custom VST scan folder and persists.
    pub fn remove_vst_scan_path(&self, path: &str) -> Result<Vec<String>, String> {
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control
            .config
            .vst_scan_paths
            .retain(|p| !p.eq_ignore_ascii_case(path));
        control.persist_config(&self.atomics)?;
        Ok(control.config.vst_scan_paths.clone())
    }

    /// Safely scans standard Windows + custom VST2/VST3 folders without loading any DLLs.
    pub fn scan_vst_plugins(&self) -> Result<Vec<DiscoveredVstPlugin>, String> {
        let custom_paths = self.get_vst_scan_paths()?;
        Ok(scan_vst_plugins_in_paths(&custom_paths))
    }

    /// Loads a `.vst3` or `.dll` VST2 plugin into the next available insert slot on `channel_id`.
    pub fn load_vst_plugin(&self, channel_id: &str, path: &str) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if !control.channels[slot].enabled {
                return Err(format!("channel {channel_id} is disabled"));
            }
            if control.vst_slot_ids[slot].len() >= MAX_VST_SLOTS_PER_CHANNEL {
                return Err(format!(
                    "maximum of {MAX_VST_SLOTS_PER_CHANNEL} VST plugins per channel reached"
                ));
            }
            control.drain_retired();

            let loaded = control
                .vst_manager
                .load_plugin(path, false, &[], None)
                .map_err(|e| e.to_string())?;
            let vst_index = control.vst_slot_ids[slot].len();
            if let Err(RtCommand::AttachVst {
                slot_id, plugin, ..
            }) = control.send_rt_or_return(RtCommand::AttachVst {
                slot,
                vst_index,
                slot_id: loaded.slot_id,
                plugin: loaded.runner,
            }) {
                control.vst_manager.retire_runner(slot_id, plugin);
                return Err("real-time command queue is full".to_string());
            }
            control.vst_slot_ids[slot].push(loaded.slot_id);
            let _ = control.persist_config(&self.atomics);
        }
        Ok(self.snapshot())
    }

    /// Opens a native `.vst3`/`.dll` picker and loads the chosen plugin onto `channel_id`.
    pub fn pick_and_load_vst_plugin(
        &self,
        channel_id: &str,
    ) -> Result<Option<EngineSnapshotDto>, String> {
        let Some(path) = pick_vst_file_dialog() else {
            return Ok(None);
        };
        self.load_vst_plugin(channel_id, &path).map(Some)
    }

    /// Detaches and cleanly retires a VST insert slot from `channel_id`.
    pub fn remove_vst_plugin(
        &self,
        channel_id: &str,
        slot_id: u64,
    ) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            let Some(vst_index) = control.vst_slot_ids[slot].iter().position(|&id| id == slot_id)
            else {
                return Err("VST slot not found on channel".to_string());
            };
            control.send_rt(RtCommand::DetachVst { slot, vst_index })?;
            control.vst_slot_ids[slot].remove(vst_index);
            control.drain_retired();
            let _ = control.persist_config(&self.atomics);
        }
        Ok(self.snapshot())
    }

    /// Moves a VST insert slot up (`direction < 0`) or down (`direction > 0`) in the channel chain.
    pub fn move_vst_plugin(
        &self,
        channel_id: &str,
        slot_id: u64,
        direction: i32,
    ) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            let len = control.vst_slot_ids[slot].len();
            let Some(from_index) = control.vst_slot_ids[slot].iter().position(|&id| id == slot_id)
            else {
                return Err("VST slot not found on channel".to_string());
            };
            let to_index = if direction < 0 {
                from_index.saturating_sub(1)
            } else {
                (from_index + 1).min(len.saturating_sub(1))
            };
            if from_index != to_index {
                control.send_rt(RtCommand::MoveVst {
                    slot,
                    from_index,
                    to_index,
                })?;
                let moved = control.vst_slot_ids[slot].remove(from_index);
                control.vst_slot_ids[slot].insert(to_index, moved);
                let _ = control.persist_config(&self.atomics);
            }
        }
        Ok(self.snapshot())
    }

    /// Updates bypass state for an active VST insert slot.
    pub fn set_vst_bypass(
        &self,
        channel_id: &str,
        slot_id: u64,
        bypassed: bool,
    ) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if !control.vst_slot_ids[slot].contains(&slot_id) {
                return Err("VST slot not found on channel".to_string());
            }
            control
                .vst_manager
                .set_bypass(slot_id, bypassed)
                .map_err(|e| e.to_string())?;
            let _ = control.persist_config(&self.atomics);
        }
        Ok(self.snapshot())
    }

    /// Sends a normalized VST parameter change lock-free and returns the formatted display string.
    pub fn set_vst_parameter(
        &self,
        channel_id: &str,
        slot_id: u64,
        param_id: u32,
        value: f32,
    ) -> Result<String, String> {
        let slot = parse_channel_index(channel_id)?;
        let control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        if !control.vst_slot_ids[slot].contains(&slot_id) {
            return Err("VST slot not found on channel".to_string());
        }
        control
            .vst_manager
            .set_parameter(slot_id, param_id, value)
            .map_err(|e| e.to_string())
    }

    /// Opens native Win32 editor GUI window for VST2 slot.
    pub fn open_vst_editor(&self, slot_id: u64) -> Result<(), String> {
        let control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control
            .vst_manager
            .open_editor(slot_id)
            .map_err(|e| e.to_string())
    }

    /// Closes native Win32 editor GUI window for VST2 slot.
    pub fn close_vst_editor(&self, slot_id: u64) -> Result<(), String> {
        let control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control
            .vst_manager
            .close_editor(slot_id)
            .map_err(|e| e.to_string())
    }

    /// Updates master bus soft limiter toggle atomically and persists.
    pub fn set_master_limiter(&self, enabled: bool) -> Result<(), String> {
        self.atomics.master_limiter.store(enabled, Ordering::Relaxed);
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control.persist_config(&self.atomics)
    }

    /// Updates a channel's STR+MON fader link state and persists.
    pub fn set_channel_link(&self, channel_id: &str, linked: bool) -> Result<(), String> {
        let slot = parse_channel_index(channel_id)?;
        let mut control = self
            .control
            .lock()
            .map_err(|_| "control plane lock poisoned".to_string())?;
        control.channels[slot].linked = linked;
        control.persist_config(&self.atomics)
    }

    /// Enables the first available disabled channel strip (up to `MAX_CHANNELS = 8`).
    pub fn add_channel(&self, label: Option<String>) -> Result<EngineSnapshotDto, String> {
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            let slot = control
                .channels
                .iter()
                .position(|ch| !ch.enabled)
                .ok_or_else(|| "maximum of 8 channels reached".to_string())?;

            if let Some(custom) = label {
                let clean: String = custom.trim().chars().take(12).collect::<String>().to_uppercase();
                if !clean.is_empty() {
                    control.channels[slot].label = clean;
                }
            }
            control.channels[slot].enabled = true;
            control.channels[slot].linked = false;

            let a = &self.atomics.channels[slot];
            a.stream_gain.store(UNITY_GAIN_NORM, Ordering::Relaxed);
            a.monitor_gain.store(UNITY_GAIN_NORM, Ordering::Relaxed);
            a.stream_mute.store(false, Ordering::Relaxed);
            a.monitor_mute.store(false, Ordering::Relaxed);
            a.solo.store(false, Ordering::Relaxed);
            a.duck_enabled.store(false, Ordering::Relaxed);
            a.duck_amount_db.store(-10.0, Ordering::Relaxed);
            a.store_eq(&ChannelEqParams::default());

            let _ = control.persist_config(&self.atomics);
        }
        Ok(self.snapshot())
    }

    /// Disables a removable App channel strip (cannot remove MIC or reduce below 2 channels).
    pub fn remove_channel(&self, channel_id: &str) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            if slot == 0 || control.channels[slot].kind == ChannelKind::Mic {
                return Err("cannot remove primary MIC channel".to_string());
            }
            let enabled_count = control.channels.iter().filter(|ch| ch.enabled).count();
            if enabled_count <= 2 {
                return Err("minimum of 2 active channels required".to_string());
            }
            control.drain_retired();

            control.send_rt(RtCommand::DetachCapture { slot })?;
            if let Some(mut cap) = control.channels[slot].capture.take() {
                cap.stop();
            }
            let ch_id = control.channels[slot].id.clone();
            for vst_index in (0..control.vst_slot_ids[slot].len()).rev() {
                let _ = control.send_rt(RtCommand::DetachVst { slot, vst_index });
            }
            control.vst_slot_ids[slot].clear();
            control.drain_retired();
            control.channels[slot].enabled = false;
            control.channels[slot].auto_game = false;
            control.channels[slot].pid = None;
            control.channels[slot].app_name = None;
            control.channels[slot].saved_app_name = None;
            control.config.channel_app_names.remove(&ch_id);

            let _ = control.persist_config(&self.atomics);
        }
        Ok(self.snapshot())
    }

    /// Renames a channel strip label (uppercase, max 12 characters) and persists.
    pub fn rename_channel(&self, channel_id: &str, label: &str) -> Result<EngineSnapshotDto, String> {
        let slot = parse_channel_index(channel_id)?;
        let clean: String = label.trim().chars().take(12).collect::<String>().to_uppercase();
        if clean.is_empty() {
            return Err("channel label cannot be empty".to_string());
        }
        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            control.channels[slot].label = clean;
            let _ = control.persist_config(&self.atomics);
        }
        Ok(self.snapshot())
    }

    /// Updates a channel's normalized fader gain atomically (`0.0..=1.0`).
    pub fn set_channel_gain(
        &self,
        channel_id: &str,
        bus: MixBus,
        normalized_value: f32,
    ) -> Result<(), String> {
        let slot = parse_channel_index(channel_id)?;
        let clamped = if normalized_value.is_finite() {
            normalized_value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let target = &self.atomics.channels[slot];
        match bus {
            MixBus::Monitor => target.monitor_gain.store(clamped, Ordering::Relaxed),
            MixBus::Stream => target.stream_gain.store(clamped, Ordering::Relaxed),
        }
        Ok(())
    }

    /// Updates a channel's per-bus mute flag atomically and persists active profile.
    pub fn set_channel_mute(
        &self,
        channel_id: &str,
        bus: MixBus,
        muted: bool,
    ) -> Result<(), String> {
        let slot = parse_channel_index(channel_id)?;
        let target = &self.atomics.channels[slot];
        match bus {
            MixBus::Monitor => target.monitor_mute.store(muted, Ordering::Relaxed),
            MixBus::Stream => target.stream_mute.store(muted, Ordering::Relaxed),
        }
        if let Ok(mut control) = self.control.lock() {
            let _ = control.persist_config(&self.atomics);
        }
        Ok(())
    }

    /// Updates a channel's Monitor-only PFL solo flag atomically and persists active profile.
    pub fn set_channel_solo(&self, channel_id: &str, solo: bool) -> Result<(), String> {
        let slot = parse_channel_index(channel_id)?;
        self.atomics.channels[slot]
            .solo
            .store(solo, Ordering::Relaxed);
        if let Ok(mut control) = self.control.lock() {
            let _ = control.persist_config(&self.atomics);
        }
        Ok(())
    }

    /// Updates a channel's full 10-band parametric EQ parameters atomically.
    pub fn set_channel_eq(&self, channel_id: &str, eq: ChannelEqParams) -> Result<(), String> {
        let slot = parse_channel_index(channel_id)?;
        self.atomics.channels[slot].store_eq(&eq);
        Ok(())
    }

    /// Selects a channel for live post-DSP 32-bin FFT spectrum inspection (`None` disables analysis).
    pub fn set_eq_inspect_channel(&self, channel_id: Option<&str>) -> Result<(), String> {
        let slot = match channel_id {
            Some(id) => parse_channel_index(id)? as isize,
            None => -1,
        };
        self.atomics.eq_inspect_slot.store(slot, Ordering::Relaxed);
        if slot < 0 {
            for bin in &self.atomics.eq_spectrum {
                bin.store(0.0, Ordering::Relaxed);
            }
        }
        Ok(())
    }

    /// Updates a master bus gain atomically (`0.0..=1.0`).
    pub fn set_master_gain(&self, bus: MixBus, normalized_value: f32) {
        let clamped = if normalized_value.is_finite() {
            normalized_value.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match bus {
            MixBus::Monitor => self
                .atomics
                .master_monitor_gain
                .store(clamped, Ordering::Relaxed),
            MixBus::Stream => self
                .atomics
                .master_stream_gain
                .store(clamped, Ordering::Relaxed),
        }
    }

    /// Updates a master bus mute flag atomically and persists active profile.
    pub fn set_master_mute(&self, bus: MixBus, muted: bool) {
        match bus {
            MixBus::Monitor => self
                .atomics
                .master_monitor_mute
                .store(muted, Ordering::Relaxed),
            MixBus::Stream => self
                .atomics
                .master_stream_mute
                .store(muted, Ordering::Relaxed),
        }
        if let Ok(mut control) = self.control.lock() {
            let _ = control.persist_config(&self.atomics);
        }
    }

    /// Routes Monitor or Stream master output to a specific render endpoint (or detaches when `None`).
    pub fn set_output_device(
        &self,
        bus: MixBus,
        device_id: Option<String>,
    ) -> Result<EngineSnapshotDto, String> {
        let resolved_name = match device_id.as_deref() {
            Some(id) => enumerate_output_devices()
                .ok()
                .and_then(|devs| devs.into_iter().find(|d| d.id == id).map(|d| d.name))
                .unwrap_or_else(|| "CUSTOM DEVICE".to_string()),
            None => match bus {
                MixBus::Monitor => "UNASSIGNED".to_string(),
                MixBus::Stream => "UNASSIGNED (SELECT VIRTUAL CABLE)".to_string(),
            },
        };

        {
            let mut control = self
                .control
                .lock()
                .map_err(|_| "control plane lock poisoned".to_string())?;
            control.drain_retired();

            control.send_rt(RtCommand::DetachOutput { bus })?;
            match bus {
                MixBus::Monitor => {
                    control.monitor_out.stream = None;
                    control.monitor_out.device_id = None;
                    control.monitor_out.device_name = resolved_name.clone();
                    control.config.monitor_device_id = None;
                }
                MixBus::Stream => {
                    control.stream_out.stream = None;
                    control.stream_out.device_id = None;
                    control.stream_out.device_name = resolved_name.clone();
                    control.config.stream_device_id = None;
                }
            }

            if let Some(ref id) = device_id {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                let stream = WasapiOutputStream::start(Some(id), cons).map_err(|e| e.to_string())?;
                control.send_rt(RtCommand::AttachOutput {
                    bus,
                    producer: prod,
                })?;

                match bus {
                    MixBus::Monitor => {
                        control.monitor_out.device_id = Some(id.clone());
                        control.monitor_out.device_name = resolved_name;
                        control.monitor_out.stream = Some(stream);
                        control.config.monitor_device_id = Some(id.clone());
                    }
                    MixBus::Stream => {
                        control.stream_out.device_id = Some(id.clone());
                        control.stream_out.device_name = resolved_name;
                        control.stream_out.stream = Some(stream);
                        control.config.stream_device_id = Some(id.clone());
                    }
                }
            }

            let _ = control.persist_config(&self.atomics);
        }

        Ok(self.snapshot())
    }
}

fn hydrate_initial_mic(control: &mut ControlPlane) {
    let input_devices = enumerate_input_devices().unwrap_or_default();
    let saved_id = control.config.mic_device_id.clone();

    let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
    let stream_opt = saved_id
        .as_deref()
        .and_then(|id| MicCaptureStream::start(Some(id), prod).ok())
        .or_else(|| {
            let (prod_fb, cons_fb) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
            let stream = MicCaptureStream::start(None, prod_fb).ok()?;
            let actual_id = stream.device_id().to_string();
            if control
                .send_rt(RtCommand::AttachCapture {
                    slot: 0,
                    consumer: cons_fb,
                })
                .is_ok()
            {
                let name = input_devices
                    .iter()
                    .find(|d| d.id == actual_id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| "DEFAULT MICROPHONE".to_string());
                control.channels[0].device_id = Some(actual_id);
                control.channels[0].device_name = Some(name);
                control.channels[0].capture = Some(ActiveCapture::Mic(stream));
            }
            None
        });

    if let Some(stream) = stream_opt {
        let actual_id = stream.device_id().to_string();
        if control
            .send_rt(RtCommand::AttachCapture {
                slot: 0,
                consumer: cons,
            })
            .is_ok()
        {
            let name = input_devices
                .iter()
                .find(|d| d.id == actual_id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "MICROPHONE".to_string());
            control.channels[0].device_id = Some(actual_id);
            control.channels[0].device_name = Some(name);
            control.channels[0].capture = Some(ActiveCapture::Mic(stream));
        }
    }
}

fn hydrate_initial_apps(control: &mut ControlPlane) {
    let Ok(sessions) = enumerate_audio_sessions() else {
        return;
    };

    for slot in 0..control.channels.len() {
        if !control.channels[slot].enabled || control.channels[slot].kind != ChannelKind::App {
            continue;
        }
        let Some(saved_name) = control.channels[slot].saved_app_name.clone() else {
            continue;
        };
        if let Some(session) = sessions.iter().find(|s| {
            s.process_name.eq_ignore_ascii_case(&saved_name)
                && !control.channels.iter().any(|c| c.pid == Some(s.pid))
        }) {
            let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
            if let Ok(capture) = ProcessLoopbackCapture::start(session.pid, prod) {
                if control
                    .send_rt(RtCommand::AttachCapture {
                        slot,
                        consumer: cons,
                    })
                    .is_ok()
                {
                    control.channels[slot].pid = Some(session.pid);
                    control.channels[slot].app_name = Some(session.process_name.clone());
                    control.channels[slot].capture = Some(ActiveCapture::Process(capture));
                }
            }
        }
    }

    let _ = reconcile_auto_game_slots(control, &sessions);
}

fn reconcile_auto_game_slots(control: &mut ControlPlane, sessions: &[AudioSessionInfo]) -> bool {
    let mut changed = false;
    let fg_pid = foreground_window_pid();

    for slot in 0..control.channels.len() {
        if !control.channels[slot].enabled
            || control.channels[slot].kind != ChannelKind::App
            || !control.channels[slot].auto_game
        {
            continue;
        }

        let mut excluded_pids = HashSet::new();
        let mut excluded_names = HashSet::new();
        for (other_idx, other) in control.channels.iter().enumerate() {
            if other_idx == slot {
                continue;
            }
            if let Some(pid) = other.pid {
                excluded_pids.insert(pid);
            }
            if other.enabled {
                if let Some(ref name) = other.saved_app_name {
                    excluded_names.insert(name.to_ascii_lowercase());
                }
            }
        }

        if control.channels[slot].pid.is_none() {
            if let Some(target) =
                detect_best_game_session(sessions, &excluded_pids, &excluded_names)
            {
                let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                if let Ok(capture) = ProcessLoopbackCapture::start(target.pid, prod) {
                    if control
                        .send_rt(RtCommand::AttachCapture {
                            slot,
                            consumer: cons,
                        })
                        .is_ok()
                    {
                        control.channels[slot].pid = Some(target.pid);
                        control.channels[slot].app_name = Some(target.process_name.clone());
                        control.channels[slot].capture = Some(ActiveCapture::Process(capture));
                        changed = true;
                    }
                }
            }
        } else if let (Some(cur_pid), Some(fg)) = (control.channels[slot].pid, fg_pid) {
            if fg != cur_pid && !excluded_pids.contains(&fg) && !is_known_non_game_pid(fg) {
                if let Some(fg_session) = sessions.iter().find(|s| s.pid == fg && s.is_active) {
                    let single = [fg_session.clone()];
                    if let Some(target) =
                        detect_best_game_session(&single, &excluded_pids, &excluded_names)
                    {
                        let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
                        if let Ok(capture) = ProcessLoopbackCapture::start(target.pid, prod) {
                            let _ = control.send_rt(RtCommand::DetachCapture { slot });
                            if let Some(mut old) = control.channels[slot].capture.take() {
                                old.stop();
                            }
                            if control
                                .send_rt(RtCommand::AttachCapture {
                                    slot,
                                    consumer: cons,
                                })
                                .is_ok()
                            {
                                control.channels[slot].pid = Some(target.pid);
                                control.channels[slot].app_name =
                                    Some(target.process_name.clone());
                                control.channels[slot].capture =
                                    Some(ActiveCapture::Process(capture));
                                changed = true;
                            } else {
                                control.channels[slot].pid = None;
                                control.channels[slot].app_name = None;
                            }
                        }
                    }
                }
            }
        }
    }

    changed
}

fn hydrate_initial_outputs(control: &mut ControlPlane) {
    let Ok(devices) = enumerate_output_devices() else {
        return;
    };

    let monitor_target = control
        .config
        .monitor_device_id
        .as_deref()
        .and_then(|id| devices.iter().find(|d| d.id == id))
        .or_else(|| devices.iter().find(|d| d.is_default))
        .or_else(|| devices.first());

    if let Some(dev) = monitor_target {
        let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
        if let Ok(stream) = WasapiOutputStream::start(Some(&dev.id), cons) {
            if control
                .send_rt(RtCommand::AttachOutput {
                    bus: MixBus::Monitor,
                    producer: prod,
                })
                .is_ok()
            {
                control.monitor_out.device_id = Some(dev.id.clone());
                control.monitor_out.device_name = dev.name.clone();
                control.monitor_out.stream = Some(stream);
            }
        }
    }

    if let Some(saved_stream_id) = control.config.stream_device_id.clone() {
        if let Some(dev) = devices.iter().find(|d| d.id == saved_stream_id) {
            let (prod, cons) = create_audio_ring_buffer(DEFAULT_RING_FRAMES);
            if let Ok(stream) = WasapiOutputStream::start(Some(&dev.id), cons) {
                if control
                    .send_rt(RtCommand::AttachOutput {
                        bus: MixBus::Stream,
                        producer: prod,
                    })
                    .is_ok()
                {
                    control.stream_out.device_id = Some(dev.id.clone());
                    control.stream_out.device_name = dev.name.clone();
                    control.stream_out.stream = Some(stream);
                }
            }
        }
    }
}

fn hydrate_initial_vsts(control: &mut ControlPlane) {
    let entries: Vec<(usize, Vec<SavedVstSlotConfig>)> = (0..control.channels.len())
        .filter(|&slot| control.channels[slot].enabled)
        .filter_map(|slot| {
            let id = &control.channels[slot].id;
            control
                .config
                .channel_vsts
                .get(id)
                .cloned()
                .map(|list| (slot, list))
        })
        .collect();

    for (slot, saved_list) in entries {
        for saved in saved_list.into_iter().take(MAX_VST_SLOTS_PER_CHANNEL) {
            if let Ok(loaded) = control.vst_manager.load_plugin(
                &saved.path,
                saved.bypassed,
                &saved.params,
                saved.state_hex.as_deref(),
            ) {
                let vst_index = control.vst_slot_ids[slot].len();
                match control.send_rt_or_return(RtCommand::AttachVst {
                    slot,
                    vst_index,
                    slot_id: loaded.slot_id,
                    plugin: loaded.runner,
                }) {
                    Ok(()) => control.vst_slot_ids[slot].push(loaded.slot_id),
                    Err(RtCommand::AttachVst {
                        slot_id, plugin, ..
                    }) => {
                        control.vst_manager.retire_runner(slot_id, plugin);
                    }
                    Err(_) => {}
                }
            }
        }
    }
}

impl Default for AudioEngineState {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioEngineState {
    fn drop(&mut self) {
        if let Ok(mut control) = self.control.lock() {
            let _ = control.persist_config(&self.atomics);
        }
        self.atomics.running.store(false, Ordering::Release);
        if let Some(handle) = self.mix_thread.take() {
            let _ = handle.join();
        }
        if let Ok(mut control) = self.control.lock() {
            control.drain_retired();
            for list in &mut control.vst_slot_ids {
                list.clear();
            }
        }
    }
}

fn parse_channel_index(channel_id: &str) -> Result<usize, String> {
    let idx = channel_id
        .strip_prefix("ch-")
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or_else(|| format!("invalid channel id: {channel_id}"))?;
    if idx >= MAX_CHANNELS {
        return Err(format!("channel index out of range: {idx}"));
    }
    Ok(idx)
}

/// Real-time 10 ms mixing loop: ZERO heap allocations, ZERO deallocations, ZERO locks, ZERO logging.
fn rt_mixing_loop(
    atomics: Arc<SharedEngineAtomics>,
    mut cmd_rx: HeapCons<RtCommand>,
    mut retire_tx: HeapProd<RtRetired>,
) {
    elevate_current_thread_rt();
    let timer = HighResTimer::new();

    let mut capture_rings: [Option<AudioRingConsumer>; MAX_CHANNELS] =
        std::array::from_fn(|_| None);
    let mut capture_readers: [StereoJitterReader; MAX_CHANNELS] = std::array::from_fn(|_| {
        StereoJitterReader::new(
            DEFAULT_JITTER_TARGET_FRAMES,
            DEFAULT_JITTER_HIGH_WATER_FRAMES,
        )
    });
    let mut monitor_ring: Option<AudioRingProducer> = None;
    let mut stream_ring: Option<AudioRingProducer> = None;
    type RtVstSlot = Option<(u64, Box<RtVstPlugin>)>;
    let mut vst_chains: [[RtVstSlot; MAX_VST_SLOTS_PER_CHANNEL]; MAX_CHANNELS] =
        std::array::from_fn(|_| std::array::from_fn(|_| None));

    let mut input_bufs = [[0.0_f32; BLOCK_SAMPLES]; MAX_CHANNELS];
    let mut monitor_buf = [0.0_f32; BLOCK_SAMPLES];
    let mut stream_buf = [0.0_f32; BLOCK_SAMPLES];
    let mut spectrum_buf = [0.0_f32; EQ_SPECTRUM_BINS];
    let mut channel_params = [ChannelMixParams::default(); MAX_CHANNELS];
    let mut mixer = DualSubmixMixer::new(SAMPLE_RATE);

    let tick = Duration::from_millis(10);
    let max_behind = Duration::from_millis(40);
    let mut next_deadline = Instant::now() + tick;

    while atomics.running.load(Ordering::Acquire) {
        while let Some(cmd) = cmd_rx.try_pop() {
            match cmd {
                RtCommand::AttachCapture { slot, consumer } => {
                    if slot < MAX_CHANNELS {
                        capture_readers[slot].reset();
                        if let Some(prev) = capture_rings[slot].replace(consumer) {
                            let _ = retire_tx.try_push(RtRetired::CaptureConsumer(prev));
                        }
                    } else {
                        let _ = retire_tx.try_push(RtRetired::CaptureConsumer(consumer));
                    }
                }
                RtCommand::DetachCapture { slot } => {
                    if slot < MAX_CHANNELS {
                        capture_readers[slot].reset();
                        if let Some(prev) = capture_rings[slot].take() {
                            let _ = retire_tx.try_push(RtRetired::CaptureConsumer(prev));
                        }
                    }
                }
                RtCommand::AttachOutput { bus, producer } => match bus {
                    MixBus::Monitor => {
                        if let Some(prev) = monitor_ring.replace(producer) {
                            let _ = retire_tx.try_push(RtRetired::OutputProducer(prev));
                        }
                    }
                    MixBus::Stream => {
                        if let Some(prev) = stream_ring.replace(producer) {
                            let _ = retire_tx.try_push(RtRetired::OutputProducer(prev));
                        }
                    }
                },
                RtCommand::DetachOutput { bus } => match bus {
                    MixBus::Monitor => {
                        if let Some(prev) = monitor_ring.take() {
                            let _ = retire_tx.try_push(RtRetired::OutputProducer(prev));
                        }
                    }
                    MixBus::Stream => {
                        if let Some(prev) = stream_ring.take() {
                            let _ = retire_tx.try_push(RtRetired::OutputProducer(prev));
                        }
                    }
                },
                RtCommand::AttachVst {
                    slot,
                    vst_index,
                    slot_id,
                    plugin,
                } => {
                    if slot < MAX_CHANNELS && vst_index < MAX_VST_SLOTS_PER_CHANNEL {
                        if let Some((prev_id, prev_plugin)) =
                            vst_chains[slot][vst_index].replace((slot_id, plugin))
                        {
                            let _ = retire_tx.try_push(RtRetired::VstPlugin {
                                slot_id: prev_id,
                                plugin: prev_plugin,
                            });
                        }
                    } else {
                        let _ = retire_tx.try_push(RtRetired::VstPlugin { slot_id, plugin });
                    }
                }
                RtCommand::DetachVst { slot, vst_index } => {
                    if slot < MAX_CHANNELS && vst_index < MAX_VST_SLOTS_PER_CHANNEL {
                        if let Some((old_id, old_plugin)) = vst_chains[slot][vst_index].take() {
                            let _ = retire_tx.try_push(RtRetired::VstPlugin {
                                slot_id: old_id,
                                plugin: old_plugin,
                            });
                        }
                        for idx in vst_index..(MAX_VST_SLOTS_PER_CHANNEL - 1) {
                            vst_chains[slot][idx] = vst_chains[slot][idx + 1].take();
                        }
                    }
                }
                RtCommand::MoveVst {
                    slot,
                    from_index,
                    to_index,
                } => {
                    if slot < MAX_CHANNELS
                        && from_index < MAX_VST_SLOTS_PER_CHANNEL
                        && to_index < MAX_VST_SLOTS_PER_CHANNEL
                        && from_index != to_index
                    {
                        if let Some(item) = vst_chains[slot][from_index].take() {
                            if from_index < to_index {
                                for idx in from_index..to_index {
                                    vst_chains[slot][idx] = vst_chains[slot][idx + 1].take();
                                }
                            } else {
                                for idx in ((to_index + 1)..=from_index).rev() {
                                    vst_chains[slot][idx] = vst_chains[slot][idx - 1].take();
                                }
                            }
                            vst_chains[slot][to_index] = Some(item);
                        }
                    }
                }
            }
        }

        let mut active_mask = [false; MAX_CHANNELS];
        for ch in 0..MAX_CHANNELS {
            if let Some(ref mut cons) = capture_rings[ch] {
                let status = capture_readers[ch].read_interleaved(cons, &mut input_bufs[ch]);
                active_mask[ch] = !matches!(status, JitterReadStatus::Priming);
            }
        }

        for (param, a) in channel_params
            .iter_mut()
            .zip(atomics.channels.iter())
            .take(MAX_CHANNELS)
        {
            *param = ChannelMixParams {
                stream_gain_norm: a.stream_gain.load(Ordering::Relaxed),
                monitor_gain_norm: a.monitor_gain.load(Ordering::Relaxed),
                stream_mute: a.stream_mute.load(Ordering::Relaxed),
                monitor_mute: a.monitor_mute.load(Ordering::Relaxed),
                solo: a.solo.load(Ordering::Relaxed),
                duck: ChannelDuckParams {
                    enabled: a.duck_enabled.load(Ordering::Relaxed),
                    amount_db: a.duck_amount_db.load(Ordering::Relaxed),
                },
                eq: a.load_eq(),
            };
        }

        let master = MasterMixParams {
            monitor_gain_norm: atomics.master_monitor_gain.load(Ordering::Relaxed),
            stream_gain_norm: atomics.master_stream_gain.load(Ordering::Relaxed),
            monitor_mute: atomics.master_monitor_mute.load(Ordering::Relaxed),
            stream_mute: atomics.master_stream_mute.load(Ordering::Relaxed),
            limiter_enabled: atomics.master_limiter.load(Ordering::Relaxed),
            mic_dsp: atomics.mic_dsp.load(),
        };

        let empty: &[f32] = &[];
        let inputs: [&[f32]; MAX_CHANNELS] = [
            if active_mask[0] { &input_bufs[0] } else { empty },
            if active_mask[1] { &input_bufs[1] } else { empty },
            if active_mask[2] { &input_bufs[2] } else { empty },
            if active_mask[3] { &input_bufs[3] } else { empty },
            if active_mask[4] { &input_bufs[4] } else { empty },
            if active_mask[5] { &input_bufs[5] } else { empty },
            if active_mask[6] { &input_bufs[6] } else { empty },
            if active_mask[7] { &input_bufs[7] } else { empty },
        ];

        let raw_inspect = atomics.eq_inspect_slot.load(Ordering::Relaxed);
        let inspect = if raw_inspect >= 0 && (raw_inspect as usize) < MAX_CHANNELS {
            Some(raw_inspect as usize)
        } else {
            None
        };

        let has_external_fx: [bool; MAX_CHANNELS] =
            std::array::from_fn(|ch| vst_chains[ch].iter().any(Option::is_some));

        let meters = mixer.process_block_full(
            &inputs,
            &channel_params,
            &master,
            (&mut monitor_buf, &mut stream_buf),
            inspect.map(|ch| (ch, &mut spectrum_buf)),
            (has_external_fx, |ch, buf| {
                for (_id, plugin) in vst_chains[ch].iter_mut().flatten() {
                    plugin.process_interleaved(buf);
                }
            }),
        );

        atomics
            .mic_comp_gr_db
            .store(meters.mic_comp_gr_db, Ordering::Relaxed);
        atomics
            .mic_rnnoise_vad
            .store(meters.mic_rnnoise_vad, Ordering::Relaxed);

        if inspect.is_some() {
            for (dst, &src) in atomics.eq_spectrum.iter().zip(spectrum_buf.iter()) {
                dst.store(src, Ordering::Relaxed);
            }
        }

        if let Some(ref mut prod) = monitor_ring {
            if prod.push_slice(&monitor_buf) < BLOCK_SAMPLES {
                atomics.xrun_count.fetch_add(1, Ordering::Relaxed);
            }
        }
        if let Some(ref mut prod) = stream_ring {
            if prod.push_slice(&stream_buf) < BLOCK_SAMPLES {
                atomics.xrun_count.fetch_add(1, Ordering::Relaxed);
            }
        }

        for ch in 0..MAX_CHANNELS {
            let r = meters.channels[ch];
            atomics.meters[ch].peak_l.store(r.peak_l, Ordering::Relaxed);
            atomics.meters[ch].peak_r.store(r.peak_r, Ordering::Relaxed);
            atomics.meters[ch]
                .is_clipping
                .store(r.is_clipping, Ordering::Relaxed);
        }
        atomics.meters[MONITOR_MASTER_METER_IDX]
            .peak_l
            .store(meters.master_monitor.peak_l, Ordering::Relaxed);
        atomics.meters[MONITOR_MASTER_METER_IDX]
            .peak_r
            .store(meters.master_monitor.peak_r, Ordering::Relaxed);
        atomics.meters[MONITOR_MASTER_METER_IDX]
            .is_clipping
            .store(meters.master_monitor.is_clipping, Ordering::Relaxed);

        atomics.meters[STREAM_MASTER_METER_IDX]
            .peak_l
            .store(meters.master_stream.peak_l, Ordering::Relaxed);
        atomics.meters[STREAM_MASTER_METER_IDX]
            .peak_r
            .store(meters.master_stream.peak_r, Ordering::Relaxed);
        atomics.meters[STREAM_MASTER_METER_IDX]
            .is_clipping
            .store(meters.master_stream.is_clipping, Ordering::Relaxed);

        let now = Instant::now();
        if next_deadline > now {
            timer.sleep(next_deadline - now);
            next_deadline += tick;
        } else if now.saturating_duration_since(next_deadline) > max_behind {
            next_deadline = now + tick;
        } else {
            next_deadline += tick;
        }
    }

    // Hand every live VST runner back to the STA owner thread instead of dropping COM/DLLs here.
    for chain in &mut vst_chains {
        for slot in chain {
            if let Some((slot_id, plugin)) = slot.take() {
                let _ = retire_tx.try_push(RtRetired::VstPlugin { slot_id, plugin });
            }
        }
    }
}
