import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { useCallback, useEffect, useRef, useState } from 'react';
import {
  type AppSession,
  type AudioDeviceInfo,
  type ChannelEqParams,
  type CustomEqPreset,
  type DiscoveredVstPlugin,
  EQ_BAND_COUNT,
  EQ_MAX_FREQ_HZ,
  EQ_MAX_GAIN_DB,
  EQ_MAX_Q,
  EQ_MIN_FREQ_HZ,
  EQ_MIN_GAIN_DB,
  EQ_MIN_Q,
  EQ_SPECTRUM_BINS,
  type EngineSnapshot,
  type MeterUpdatePayload,
  type MicDspParams,
  type MixBus,
  MONITOR_MASTER_METER_IDX,
  STREAM_MASTER_METER_IDX,
  TOTAL_METER_SLOTS,
  UNITY_GAIN_NORM,
  createDefaultEqBands,
  createDefaultMicDsp,
} from '../types/ipc';

const DEFAULT_SNAPSHOT: EngineSnapshot = {
  activeProfile: 'STREAM',
  profiles: ['STREAM', 'GAME', 'VOICE'],
  micHpf: false,
  micGate: false,
  micDsp: createDefaultMicDsp(),
  masterLimiter: true,
  canAddChannel: true,
  autoStart: false,
  vstScanPaths: [],
  customEqPresets: [],
  channels: [
    {
      id: 'ch-0',
      index: 0,
      kind: 'mic',
      label: 'MIC',
      assignedPid: null,
      assignedAppName: null,
      savedAppName: null,
      assignedDeviceId: null,
      assignedDeviceName: null,
      streamGain: UNITY_GAIN_NORM,
      monitorGain: UNITY_GAIN_NORM,
      streamMute: false,
      monitorMute: false,
      solo: false,
      linked: false,
      autoGame: false,
      duckEnabled: false,
      duckAmountDb: -10,
      eqEnabled: false,
      eqPreampDb: 0,
      eqBands: createDefaultEqBands(),
      vstSlots: [],
    },
    {
      id: 'ch-1',
      index: 1,
      kind: 'app',
      label: 'GAME',
      assignedPid: null,
      assignedAppName: null,
      savedAppName: null,
      assignedDeviceId: null,
      assignedDeviceName: null,
      streamGain: UNITY_GAIN_NORM,
      monitorGain: UNITY_GAIN_NORM,
      streamMute: false,
      monitorMute: false,
      solo: false,
      linked: false,
      autoGame: true,
      duckEnabled: false,
      duckAmountDb: -10,
      eqEnabled: false,
      eqPreampDb: 0,
      eqBands: createDefaultEqBands(),
      vstSlots: [],
    },
    {
      id: 'ch-2',
      index: 2,
      kind: 'app',
      label: 'DISCORD',
      assignedPid: null,
      assignedAppName: null,
      savedAppName: null,
      assignedDeviceId: null,
      assignedDeviceName: null,
      streamGain: UNITY_GAIN_NORM,
      monitorGain: UNITY_GAIN_NORM,
      streamMute: false,
      monitorMute: false,
      solo: false,
      linked: false,
      autoGame: false,
      duckEnabled: false,
      duckAmountDb: -10,
      eqEnabled: false,
      eqPreampDb: 0,
      eqBands: createDefaultEqBands(),
      vstSlots: [],
    },
    {
      id: 'ch-3',
      index: 3,
      kind: 'app',
      label: 'MUSIC',
      assignedPid: null,
      assignedAppName: null,
      savedAppName: null,
      assignedDeviceId: null,
      assignedDeviceName: null,
      streamGain: UNITY_GAIN_NORM,
      monitorGain: UNITY_GAIN_NORM,
      streamMute: false,
      monitorMute: false,
      solo: false,
      linked: false,
      autoGame: false,
      duckEnabled: false,
      duckAmountDb: -10,
      eqEnabled: false,
      eqPreampDb: 0,
      eqBands: createDefaultEqBands(),
      vstSlots: [],
    },
  ],
  masterMonitor: {
    bus: 'monitor',
    meterIndex: MONITOR_MASTER_METER_IDX,
    gain: UNITY_GAIN_NORM,
    muted: false,
    deviceId: null,
    deviceName: 'SYSTEM DEFAULT',
  },
  masterStream: {
    bus: 'stream',
    meterIndex: STREAM_MASTER_METER_IDX,
    gain: UNITY_GAIN_NORM,
    muted: false,
    deviceId: null,
    deviceName: 'UNASSIGNED (SELECT VIRTUAL CABLE)',
  },
  status: {
    sampleRate: 48000,
    blockFrames: 480,
    latencyMs: 10.0,
    bitDepth: '32-BIT FLOAT',
    running: false,
    xrunCount: 0,
  },
};

