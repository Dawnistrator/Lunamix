//! Tauri v2 IPC command surface for Lunamix audio routing and mixer controls.

use audio_backend_win::mic::enumerate_input_devices;
use audio_backend_win::output::enumerate_output_devices;
use audio_backend_win::{is_autostart_enabled, set_autostart_enabled};
use audio_dsp::{ChannelEqParams, MicDspParams, MixBus};
use audio_vst_win::DiscoveredVstPlugin;
use tauri::State;

use crate::state::{
    AppSessionDto, AudioDeviceDto, AudioEngineState, EngineSnapshotDto,
};

/// Returns the current engine, channel, and master bus snapshot.
#[tauri::command]
pub fn get_initial_state(state: State<'_, AudioEngineState>) -> EngineSnapshotDto {
    state.snapshot()
}

/// Enumerates active Windows audio render sessions with current channel assignments.
#[tauri::command]
pub fn get_audio_sessions(state: State<'_, AudioEngineState>) -> Result<Vec<AppSessionDto>, String> {
    state.list_audio_sessions()
}

/// Enumerates active Windows physical/virtual microphone (`eCapture`) devices.
#[tauri::command]
pub fn get_input_devices() -> Result<Vec<AudioDeviceDto>, String> {
    let devices = enumerate_input_devices().map_err(|e| e.to_string())?;
    Ok(devices
        .into_iter()
        .map(|d| AudioDeviceDto {
            id: d.id,
            name: d.name,
            is_default: d.is_default,
            is_virtual: d.is_virtual,
        })
        .collect())
}

/// Maps a Windows process ID (`pid == 0` unassigns) to an App mixer channel strip.
#[tauri::command]
pub fn assign_app_to_channel(
    state: State<'_, AudioEngineState>,
    pid: u32,
    channel_id: String,
) -> Result<EngineSnapshotDto, String> {
    state.assign_app_to_channel(pid, &channel_id)
}

/// Enables or disables automatic active-game detection on an App mixer channel strip.
#[tauri::command]
pub fn set_channel_auto_game(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    enabled: bool,
) -> Result<EngineSnapshotDto, String> {
    state.set_channel_auto_game(&channel_id, enabled)
}

/// Maps a physical microphone device ID (`None` detaches) to the MIC channel strip.
#[tauri::command]
pub fn assign_mic_to_channel(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    device_id: Option<String>,
) -> Result<EngineSnapshotDto, String> {
    state.assign_mic_to_channel(&channel_id, device_id)
}

/// Switches the active mixing profile and loads its persisted fader/mute/solo state.
#[tauri::command]
pub fn select_profile(
    state: State<'_, AudioEngineState>,
    profile_name: String,
) -> Result<EngineSnapshotDto, String> {
    state.select_profile(&profile_name)
}

/// Saves current fader/mute/solo levels into the active profile on disk.
#[tauri::command]
pub fn save_profile_state(state: State<'_, AudioEngineState>) -> Result<(), String> {
    state.save_current_profile()
}

/// Sets channel 0 (MIC) 80 Hz HPF and Noise Gate DSP toggles.
#[tauri::command]
pub fn set_mic_dsp(
    state: State<'_, AudioEngineState>,
    hpf_enabled: bool,
    gate_enabled: bool,
) -> Result<(), String> {
    state.set_mic_dsp(hpf_enabled, gate_enabled)
}

/// Enables or disables the master bus -0.5 dBFS soft limiter.
#[tauri::command]
pub fn set_master_limiter(state: State<'_, AudioEngineState>, enabled: bool) -> Result<(), String> {
    state.set_master_limiter(enabled)
}

/// Links or unlinks STR and MON faders for a channel strip.
#[tauri::command]
pub fn set_channel_link(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    linked: bool,
) -> Result<(), String> {
    state.set_channel_link(&channel_id, linked)
}

/// Enables an additional mixer channel strip (up to 8 total).
#[tauri::command]
pub fn add_channel(
    state: State<'_, AudioEngineState>,
    label: Option<String>,
) -> Result<EngineSnapshotDto, String> {
    state.add_channel(label)
}

/// Disables and clears a removable App channel strip.
#[tauri::command]
pub fn remove_channel(
    state: State<'_, AudioEngineState>,
    channel_id: String,
) -> Result<EngineSnapshotDto, String> {
    state.remove_channel(&channel_id)
}

