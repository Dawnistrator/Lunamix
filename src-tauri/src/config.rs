//! Persistent profile presets and audio routing configuration (`%APPDATA%\Lunamix\config.json`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use audio_dsp::{
    default_eq_bands, ChannelEqParams, EqBandParams, MicDspParams, EQ_BAND_COUNT,
    EQ_MAX_FREQ_HZ, EQ_MAX_GAIN_DB, EQ_MAX_Q, EQ_MIN_FREQ_HZ, EQ_MIN_GAIN_DB, EQ_MIN_Q,
    MAX_CHANNELS, UNITY_GAIN_NORM,
};
use audio_vst_win::SavedVstSlotConfig;

pub const DEFAULT_PROFILES: [&str; 3] = ["STREAM", "GAME", "VOICE"];
pub const MAX_CUSTOM_EQ_PRESETS: usize = 24;
pub const MAX_EQ_PRESET_NAME_LEN: usize = 16;
const DEFAULT_CHANNEL_NAMES: [&str; MAX_CHANNELS] = [
    "MIC", "GAME", "DISCORD", "MUSIC", "BROWSER", "SFX", "AUX 1", "AUX 2",
];

fn default_true() -> bool {
    true
}

fn default_duck_amount_db() -> f32 {
    -10.0
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChannelMixPreset {
    pub stream_gain: f32,
    pub monitor_gain: f32,
    pub stream_mute: bool,
    pub monitor_mute: bool,
    pub solo: bool,
    #[serde(default)]
    pub linked: bool,
    #[serde(default)]
    pub duck_enabled: bool,
    #[serde(default = "default_duck_amount_db")]
    pub duck_amount_db: f32,
    #[serde(default)]
    pub eq_enabled: bool,
    #[serde(default)]
    pub eq_preamp_db: f32,
    #[serde(default)]
    pub eq_bands: Vec<EqBandParams>,
    #[serde(default, skip_serializing)]
    pub eq_gains: Vec<f32>,
}

impl ChannelMixPreset {
    /// Resolves persisted parametric bands into the canonical 10-band array.
    #[must_use]
    pub fn resolved_eq_bands(&self) -> [EqBandParams; EQ_BAND_COUNT] {
        let mut bands = default_eq_bands();
        if self.eq_bands.len() == EQ_BAND_COUNT {
            bands.copy_from_slice(&self.eq_bands);
        }
        bands
    }
}

impl Default for ChannelMixPreset {
    fn default() -> Self {
        Self {
            stream_gain: UNITY_GAIN_NORM,
            monitor_gain: UNITY_GAIN_NORM,
            stream_mute: false,
            monitor_mute: false,
            solo: false,
            linked: false,
            duck_enabled: false,
            duck_amount_db: -10.0,
            eq_enabled: false,
            eq_preamp_db: 0.0,
            eq_bands: default_eq_bands().to_vec(),
            eq_gains: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePreset {
    pub channels: BTreeMap<String, ChannelMixPreset>,
    pub master_monitor_gain: f32,
    pub master_stream_gain: f32,
    pub master_monitor_mute: bool,
    pub master_stream_mute: bool,
    #[serde(default)]
    pub mic_hpf: bool,
    #[serde(default)]
    pub mic_gate: bool,
    #[serde(default)]
    pub mic_dsp: Option<MicDspParams>,
    #[serde(default = "default_true")]
    pub master_limiter: bool,
}

impl ProfilePreset {
    /// Resolves persisted MIC voice FX parameters with backward compatibility for legacy HPF/Gate flags.
    #[must_use]
    pub fn resolved_mic_dsp(&self) -> MicDspParams {
        if let Some(dsp) = self.mic_dsp {
            dsp
        } else {
            MicDspParams {
                hpf_enabled: self.mic_hpf,
                gate_enabled: self.mic_gate,
                ..MicDspParams::default()
            }
        }
    }
}

impl Default for ProfilePreset {
    fn default() -> Self {
        let mut channels = BTreeMap::new();
        for idx in 0..MAX_CHANNELS {
            channels.insert(format!("ch-{idx}"), ChannelMixPreset::default());
        }
        Self {
            channels,
            master_monitor_gain: UNITY_GAIN_NORM,
            master_stream_gain: UNITY_GAIN_NORM,
            master_monitor_mute: false,
            master_stream_mute: false,
            mic_hpf: false,
            mic_gate: false,
            mic_dsp: Some(MicDspParams::default()),
            master_limiter: true,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChannelMetaConfig {
    pub index: usize,
    pub label: String,
    pub enabled: bool,
    #[serde(default)]
    pub auto_game: Option<bool>,
}

#[must_use]
pub fn default_channel_metas() -> Vec<ChannelMetaConfig> {
    DEFAULT_CHANNEL_NAMES
        .iter()
        .enumerate()
        .map(|(index, label)| ChannelMetaConfig {
            index,
            label: (*label).to_string(),
            enabled: index < 4,
            auto_game: Some(index == 1),
        })
        .collect()
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SavedEqPreset {
    #[serde(default)]
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default)]
    pub bands: Vec<EqBandParams>,
}

/// Normalizes a user-supplied custom EQ preset label (`trim`, collapsed spaces, uppercase, max 16 chars).
#[must_use]
pub fn sanitize_eq_preset_name(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(MAX_EQ_PRESET_NAME_LEN).collect();
    let cleaned = truncated.trim().to_uppercase();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Clamps an EQ band to valid audio-DSP bounds while preserving filter topology.
#[must_use]
pub fn sanitize_eq_band(band: &EqBandParams, fallback: &EqBandParams) -> EqBandParams {
    EqBandParams {
        enabled: band.enabled,
        kind: band.kind,
        freq_hz: if band.freq_hz.is_finite() {
            band.freq_hz.clamp(EQ_MIN_FREQ_HZ, EQ_MAX_FREQ_HZ)
        } else {
            fallback.freq_hz
        },
        gain_db: if band.gain_db.is_finite() {
            band.gain_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
        } else {
            0.0
        },
        q: if band.q.is_finite() {
            band.q.clamp(EQ_MIN_Q, EQ_MAX_Q)
        } else {
            fallback.q
        },
    }
}

/// Clamps full 10-band EQ parameters to valid audio-DSP bounds.
#[must_use]
pub fn sanitize_eq_params(eq: &ChannelEqParams) -> ChannelEqParams {
    let defaults = default_eq_bands();
    let mut bands = defaults;
    for (dst, (src, def)) in bands.iter_mut().zip(eq.bands.iter().zip(defaults.iter())) {
        *dst = sanitize_eq_band(src, def);
    }
    ChannelEqParams {
        enabled: eq.enabled,
        preamp_db: if eq.preamp_db.is_finite() {
            eq.preamp_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
        } else {
            0.0
        },
        bands,
    }
}

impl SavedEqPreset {
    /// Constructs a sanitized custom EQ preset from an already-normalized uppercase name and EQ params.
    #[must_use]
    pub fn from_params(id: String, name: String, eq: &ChannelEqParams) -> Self {
        let clamped = sanitize_eq_params(eq);
        Self {
            id,
            name,
            enabled: clamped.enabled,
            preamp_db: clamped.preamp_db,
            bands: clamped.bands.to_vec(),
        }
    }

    /// Resolves persisted custom preset EQ parameters into canonical bounded 10-band params.
    #[must_use]
    pub fn resolved_eq_params(&self) -> ChannelEqParams {
        let defaults = default_eq_bands();
        let mut bands = defaults;
        for (idx, dst) in bands.iter_mut().enumerate() {
            if let Some(src) = self.bands.get(idx) {
                *dst = sanitize_eq_band(src, &defaults[idx]);
            }
        }
        ChannelEqParams {
            enabled: self.enabled,
            preamp_db: if self.preamp_db.is_finite() {
                self.preamp_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
            } else {
                0.0
            },
            bands,
        }
    }
}

/// Generates a stable lowercase slug ID for a custom preset name, avoiding collisions in `existing_ids`.
#[must_use]
pub fn make_unique_eq_preset_id(name: &str, existing_ids: &[&str]) -> String {
    let mut base = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !base.is_empty() {
            base.push('-');
            prev_dash = true;
        }
    }
    let trimmed = base.trim_matches('-');
    let stem = if trimmed.is_empty() {
        "preset".to_string()
    } else {
        trimmed.to_string()
    };

    if !existing_ids.contains(&stem.as_str()) {
        return stem;
    }
    for suffix in 2..=1000 {
        let candidate = format!("{stem}-{suffix}");
        if !existing_ids.contains(&candidate.as_str()) {
            return candidate;
        }
    }
    stem
}

/// Normalizes and bounds custom EQ presets loaded from disk.
#[must_use]
pub fn sanitize_custom_eq_presets(raw: Vec<SavedEqPreset>) -> Vec<SavedEqPreset> {
    let mut out: Vec<SavedEqPreset> = Vec::with_capacity(raw.len().min(MAX_CUSTOM_EQ_PRESETS));
    for entry in raw {
        let Some(name) = sanitize_eq_preset_name(&entry.name) else {
            continue;
        };
        let eq = entry.resolved_eq_params();
        if let Some(existing) = out.iter_mut().find(|p| p.name == name) {
            *existing = SavedEqPreset::from_params(existing.id.clone(), name, &eq);
            continue;
        }
        if out.len() >= MAX_CUSTOM_EQ_PRESETS {
            break;
        }
        let existing_ids: Vec<&str> = out.iter().map(|p| p.id.as_str()).collect();
        let trimmed_id = entry.id.trim();
        let id = if !trimmed_id.is_empty() && !existing_ids.contains(&trimmed_id) {
            trimmed_id.to_string()
        } else {
            make_unique_eq_preset_id(&name, &existing_ids)
        };
        out.push(SavedEqPreset::from_params(id, name, &eq));
    }
    out
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LunamixConfig {
    pub active_profile: String,
    pub profiles: BTreeMap<String, ProfilePreset>,
    pub mic_device_id: Option<String>,
    pub channel_app_names: BTreeMap<String, String>,
    pub monitor_device_id: Option<String>,
    pub stream_device_id: Option<String>,
    #[serde(default = "default_channel_metas")]
    pub channel_metas: Vec<ChannelMetaConfig>,
    #[serde(default)]
    pub vst_scan_paths: Vec<String>,
    #[serde(default)]
    pub channel_vsts: BTreeMap<String, Vec<SavedVstSlotConfig>>,
    #[serde(default)]
    pub custom_eq_presets: Vec<SavedEqPreset>,
}

impl Default for LunamixConfig {
    fn default() -> Self {
        Self {
            active_profile: "STREAM".to_string(),
            profiles: build_default_profiles(),
            mic_device_id: None,
            channel_app_names: BTreeMap::new(),
            monitor_device_id: None,
            stream_device_id: None,
            channel_metas: default_channel_metas(),
            vst_scan_paths: Vec::new(),
            channel_vsts: BTreeMap::new(),
            custom_eq_presets: Vec::new(),
        }
    }
}

fn build_default_profiles() -> BTreeMap<String, ProfilePreset> {
    let mut profiles = BTreeMap::new();

    profiles.insert("STREAM".to_string(), ProfilePreset::default());

    let mut game = ProfilePreset::default();
    for (id, ch) in &mut game.channels {
        if id == "ch-1" {
            ch.monitor_gain = UNITY_GAIN_NORM;
            ch.stream_gain = 0.78;
        } else {
            ch.monitor_gain = 0.65;
            ch.stream_gain = UNITY_GAIN_NORM;
        }
    }
    profiles.insert("GAME".to_string(), game);

    let mut voice = ProfilePreset {
        mic_hpf: true,
        mic_gate: true,
        mic_dsp: Some(MicDspParams {
            hpf_enabled: true,
            gate_enabled: true,
            ..MicDspParams::default()
        }),
        ..ProfilePreset::default()
    };
    for (id, ch) in &mut voice.channels {
        let is_voice = id == "ch-0" || id == "ch-2";
        ch.stream_mute = !is_voice;
        ch.monitor_mute = false;
    }
    profiles.insert("VOICE".to_string(), voice);

    profiles
}

/// Returns the default persistent config path under `%APPDATA%\Lunamix\config.json`.
#[must_use]
pub fn default_config_path() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        PathBuf::from(appdata).join("Lunamix").join("config.json")
    } else {
        PathBuf::from("lunamix-config.json")
    }
}

/// Loads persisted configuration from `path`, preserving legacy configs while filling missing defaults.
#[must_use]
pub fn load_config(path: &Path) -> LunamixConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return LunamixConfig::default();
    };
    let Ok(mut cfg) = serde_json::from_str::<LunamixConfig>(&raw) else {
        return LunamixConfig::default();
    };

    for (name, preset) in build_default_profiles() {
        cfg.profiles.entry(name).or_insert(preset);
    }
    if !cfg.profiles.contains_key(&cfg.active_profile) {
        cfg.active_profile = "STREAM".to_string();
    }
    for preset in cfg.profiles.values_mut() {
        for idx in 0..MAX_CHANNELS {
            preset
                .channels
                .entry(format!("ch-{idx}"))
                .or_insert_with(ChannelMixPreset::default);
        }
    }

    let mut normalized_metas = default_channel_metas();
    for meta in &mut normalized_metas {
        if let Some(existing) = cfg.channel_metas.iter().find(|m| m.index == meta.index) {
            let trimmed = existing.label.trim();
            if !trimmed.is_empty() {
                meta.label = trimmed.chars().take(12).collect::<String>().to_uppercase();
            }
            meta.enabled = if meta.index == 0 {
                true
            } else {
                existing.enabled
            };
            meta.auto_game = Some(existing.auto_game.unwrap_or(meta.index == 1));
        } else {
            meta.auto_game = Some(meta.index == 1);
        }
    }
    cfg.channel_metas = normalized_metas;
    cfg.custom_eq_presets = sanitize_custom_eq_presets(std::mem::take(&mut cfg.custom_eq_presets));

    cfg
}

/// Atomically writes `cfg` to `path` via a `.tmp` staging file.
pub fn save_config(path: &Path, cfg: &LunamixConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create config directory: {e}"))?;
        }
    }

    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("failed to serialize config: {e}"))?;
    let tmp_path = path.with_extension("json.tmp");

    fs::write(&tmp_path, json).map_err(|e| format!("failed to write temp config: {e}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp_path, path).map_err(|e| format!("failed to commit config file: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique_test_path(suffix: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("lunamix-test-{suffix}-{nanos}.json"))
    }

    #[test]
    fn default_config_contains_three_profiles_and_eight_channel_metas() {
        let cfg = LunamixConfig::default();
        assert_eq!(cfg.active_profile, "STREAM");
        for name in DEFAULT_PROFILES {
            assert!(cfg.profiles.contains_key(name));
        }
        assert_eq!(cfg.channel_metas.len(), MAX_CHANNELS);
        assert_eq!(cfg.channel_metas.iter().filter(|m| m.enabled).count(), 4);
    }

    #[test]
    fn save_and_load_roundtrip_preserves_fields() {
        let path = unique_test_path("roundtrip");
        let mut cfg = LunamixConfig {
            active_profile: "VOICE".to_string(),
            mic_device_id: Some("mic-dev-123".to_string()),
            monitor_device_id: Some("mon-dev-1".to_string()),
            stream_device_id: Some("str-dev-2".to_string()),
            ..LunamixConfig::default()
        };
        cfg.channel_app_names
            .insert("ch-2".to_string(), "Discord.exe".to_string());
        cfg.channel_metas[4].enabled = true;
        cfg.channel_metas[4].label = "BROWSER".to_string();
        if let Some(ch0) = cfg
            .profiles
            .get_mut("VOICE")
            .and_then(|p| p.channels.get_mut("ch-0"))
        {
            ch0.eq_enabled = true;
            ch0.eq_preamp_db = 1.5;
            let mut bands = default_eq_bands();
            bands[0].freq_hz = 100.0;
            bands[0].kind = audio_dsp::EqFilterKind::HighPass;
            bands[5].freq_hz = 1_450.0;
            bands[5].gain_db = 3.5;
            bands[5].q = 2.2;
            ch0.eq_bands = bands.to_vec();
        }

        save_config(&path, &cfg).expect("save_config failed");
        let loaded = load_config(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.active_profile, "VOICE");
        assert_eq!(loaded.mic_device_id.as_deref(), Some("mic-dev-123"));
        assert!(loaded.channel_metas[4].enabled);
        let loaded_ch0 = &loaded.profiles["VOICE"].channels["ch-0"];
        assert!(loaded_ch0.eq_enabled);
        assert!((loaded_ch0.eq_preamp_db - 1.5).abs() < 1e-5);
        let resolved = loaded_ch0.resolved_eq_bands();
        assert_eq!(resolved[0].kind, audio_dsp::EqFilterKind::HighPass);
        assert!((resolved[0].freq_hz - 100.0).abs() < 1e-4);
        assert!((resolved[5].freq_hz - 1_450.0).abs() < 1e-4);
        assert!((resolved[5].gain_db - 3.5).abs() < 1e-4);
        assert!((resolved[5].q - 2.2).abs() < 1e-4);
        assert_eq!(
            loaded.channel_app_names.get("ch-2").map(String::as_str),
            Some("Discord.exe")
        );
    }

    #[test]
    fn legacy_config_without_v6_fields_loads_with_defaults() {
        let path = unique_test_path("legacy");
        let legacy_json = r#"{
          "activeProfile": "GAME",
          "profiles": {
            "GAME": {
              "channels": {
                "ch-0": { "streamGain": 0.8, "monitorGain": 0.7, "streamMute": false, "monitorMute": false, "solo": false }
              },
              "masterMonitorGain": 0.83,
              "masterStreamGain": 0.83,
              "masterMonitorMute": false,
              "masterStreamMute": false
            }
          },
          "micDeviceId": "mic-legacy",
          "channelAppNames": { "ch-1": "Game.exe" },
          "monitorDeviceId": null,
          "streamDeviceId": "str-legacy"
        }"#;
        fs::write(&path, legacy_json).expect("write failed");
        let loaded = load_config(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.active_profile, "GAME");
        assert_eq!(loaded.mic_device_id.as_deref(), Some("mic-legacy"));
        assert_eq!(loaded.channel_metas.len(), MAX_CHANNELS);
        assert_eq!(loaded.channel_metas[1].auto_game, Some(true));
        assert_eq!(loaded.channel_metas[2].auto_game, Some(false));
        assert!(loaded.profiles["GAME"].master_limiter);
        assert!(!loaded.profiles["GAME"].mic_hpf);
        assert!(!loaded.profiles["GAME"].resolved_mic_dsp().rnnoise.enabled);
        assert!(!loaded.profiles["GAME"].channels["ch-0"].linked);
        assert!(!loaded.profiles["GAME"].channels["ch-0"].duck_enabled);
        assert!((loaded.profiles["GAME"].channels["ch-0"].duck_amount_db - (-10.0)).abs() < 1e-4);
        assert!(loaded.vst_scan_paths.is_empty());
        assert!(loaded.channel_vsts.is_empty());
        assert!(loaded.custom_eq_presets.is_empty());
        assert!(!loaded.profiles["GAME"].channels["ch-0"].eq_enabled);
        assert_eq!(
            loaded.profiles["GAME"].channels["ch-0"].resolved_eq_bands(),
            default_eq_bands()
        );
    }

    #[test]
    fn voice_fx_ducking_and_vst_config_roundtrip() {
        let path = unique_test_path("voicefx-vst");
        let mut cfg = LunamixConfig::default();
        cfg.vst_scan_paths.push(r"D:\Audio\VST3".to_string());
        cfg.channel_vsts.insert(
            "ch-0".to_string(),
            vec![SavedVstSlotConfig {
                path: r"D:\Audio\VST3\DeNoise.vst3".to_string(),
                format: audio_vst_win::VstFormat::Vst3,
                bypassed: false,
                params: vec![(0, 0.75)],
                state_hex: None,
            }],
        );
        if let Some(stream_prof) = cfg.profiles.get_mut("STREAM") {
            let mut dsp = MicDspParams::default();
            dsp.rnnoise.enabled = true;
            dsp.compressor.enabled = true;
            dsp.compressor.makeup_db = 12.0;
            stream_prof.mic_dsp = Some(dsp);
            if let Some(ch1) = stream_prof.channels.get_mut("ch-1") {
                ch1.duck_enabled = true;
                ch1.duck_amount_db = -14.0;
            }
        }

        save_config(&path, &cfg).expect("save failed");
        let loaded = load_config(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.vst_scan_paths, vec![r"D:\Audio\VST3"]);
        assert_eq!(loaded.channel_vsts["ch-0"].len(), 1);
        assert!(loaded.profiles["STREAM"].resolved_mic_dsp().rnnoise.enabled);
        assert!((loaded.profiles["STREAM"].resolved_mic_dsp().compressor.makeup_db - 12.0).abs() < 1e-4);
        assert!(loaded.profiles["STREAM"].channels["ch-1"].duck_enabled);
        assert!((loaded.profiles["STREAM"].channels["ch-1"].duck_amount_db - (-14.0)).abs() < 1e-4);
    }

    #[test]
    fn auto_game_config_roundtrip_preserves_explicit_false() {
        let path = unique_test_path("autogame");
        let mut cfg = LunamixConfig::default();
        assert_eq!(cfg.channel_metas[1].auto_game, Some(true));
        cfg.channel_metas[1].auto_game = Some(false);

        save_config(&path, &cfg).expect("save failed");
        let loaded = load_config(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.channel_metas[1].auto_game, Some(false));
    }

    #[test]
    fn custom_eq_presets_roundtrip_preserves_and_sanitizes() {
        let path = unique_test_path("eq-presets");
        let mut cfg = LunamixConfig::default();
        let mut bands = default_eq_bands();
        bands[0].gain_db = 24.0;
        bands[1].freq_hz = 2.0;
        bands[2].q = 99.0;
        cfg.custom_eq_presets.push(SavedEqPreset {
            id: String::new(),
            name: "  vocal   crisp extra long  ".to_string(),
            enabled: true,
            preamp_db: -30.0,
            bands: bands.to_vec(),
        });
        cfg.custom_eq_presets.push(SavedEqPreset {
            id: "dup".to_string(),
            name: "VOCAL CRISP EXTR".to_string(),
            enabled: false,
            preamp_db: 3.0,
            bands: default_eq_bands().to_vec(),
        });

        save_config(&path, &cfg).expect("save failed");
        let loaded = load_config(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.custom_eq_presets.len(), 1);
        assert_eq!(loaded.custom_eq_presets[0].name, "VOCAL CRISP EXTR");
        assert_eq!(loaded.custom_eq_presets[0].id, "vocal-crisp-extr");
        assert!(!loaded.custom_eq_presets[0].enabled);
        assert!((loaded.custom_eq_presets[0].preamp_db - 3.0).abs() < 1e-4);

        let mut bands_bad = default_eq_bands();
        bands_bad[0].gain_db = 24.0;
        bands_bad[1].freq_hz = 2.0;
        bands_bad[2].q = 99.0;
        let clamped = SavedEqPreset::from_params(
            "clamped".to_string(),
            "CLAMPED".to_string(),
            &ChannelEqParams {
                enabled: true,
                preamp_db: -30.0,
                bands: bands_bad,
            },
        );
        assert!((clamped.preamp_db - EQ_MIN_GAIN_DB).abs() < 1e-4);
        assert!((clamped.bands[0].gain_db - EQ_MAX_GAIN_DB).abs() < 1e-4);
        assert!((clamped.bands[1].freq_hz - EQ_MIN_FREQ_HZ).abs() < 1e-4);
        assert!((clamped.bands[2].q - EQ_MAX_Q).abs() < 1e-4);
    }

    #[test]
    fn corrupt_json_falls_back_to_default() {
        let path = unique_test_path("corrupt");
        fs::write(&path, "{ invalid json !!!").expect("write failed");
        let loaded = load_config(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded.active_profile, "STREAM");
        assert!(loaded.profiles.contains_key("GAME"));
    }
}