const SAVE_DEBOUNCE_MS = 350;

function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export interface UseAudioEngineResult {
  snapshot: EngineSnapshot;
  sessions: AppSession[];
  devices: AudioDeviceInfo[];
  inputDevices: AudioDeviceInfo[];
  metersRef: React.RefObject<Float32Array>;
  spectrumRef: React.RefObject<Float32Array>;
  micFxTelemetryRef: React.RefObject<Float32Array>;
  isConnected: boolean;
  refreshSessions: () => Promise<void>;
  refreshDevices: () => Promise<void>;
  assignApp: (pid: number, channelId: string) => Promise<void>;
  setChannelAutoGame: (channelId: string, enabled: boolean) => Promise<void>;
  assignMic: (channelId: string, deviceId: string | null) => Promise<void>;
  selectProfile: (profileName: string) => Promise<void>;
  setChannelGain: (channelId: string, bus: MixBus, normalizedValue: number) => void;
  setChannelMute: (channelId: string, bus: MixBus, muted: boolean) => void;
  setChannelSolo: (channelId: string, solo: boolean) => void;
  setChannelLink: (channelId: string, linked: boolean) => void;
  setChannelDucking: (channelId: string, enabled: boolean, amountDb: number) => void;
  setChannelEq: (
    channelId: string,
    eq: ChannelEqParams,
    saveImmediately?: boolean,
  ) => void;
  setEqInspectChannel: (channelId: string | null) => void;
  saveCustomEqPreset: (name: string, eq: ChannelEqParams) => Promise<void>;
  deleteCustomEqPreset: (presetId: string) => Promise<void>;
  setMicDsp: (hpfEnabled: boolean, gateEnabled: boolean) => void;
  setMicVoiceFx: (dsp: MicDspParams, saveImmediately?: boolean) => void;
  setMicFxInspect: (enabled: boolean) => void;
  setMasterLimiter: (enabled: boolean) => void;
  addChannel: (label?: string) => Promise<void>;
  removeChannel: (channelId: string) => Promise<void>;
  renameChannel: (channelId: string, label: string) => Promise<void>;
  setMasterGain: (bus: MixBus, normalizedValue: number) => void;
  setMasterMute: (bus: MixBus, muted: boolean) => void;
  setOutputDevice: (bus: MixBus, deviceId: string | null) => Promise<void>;
  setAutoStart: (enabled: boolean) => Promise<void>;
  scanVstPlugins: () => Promise<DiscoveredVstPlugin[]>;
  addVstScanPath: (path: string | null) => Promise<string[]>;
  removeVstScanPath: (path: string) => Promise<string[]>;
  loadVstPlugin: (channelId: string, path: string) => Promise<void>;
  pickAndLoadVstPlugin: (channelId: string) => Promise<void>;
  removeVstPlugin: (channelId: string, slotId: number) => Promise<void>;
  moveVstPlugin: (channelId: string, slotId: number, direction: number) => Promise<void>;
  setVstBypass: (channelId: string, slotId: number, bypassed: boolean) => Promise<void>;
  setVstParameter: (
    channelId: string,
    slotId: number,
    paramId: number,
    value: number,
  ) => Promise<string>;
  openVstEditor: (slotId: number) => Promise<void>;
  closeVstEditor: (slotId: number) => Promise<void>;
}