/// Renames a channel strip label.
#[tauri::command]
pub fn rename_channel(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    label: String,
) -> Result<EngineSnapshotDto, String> {
    state.rename_channel(&channel_id, &label)
}

/// Sets normalized gain (`0.0..=1.0`) for a channel strip on Monitor or Stream bus.
#[tauri::command]
pub fn set_channel_gain(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    bus: MixBus,
    normalized_value: f32,
) -> Result<(), String> {
    state.set_channel_gain(&channel_id, bus, normalized_value)
}

/// Sets mute state for a channel strip on Monitor or Stream bus.
#[tauri::command]
pub fn set_channel_mute(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    bus: MixBus,
    muted: bool,
) -> Result<(), String> {
    state.set_channel_mute(&channel_id, bus, muted)
}

/// Sets Monitor-only PFL solo state for a channel strip.
#[tauri::command]
pub fn set_channel_solo(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    solo: bool,
) -> Result<(), String> {
    state.set_channel_solo(&channel_id, solo)
}

/// Sets normalized gain (`0.0..=1.0`) for a master bus.
#[tauri::command]
pub fn set_master_gain(
    state: State<'_, AudioEngineState>,
    bus: MixBus,
    normalized_value: f32,
) -> Result<(), String> {
    state.set_master_gain(bus, normalized_value);
    Ok(())
}

/// Sets mute state for a master bus.
#[tauri::command]
pub fn set_master_mute(
    state: State<'_, AudioEngineState>,
    bus: MixBus,
    muted: bool,
) -> Result<(), String> {
    state.set_master_mute(bus, muted);
    Ok(())
}

/// Enumerates active Windows audio output devices (including virtual cables).
#[tauri::command]
pub fn get_output_devices() -> Result<Vec<AudioDeviceDto>, String> {
    let devices = enumerate_output_devices().map_err(|e| e.to_string())?;
    Ok(devices
        .into_iter()
        .map(|d| AudioDeviceDto {
            id: d.id,
            name: d.name,
            is_default: d.is_default,
            is_virtual: d.is_virtual,
        })
        .collect())
}

/// Routes Monitor or Stream master output to the selected Windows device ID.
#[tauri::command]
pub fn set_output_device(
    state: State<'_, AudioEngineState>,
    bus: MixBus,
    device_id: Option<String>,
) -> Result<EngineSnapshotDto, String> {
    state.set_output_device(bus, device_id)
}

/// Updates per-channel 10-band parametric equalizer parameters.
#[tauri::command]
pub fn set_channel_eq(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    eq: ChannelEqParams,
) -> Result<(), String> {
    state.set_channel_eq(&channel_id, eq)
}

/// Enables or disables live 32-bin post-DSP FFT spectrum inspection for `channel_id`.
#[tauri::command]
pub fn set_eq_inspect_channel(
    state: State<'_, AudioEngineState>,
    channel_id: Option<String>,
) -> Result<(), String> {
    state.set_eq_inspect_channel(channel_id.as_deref())
}

/// Saves or overwrites a shared custom 10-band EQ preset and returns the updated snapshot.
#[tauri::command]
pub fn save_custom_eq_preset(
    state: State<'_, AudioEngineState>,
    name: String,
    eq: ChannelEqParams,
) -> Result<EngineSnapshotDto, String> {
    state.save_custom_eq_preset(&name, eq)
}

/// Deletes a shared custom 10-band EQ preset by ID and returns the updated snapshot.
#[tauri::command]
pub fn delete_custom_eq_preset(
    state: State<'_, AudioEngineState>,
    preset_id: String,
) -> Result<EngineSnapshotDto, String> {
    state.delete_custom_eq_preset(&preset_id)
}

/// Returns whether Lunamix is registered to start automatically at Windows login.
#[tauri::command]
pub fn get_auto_start() -> bool {
    is_autostart_enabled()
}

/// Enables or disables Windows login auto-start (`--minimized`).
#[tauri::command]
pub fn set_auto_start(enabled: bool) -> Result<bool, String> {
    set_autostart_enabled(enabled)
}

