export type MixBus = 'monitor' | 'stream';
export type ChannelKind = 'mic' | 'app';

export interface AppSession {
  pid: number;
  processName: string;
  displayName: string;
  assignedChannelId: string | null;
  isActive: boolean;
}

export interface AudioDeviceInfo {
  id: string;
  name: string;
  isDefault: boolean;
  isVirtual: boolean;
}

export type EqFilterKind = 'lowshelf' | 'peak' | 'highshelf' | 'highpass' | 'lowpass';

export interface EqBandParams {
  enabled: boolean;
  kind: EqFilterKind;
  freqHz: number;
  gainDb: number;
  q: number;
}

export interface ChannelEqParams {
  enabled: boolean;
  preampDb: number;
  bands: EqBandParams[];
}

export interface RnnoiseParams {
  enabled: boolean;
  strength: number;
  vadThreshold: number;
}

export interface CompressorParams {
  enabled: boolean;
  thresholdDb: number;
  ratio: number;
  attackMs: number;
  releaseMs: number;
  makeupDb: number;
}

export interface DeEsserParams {
  enabled: boolean;
  freqHz: number;
  thresholdDb: number;
  maxReductionDb: number;
}

export interface MicLimiterParams {
  enabled: boolean;
  ceilingDb: number;
}

export interface MicDspParams {
  hpfEnabled: boolean;
  hpfFreqHz: number;
  rnnoise: RnnoiseParams;
  gateEnabled: boolean;
  gateThresholdDb: number;
  gateReleaseMs: number;
  deesser: DeEsserParams;
  compressor: CompressorParams;
  limiter: MicLimiterParams;
}

export type VstFormat = 'vst3' | 'vst2';

export interface DiscoveredVstPlugin {
  path: string;
  name: string;
  vendor: string;
  format: VstFormat;
}

export interface VstParamInfo {
  id: number;
  name: string;
  units: string;
  value: number;
  defaultValue: number;
  displayValue: string;
  stepCount: number;
}

export interface VstSlotSnapshot {
  slotId: number;
  name: string;
  path: string;
  format: VstFormat;
  bypassed: boolean;
  hasNativeGui: boolean;
  guiOpen: boolean;
  params: VstParamInfo[];
}

export interface ChannelState {
  id: string;
  index: number;
  kind: ChannelKind;
  label: string;
  assignedPid: number | null;
  assignedAppName: string | null;
  savedAppName: string | null;
  assignedDeviceId: string | null;
  assignedDeviceName: string | null;
  streamGain: number;
  monitorGain: number;
  streamMute: boolean;
  monitorMute: boolean;
  solo: boolean;
  linked: boolean;
  autoGame: boolean;
  duckEnabled: boolean;
  duckAmountDb: number;
  eqEnabled: boolean;
  eqPreampDb: number;
  eqBands: EqBandParams[];
  vstSlots: VstSlotSnapshot[];
}

export interface MasterBusState {
  bus: MixBus;
  meterIndex: number;
  gain: number;
  muted: boolean;
  deviceId: string | null;
  deviceName: string;
}

export interface EngineStatus {
  sampleRate: number;
  blockFrames: number;
  latencyMs: number;
  bitDepth: string;
  running: boolean;
  xrunCount: number;
}

export interface CustomEqPreset {
  id: string;
  name: string;
  enabled: boolean;
  preampDb: number;
  bands: EqBandParams[];
}

export interface EngineSnapshot {
  activeProfile: string;
  profiles: string[];
  channels: ChannelState[];
  masterMonitor: MasterBusState;
  masterStream: MasterBusState;
  micHpf: boolean;
  micGate: boolean;
  micDsp: MicDspParams;
  masterLimiter: boolean;
  canAddChannel: boolean;
  autoStart: boolean;
  vstScanPaths: string[];
  customEqPresets: CustomEqPreset[];
  status: EngineStatus;
}

/** Packed meter row: [channelIdx, peakL, peakR, isClipping (0 | 1)] */
export type MeterTuple = [number, number, number, number];
export type MeterUpdatePayload = MeterTuple[];

export const MIN_GAIN_DB = -60.0;
export const MAX_GAIN_DB = 12.0;
export const UNITY_GAIN_NORM = 60.0 / 72.0;
export const CLIP_THRESHOLD_DB = -0.5;
export const MAX_CHANNELS = 8;
export const MONITOR_MASTER_METER_IDX = 8;
export const STREAM_MASTER_METER_IDX = 9;
export const TOTAL_METER_SLOTS = 10;

export const EQ_BAND_COUNT = 10;
export const EQ_MIN_GAIN_DB = -12.0;
export const EQ_MAX_GAIN_DB = 12.0;
export const EQ_MIN_FREQ_HZ = 20.0;
export const EQ_MAX_FREQ_HZ = 18000.0;
export const EQ_MIN_Q = 0.3;
export const EQ_MAX_Q = 8.0;
export const EQ_SPECTRUM_BINS = 32;
export const EQ_BAND_FREQS = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000] as const;

export function createDefaultEqBands(): EqBandParams[] {
  return EQ_BAND_FREQS.map((freqHz, idx) => ({
    enabled: true,
    kind:
      idx === 0
        ? 'lowshelf'
        : idx === EQ_BAND_COUNT - 1
          ? 'highshelf'
          : 'peak',
    freqHz,
    gainDb: 0,
    q: idx === 0 || idx === EQ_BAND_COUNT - 1 ? Math.SQRT1_2 : 1.4,
  }));
}

export function createDefaultMicDsp(): MicDspParams {
  return {
    hpfEnabled: false,
    hpfFreqHz: 80,
    rnnoise: {
      enabled: false,
      strength: 1.0,
      vadThreshold: 0.0,
    },
    gateEnabled: false,
    gateThresholdDb: -45,
    gateReleaseMs: 150,
    deesser: {
      enabled: false,
      freqHz: 6500,
      thresholdDb: -22,
      maxReductionDb: 5,
    },
    compressor: {
      enabled: false,
      thresholdDb: -20,
      ratio: 4.0,
      attackMs: 8,
      releaseMs: 120,
      makeupDb: 6,
    },
    limiter: {
      enabled: false,
      ceilingDb: -1.0,
    },
  };
}

export function normalizedToDb(norm: number): number {
  if (!Number.isFinite(norm) || norm <= 1e-6) {
    return Number.NEGATIVE_INFINITY;
  }
  const clamped = Math.min(1.0, Math.max(0.0, norm));
  return MIN_GAIN_DB + clamped * (MAX_GAIN_DB - MIN_GAIN_DB);
}

export function formatNormalizedDb(norm: number): string {
  const db = normalizedToDb(norm);
  if (!Number.isFinite(db)) {
    return '-INF';
  }
  const sign = db > 0.05 ? '+' : '';
  return `${sign}${db.toFixed(1)}`;
}