function sanitizeEqParams(eq: ChannelEqParams): ChannelEqParams {
  const defaults = createDefaultEqBands();
  const preampDb = Number.isFinite(eq.preampDb)
    ? Math.min(EQ_MAX_GAIN_DB, Math.max(EQ_MIN_GAIN_DB, eq.preampDb))
    : 0;
  const bands = Array.from({ length: EQ_BAND_COUNT }, (_, idx) => {
    const src = eq.bands[idx] ?? defaults[idx];
    return {
      enabled: Boolean(src.enabled),
      kind: src.kind,
      freqHz: Number.isFinite(src.freqHz)
        ? Math.min(EQ_MAX_FREQ_HZ, Math.max(EQ_MIN_FREQ_HZ, src.freqHz))
        : defaults[idx].freqHz,
      gainDb: Number.isFinite(src.gainDb)
        ? Math.min(EQ_MAX_GAIN_DB, Math.max(EQ_MIN_GAIN_DB, src.gainDb))
        : 0,
      q: Number.isFinite(src.q)
        ? Math.min(EQ_MAX_Q, Math.max(EQ_MIN_Q, src.q))
        : defaults[idx].q,
    };
  });
  return {
    enabled: Boolean(eq.enabled),
    preampDb,
    bands,
  };
}

export function useAudioEngine(): UseAudioEngineResult {
  const [snapshot, setSnapshot] = useState<EngineSnapshot>(DEFAULT_SNAPSHOT);
  const [sessions, setSessions] = useState<AppSession[]>([]);
  const [devices, setDevices] = useState<AudioDeviceInfo[]>([]);
  const [inputDevices, setInputDevices] = useState<AudioDeviceInfo[]>([]);
  const [isConnected, setIsConnected] = useState<boolean>(false);

  // Stride 4 per meter slot: [peakL, peakR, isClipping, timestampMs]
  const metersRef = useRef<Float32Array>(new Float32Array(TOTAL_METER_SLOTS * 4));
  const spectrumRef = useRef<Float32Array>(new Float32Array(EQ_SPECTRUM_BINS));
  // [compGrDb, rnnoiseVadProb]
  const micFxTelemetryRef = useRef<Float32Array>(new Float32Array(2));
  const saveTimerRef = useRef<number | null>(null);
  const snapshotRef = useRef<EngineSnapshot>(snapshot);
  snapshotRef.current = snapshot;

  const scheduleProfileSave = useCallback(() => {
    if (!isTauriRuntime()) return;
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
    }
    saveTimerRef.current = window.setTimeout(() => {
      saveTimerRef.current = null;
      void invoke('save_profile_state');
    }, SAVE_DEBOUNCE_MS);
  }, []);

  const refreshSessions = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const [list, updated] = await Promise.all([
        invoke<AppSession[]>('get_audio_sessions'),
        invoke<EngineSnapshot>('get_initial_state'),
      ]);
      setSessions(list);
      setSnapshot(updated);
    } catch {
      // Keep last known sessions if enumeration transiently fails.
    }
  }, []);

  const refreshDevices = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const [outList, inList] = await Promise.all([
        invoke<AudioDeviceInfo[]>('get_output_devices'),
        invoke<AudioDeviceInfo[]>('get_input_devices'),
      ]);
      setDevices(outList);
      setInputDevices(inList);
    } catch {
      // Keep last known device lists on transient failure.
    }
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }

    let cancelled = false;
    let unlistenMeters: (() => void) | undefined;
    let unlistenSpectrum: (() => void) | undefined;
    let unlistenMicFx: (() => void) | undefined;
    let unlistenDevices: (() => void) | undefined;
    let unlistenState: (() => void) | undefined;

    const init = async () => {
      try {
        const [initial, initialSessions, initialOutDevices, initialInDevices] =
          await Promise.all([
            invoke<EngineSnapshot>('get_initial_state'),
            invoke<AppSession[]>('get_audio_sessions'),
            invoke<AudioDeviceInfo[]>('get_output_devices'),
            invoke<AudioDeviceInfo[]>('get_input_devices'),
          ]);
        if (cancelled) return;
        setSnapshot(initial);
        setSessions(initialSessions);
        setDevices(initialOutDevices);
        setInputDevices(initialInDevices);
        setIsConnected(true);
      } catch {
        if (!cancelled) {
          setIsConnected(false);
        }
      }

      unlistenMeters = await listen<MeterUpdatePayload>('meter-update', (event) => {
        const buf = metersRef.current;
        const now = performance.now();
        for (const [idx, peakL, peakR, isClipping] of event.payload) {
          if (idx >= 0 && idx < TOTAL_METER_SLOTS) {
            const base = idx * 4;
            buf[base] = peakL;
            buf[base + 1] = peakR;
            buf[base + 2] = isClipping;
            buf[base + 3] = now;
          }
        }
      });

      unlistenSpectrum = await listen<number[]>('eq-spectrum', (event) => {
        const buf = spectrumRef.current;
        const src = event.payload;
        const n = Math.min(EQ_SPECTRUM_BINS, src.length);
        for (let i = 0; i < n; i++) {
          buf[i] = src[i] ?? 0;
        }
      });

      unlistenMicFx = await listen<[number, number]>('mic-fx-telemetry', (event) => {
        const buf = micFxTelemetryRef.current;
        buf[0] = event.payload[0] ?? 0;
        buf[1] = event.payload[1] ?? 0;
      });

      unlistenDevices = await listen('devices-changed', () => {
        void refreshDevices();
        void refreshSessions();
      });

      unlistenState = await listen('state-changed', () => {
        void refreshSessions();
      });
    };

    void init();

    return () => {
      cancelled = true;
      if (saveTimerRef.current !== null) {
        window.clearTimeout(saveTimerRef.current);
      }
      if (unlistenMeters) unlistenMeters();
      if (unlistenSpectrum) unlistenSpectrum();
      if (unlistenMicFx) unlistenMicFx();
      if (unlistenDevices) unlistenDevices();
      if (unlistenState) unlistenState();
    };
  }, [refreshDevices, refreshSessions]);

  const assignApp = useCallback(
    async (pid: number, channelId: string) => {
      if (!isTauriRuntime()) {
        setSnapshot((prev) => ({
          ...prev,
          channels: prev.channels.map((ch) =>
            ch.id === channelId
              ? {
                  ...ch,
                  autoGame: false,
                  assignedPid: pid > 0 ? pid : null,
                  assignedAppName: pid > 0 ? `PID ${pid}` : null,
                }
              : ch.assignedPid === pid
                ? { ...ch, assignedPid: null, assignedAppName: null }
                : ch,
          ),
        }));
        return;
      }

      const updated = await invoke<EngineSnapshot>('assign_app_to_channel', {
        pid,
        channelId,
      });
      setSnapshot(updated);
      await refreshSessions();
    },
    [refreshSessions],
  );

  const setChannelAutoGame = useCallback(
    async (channelId: string, enabled: boolean) => {
      if (!isTauriRuntime()) {
        setSnapshot((prev) => ({
          ...prev,
          channels: prev.channels.map((ch) =>
            ch.id === channelId
              ? {
                  ...ch,
                  autoGame: enabled,
                  savedAppName: enabled ? null : ch.savedAppName,
                }
              : ch,
          ),
        }));
        return;
      }

      const updated = await invoke<EngineSnapshot>('set_channel_auto_game', {
        channelId,
        enabled,
      });
      setSnapshot(updated);
      await refreshSessions();
    },
    [refreshSessions],
  );

  const assignMic = useCallback(
    async (channelId: string, deviceId: string | null) => {
      if (!isTauriRuntime()) {
        setSnapshot((prev) => ({
          ...prev,
          channels: prev.channels.map((ch) =>
            ch.id === channelId
              ? {
                  ...ch,
                  assignedDeviceId: deviceId,
                  assignedDeviceName:
                    inputDevices.find((d) => d.id === deviceId)?.name ?? null,
                }
              : ch,
          ),
        }));
        return;
      }

      const updated = await invoke<EngineSnapshot>('assign_mic_to_channel', {
        channelId,
        deviceId,
      });
      setSnapshot(updated);
    },
    [inputDevices],
  );

  const selectProfile = useCallback(async (profileName: string) => {
    if (!isTauriRuntime()) {
      setSnapshot((prev) => ({ ...prev, activeProfile: profileName }));
      return;
    }
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    const updated = await invoke<EngineSnapshot>('select_profile', {
      profileName,
    });
    setSnapshot(updated);
  }, []);

  const setChannelGain = useCallback(
    (channelId: string, bus: MixBus, normalizedValue: number) => {
      const clamped = Math.min(1, Math.max(0, normalizedValue));
      const isLinked =
        snapshotRef.current.channels.find((ch) => ch.id === channelId)?.linked ??
        false;

      setSnapshot((prev) => ({
        ...prev,
        channels: prev.channels.map((ch) => {
          if (ch.id !== channelId) return ch;
          if (ch.linked) {
            return { ...ch, streamGain: clamped, monitorGain: clamped };
          }
          return bus === 'stream'
            ? { ...ch, streamGain: clamped }
            : { ...ch, monitorGain: clamped };
        }),
      }));

      if (isTauriRuntime()) {
        if (isLinked) {
          void invoke('set_channel_gain', {
            channelId,
            bus: 'stream',
            normalizedValue: clamped,
          });
          void invoke('set_channel_gain', {
            channelId,
            bus: 'monitor',
            normalizedValue: clamped,
          });
        } else {
          void invoke('set_channel_gain', {
            channelId,
            bus,
            normalizedValue: clamped,
          });
        }
        scheduleProfileSave();
      }
    },
    [scheduleProfileSave],
  );

  const setChannelMute = useCallback(
    (channelId: string, bus: MixBus, muted: boolean) => {
      setSnapshot((prev) => ({
        ...prev,
        channels: prev.channels.map((ch) =>
          ch.id === channelId
            ? bus === 'stream'
              ? { ...ch, streamMute: muted }
              : { ...ch, monitorMute: muted }
            : ch,
        ),
      }));
      if (isTauriRuntime()) {
        void invoke('set_channel_mute', { channelId, bus, muted });
      }
    },
    [],
  );

  const setChannelSolo = useCallback((channelId: string, solo: boolean) => {
    setSnapshot((prev) => ({
      ...prev,
      channels: prev.channels.map((ch) =>
        ch.id === channelId ? { ...ch, solo } : ch,
      ),
    }));
    if (isTauriRuntime()) {
      void invoke('set_channel_solo', { channelId, solo });
    }
  }, []);

  const setChannelLink = useCallback((channelId: string, linked: boolean) => {
    setSnapshot((prev) => ({
      ...prev,
      channels: prev.channels.map((ch) =>
        ch.id === channelId ? { ...ch, linked } : ch,
      ),
    }));
    if (isTauriRuntime()) {
      void invoke('set_channel_link', { channelId, linked });
    }
  }, []);

  const setChannelDucking = useCallback(
    (channelId: string, enabled: boolean, amountDb: number) => {
      const clampedDb = Math.min(-3, Math.max(-24, amountDb));
      setSnapshot((prev) => ({
        ...prev,
        channels: prev.channels.map((ch) =>
          ch.id === channelId
            ? { ...ch, duckEnabled: enabled, duckAmountDb: clampedDb }
            : ch,
        ),
      }));
      if (isTauriRuntime()) {
        void invoke('set_channel_ducking', {
          channelId,
          enabled,
          amountDb: clampedDb,
        });
      }
    },
    [],
  );

  const setChannelEq = useCallback(
    (
      channelId: string,
      eq: ChannelEqParams,
      saveImmediately = false,
    ) => {
      const sanitizedEq = sanitizeEqParams(eq);

      setSnapshot((prev) => ({
        ...prev,
        channels: prev.channels.map((ch) =>
          ch.id === channelId
            ? {
                ...ch,
                eqEnabled: sanitizedEq.enabled,
                eqPreampDb: sanitizedEq.preampDb,
                eqBands: sanitizedEq.bands,
              }
            : ch,
        ),
      }));
      if (isTauriRuntime()) {
        void invoke('set_channel_eq', {
          channelId,
          eq: sanitizedEq,
        });
        if (saveImmediately) {
          if (saveTimerRef.current !== null) {
            window.clearTimeout(saveTimerRef.current);
            saveTimerRef.current = null;
          }
          void invoke('save_profile_state');
        } else {
          scheduleProfileSave();
        }
      }
    },
    [scheduleProfileSave],
  );

  const setEqInspectChannel = useCallback((channelId: string | null) => {
    if (channelId === null) {
      spectrumRef.current.fill(0);
    }
    if (isTauriRuntime()) {
      void invoke('set_eq_inspect_channel', { channelId });
    }
  }, []);

  const saveCustomEqPreset = useCallback(
    async (name: string, eq: ChannelEqParams) => {
      const cleanName = name.trim().replace(/\s+/g, ' ').slice(0, 16).trim().toUpperCase();
      if (!cleanName) {
        throw new Error('PRESET NAME REQUIRED');
      }
      const sanitizedEq = sanitizeEqParams(eq);
      if (!isTauriRuntime()) {
        const slug =
          cleanName
            .toLowerCase()
            .replace(/[^a-z0-9]+/g, '-')
            .replace(/^-+|-+$/g, '') || 'preset';
        setSnapshot((prev) => {
          const existing = prev.customEqPresets.find((p) => p.name === cleanName);
          if (existing) {
            return {
              ...prev,
              customEqPresets: prev.customEqPresets.map((p) =>
                p.id === existing.id ? { ...p, ...sanitizedEq } : p,
              ),
            };
          }
          const nextPreset: CustomEqPreset = {
            id: slug,
            name: cleanName,
            ...sanitizedEq,
          };
          return {
            ...prev,
            customEqPresets: [...prev.customEqPresets.slice(0, 23), nextPreset],
          };
        });
        return;
      }
      const updated = await invoke<EngineSnapshot>('save_custom_eq_preset', {
        name: cleanName,
        eq: sanitizedEq,
      });
      setSnapshot(updated);
    },
    [],
  );

  const deleteCustomEqPreset = useCallback(async (presetId: string) => {
    if (!isTauriRuntime()) {
      setSnapshot((prev) => ({
        ...prev,
        customEqPresets: prev.customEqPresets.filter((p) => p.id !== presetId),
      }));
      return;
    }
    const updated = await invoke<EngineSnapshot>('delete_custom_eq_preset', {
      presetId,
    });
    setSnapshot(updated);
  }, []);

  const setMicDsp = useCallback((hpfEnabled: boolean, gateEnabled: boolean) => {
    setSnapshot((prev) => ({
      ...prev,
      micHpf: hpfEnabled,
      micGate: gateEnabled,
      micDsp: {
        ...prev.micDsp,
        hpfEnabled,
        gateEnabled,
      },
    }));
    if (isTauriRuntime()) {
      void invoke('set_mic_dsp', { hpfEnabled, gateEnabled });
    }
  }, []);

  const setMicVoiceFx = useCallback(
    (dsp: MicDspParams, saveImmediately = true) => {
      setSnapshot((prev) => ({
        ...prev,
        micHpf: dsp.hpfEnabled,
        micGate: dsp.gateEnabled,
        micDsp: dsp,
      }));
      if (isTauriRuntime()) {
        void invoke('set_mic_voice_fx', { dsp });
        if (saveImmediately) {
          if (saveTimerRef.current !== null) {
            window.clearTimeout(saveTimerRef.current);
            saveTimerRef.current = null;
          }
          void invoke('save_profile_state');
        } else {
          scheduleProfileSave();
        }
      }
    },
    [scheduleProfileSave],
  );

  const setMicFxInspect = useCallback((enabled: boolean) => {
    if (!enabled) {
      micFxTelemetryRef.current.fill(0);
    }
    if (isTauriRuntime()) {
      void invoke('set_mic_fx_inspect', { enabled });
    }
  }, []);

  const setMasterLimiter = useCallback((enabled: boolean) => {
    setSnapshot((prev) => ({ ...prev, masterLimiter: enabled }));
    if (isTauriRuntime()) {
      void invoke('set_master_limiter', { enabled });
    }
  }, []);

  const addChannel = useCallback(async (label?: string) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<EngineSnapshot>('add_channel', {
      label: label ?? null,
    });
    setSnapshot(updated);
  }, []);

  const removeChannel = useCallback(async (channelId: string) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<EngineSnapshot>('remove_channel', {
      channelId,
    });
    setSnapshot(updated);
  }, []);

  const renameChannel = useCallback(async (channelId: string, label: string) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<EngineSnapshot>('rename_channel', {
      channelId,
      label,
    });
    setSnapshot(updated);
  }, []);

  const setMasterGain = useCallback(
    (bus: MixBus, normalizedValue: number) => {
      const clamped = Math.min(1, Math.max(0, normalizedValue));
      setSnapshot((prev) => ({
        ...prev,
        masterMonitor:
          bus === 'monitor'
            ? { ...prev.masterMonitor, gain: clamped }
            : prev.masterMonitor,
        masterStream:
          bus === 'stream'
            ? { ...prev.masterStream, gain: clamped }
            : prev.masterStream,
      }));
      if (isTauriRuntime()) {
        void invoke('set_master_gain', { bus, normalizedValue: clamped });
        scheduleProfileSave();
      }
    },
    [scheduleProfileSave],
  );

  const setMasterMute = useCallback((bus: MixBus, muted: boolean) => {
    setSnapshot((prev) => ({
      ...prev,
      masterMonitor:
        bus === 'monitor' ? { ...prev.masterMonitor, muted } : prev.masterMonitor,
      masterStream:
        bus === 'stream' ? { ...prev.masterStream, muted } : prev.masterStream,
    }));
    if (isTauriRuntime()) {
      void invoke('set_master_mute', { bus, muted });
    }
  }, []);

  const setOutputDevice = useCallback(
    async (bus: MixBus, deviceId: string | null) => {
      if (!isTauriRuntime()) {
        setSnapshot((prev) => {
          const found = devices.find((d) => d.id === deviceId);
          const name = found?.name ?? 'UNASSIGNED';
          return {
            ...prev,
            masterMonitor:
              bus === 'monitor'
                ? { ...prev.masterMonitor, deviceId, deviceName: name }
                : prev.masterMonitor,
            masterStream:
              bus === 'stream'
                ? { ...prev.masterStream, deviceId, deviceName: name }
                : prev.masterStream,
          };
        });
        return;
      }
      const updated = await invoke<EngineSnapshot>('set_output_device', {
        bus,
        deviceId,
      });
      setSnapshot(updated);
    },
    [devices],
  );

  const setAutoStart = useCallback(async (enabled: boolean) => {
    if (!isTauriRuntime()) {
      setSnapshot((prev) => ({ ...prev, autoStart: enabled }));
      return;
    }
    const actual = await invoke<boolean>('set_auto_start', { enabled });
    setSnapshot((prev) => ({ ...prev, autoStart: actual }));
  }, []);

  const scanVstPlugins = useCallback(async () => {
    if (!isTauriRuntime()) return [];
    return await invoke<DiscoveredVstPlugin[]>('scan_vst_plugins');
  }, []);

  const addVstScanPath = useCallback(async (path: string | null) => {
    if (!isTauriRuntime()) return [];
    const nextPaths = await invoke<string[]>('add_vst_scan_path', { path });
    setSnapshot((prev) => ({ ...prev, vstScanPaths: nextPaths }));
    return nextPaths;
  }, []);

  const removeVstScanPath = useCallback(async (path: string) => {
    if (!isTauriRuntime()) return [];
    const nextPaths = await invoke<string[]>('remove_vst_scan_path', { path });
    setSnapshot((prev) => ({ ...prev, vstScanPaths: nextPaths }));
    return nextPaths;
  }, []);

  const loadVstPlugin = useCallback(async (channelId: string, path: string) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<EngineSnapshot>('load_vst_plugin', {
      channelId,
      path,
    });
    setSnapshot(updated);
  }, []);

  const pickAndLoadVstPlugin = useCallback(async (channelId: string) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<EngineSnapshot | null>('pick_and_load_vst_plugin', {
      channelId,
    });
    if (updated) {
      setSnapshot(updated);
    }
  }, []);

  const removeVstPlugin = useCallback(async (channelId: string, slotId: number) => {
    if (!isTauriRuntime()) return;
    const updated = await invoke<EngineSnapshot>('remove_vst_plugin', {
      channelId,
      slotId,
    });
    setSnapshot(updated);
  }, []);

  const moveVstPlugin = useCallback(
    async (channelId: string, slotId: number, direction: number) => {
      if (!isTauriRuntime()) return;
      const updated = await invoke<EngineSnapshot>('move_vst_plugin', {
        channelId,
        slotId,
        direction,
      });
      setSnapshot(updated);
    },
    [],
  );

  const setVstBypass = useCallback(
    async (channelId: string, slotId: number, bypassed: boolean) => {
      if (!isTauriRuntime()) return;
      const updated = await invoke<EngineSnapshot>('set_vst_bypass', {
        channelId,
        slotId,
        bypassed,
      });
      setSnapshot(updated);
    },
    [],
  );

  const setVstParameter = useCallback(
    async (
      channelId: string,
      slotId: number,
      paramId: number,
      value: number,
    ) => {
      const clamped = Math.min(1, Math.max(0, value));
      setSnapshot((prev) => ({
        ...prev,
        channels: prev.channels.map((ch) =>
          ch.id !== channelId
            ? ch
            : {
                ...ch,
                vstSlots: ch.vstSlots.map((slot) =>
                  slot.slotId !== slotId
                    ? slot
                    : {
                        ...slot,
                        params: slot.params.map((p) =>
                          p.id === paramId ? { ...p, value: clamped } : p,
                        ),
                      },
                ),
              },
        ),
      }));
      if (!isTauriRuntime()) {
        return clamped.toFixed(2);
      }
      const displayValue = await invoke<string>('set_vst_parameter', {
        channelId,
        slotId,
        paramId,
        value: clamped,
      });
      setSnapshot((prev) => ({
        ...prev,
        channels: prev.channels.map((ch) =>
          ch.id !== channelId
            ? ch
            : {
                ...ch,
                vstSlots: ch.vstSlots.map((slot) =>
                  slot.slotId !== slotId
                    ? slot
                    : {
                        ...slot,
                        params: slot.params.map((p) =>
                          p.id === paramId
                            ? { ...p, value: clamped, displayValue }
                            : p,
                        ),
                      },
                ),
              },
        ),
      }));
      scheduleProfileSave();
      return displayValue;
    },
    [scheduleProfileSave],
  );

  const openVstEditor = useCallback(async (slotId: number) => {
    if (!isTauriRuntime()) return;
    await invoke('open_vst_editor', { slotId });
    const updated = await invoke<EngineSnapshot>('get_initial_state');
    setSnapshot(updated);
  }, []);

  const closeVstEditor = useCallback(async (slotId: number) => {
    if (!isTauriRuntime()) return;
    await invoke('close_vst_editor', { slotId });
    const updated = await invoke<EngineSnapshot>('get_initial_state');
    setSnapshot(updated);
  }, []);

  return {
    snapshot,
    sessions,
    devices,
    inputDevices,
    metersRef,
    spectrumRef,
    micFxTelemetryRef,
    isConnected,
    refreshSessions,
    refreshDevices,
    assignApp,
    setChannelAutoGame,
    assignMic,
    selectProfile,
    setChannelGain,
    setChannelMute,
    setChannelSolo,
    setChannelLink,
    setChannelDucking,
    setChannelEq,
    setEqInspectChannel,
    saveCustomEqPreset,
    deleteCustomEqPreset,
    setMicDsp,
    setMicVoiceFx,
    setMicFxInspect,
    setMasterLimiter,
    addChannel,
    removeChannel,
    renameChannel,
    setMasterGain,
    setMasterMute,
    setOutputDevice,
    setAutoStart,
    scanVstPlugins,
    addVstScanPath,
    removeVstScanPath,
    loadVstPlugin,
    pickAndLoadVstPlugin,
    removeVstPlugin,
    moveVstPlugin,
    setVstBypass,
    setVstParameter,
    openVstEditor,
    closeVstEditor,
  };
}