/// Updates the complete channel 0 (MIC) Streaming Voice FX chain parameters.
#[tauri::command]
pub fn set_mic_voice_fx(
    state: State<'_, AudioEngineState>,
    dsp: MicDspParams,
) -> Result<(), String> {
    state.set_mic_voice_fx(dsp);
    Ok(())
}

/// Enables or disables live compressor gain reduction and RNNoise VAD telemetry streaming.
#[tauri::command]
pub fn set_mic_fx_inspect(state: State<'_, AudioEngineState>, enabled: bool) -> Result<(), String> {
    state.set_mic_fx_inspect(enabled);
    Ok(())
}

/// Updates per-channel sidechain voice ducking parameters.
#[tauri::command]
pub fn set_channel_ducking(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    enabled: bool,
    amount_db: f32,
) -> Result<(), String> {
    state.set_channel_ducking(&channel_id, enabled, amount_db)
}

/// Returns custom user-configured VST search directories.
#[tauri::command]
pub fn get_vst_scan_paths(state: State<'_, AudioEngineState>) -> Result<Vec<String>, String> {
    state.get_vst_scan_paths()
}

/// Adds a custom VST folder (`None` opens native folder picker).
#[tauri::command]
pub fn add_vst_scan_path(
    state: State<'_, AudioEngineState>,
    path: Option<String>,
) -> Result<Vec<String>, String> {
    state.add_vst_scan_path(path)
}

/// Removes a custom VST folder.
#[tauri::command]
pub fn remove_vst_scan_path(
    state: State<'_, AudioEngineState>,
    path: String,
) -> Result<Vec<String>, String> {
    state.remove_vst_scan_path(&path)
}

/// Scans standard Windows + custom VST2/VST3 folders safely without loading DLLs.
#[tauri::command]
pub fn scan_vst_plugins(
    state: State<'_, AudioEngineState>,
) -> Result<Vec<DiscoveredVstPlugin>, String> {
    state.scan_vst_plugins()
}

/// Loads a `.vst3` or VST2 `.dll` file into the channel's insert rack.
#[tauri::command]
pub fn load_vst_plugin(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    path: String,
) -> Result<EngineSnapshotDto, String> {
    state.load_vst_plugin(&channel_id, &path)
}

/// Opens a native file picker to select and load a `.vst3`/`.dll` plugin onto `channel_id`.
#[tauri::command]
pub fn pick_and_load_vst_plugin(
    state: State<'_, AudioEngineState>,
    channel_id: String,
) -> Result<Option<EngineSnapshotDto>, String> {
    state.pick_and_load_vst_plugin(&channel_id)
}

/// Removes an active VST insert slot from `channel_id`.
#[tauri::command]
pub fn remove_vst_plugin(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    slot_id: u64,
) -> Result<EngineSnapshotDto, String> {
    state.remove_vst_plugin(&channel_id, slot_id)
}

/// Reorders a VST insert slot up (`direction < 0`) or down (`direction > 0`).
#[tauri::command]
pub fn move_vst_plugin(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    slot_id: u64,
    direction: i32,
) -> Result<EngineSnapshotDto, String> {
    state.move_vst_plugin(&channel_id, slot_id, direction)
}

/// Toggles bypass on a hosted VST insert slot.
#[tauri::command]
pub fn set_vst_bypass(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    slot_id: u64,
    bypassed: bool,
) -> Result<EngineSnapshotDto, String> {
    state.set_vst_bypass(&channel_id, slot_id, bypassed)
}

/// Sets a normalized VST parameter value lock-free and returns formatted display text.
#[tauri::command]
pub fn set_vst_parameter(
    state: State<'_, AudioEngineState>,
    channel_id: String,
    slot_id: u64,
    param_id: u32,
    value: f32,
) -> Result<String, String> {
    state.set_vst_parameter(&channel_id, slot_id, param_id, value)
}

/// Opens native Win32 editor window for a VST2 plugin slot.
#[tauri::command]
pub fn open_vst_editor(state: State<'_, AudioEngineState>, slot_id: u64) -> Result<(), String> {
    state.open_vst_editor(slot_id)
}

/// Closes native Win32 editor window for a VST2 plugin slot.
#[tauri::command]
pub fn close_vst_editor(state: State<'_, AudioEngineState>, slot_id: u64) -> Result<(), String> {
    state.close_vst_editor(slot_id)
}
