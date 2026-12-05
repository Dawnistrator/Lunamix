import { useEffect, useRef, useState } from 'react';
import {
  type ChannelEqParams,
  type ChannelState,
  type CustomEqPreset,
  EQ_BAND_COUNT,
  EQ_BAND_FREQS,
  EQ_MAX_FREQ_HZ,
  EQ_MAX_GAIN_DB,
  EQ_MAX_Q,
  EQ_MIN_FREQ_HZ,
  EQ_MIN_GAIN_DB,
  EQ_MIN_Q,
  EQ_SPECTRUM_BINS,
  type EqBandParams,
  type EqFilterKind,
  createDefaultEqBands,
} from '../types/ipc';

export interface EqualizerModalProps {
  channel: ChannelState;
  sampleRate: number;
  spectrumRef: React.RefObject<Float32Array>;
  customPresets: CustomEqPreset[];
  onChangeEq: (
    channelId: string,
    eq: ChannelEqParams,
    saveImmediately?: boolean,
  ) => void;
  onInspectChannel: (channelId: string | null) => void;
  onSaveCustomPreset: (name: string, eq: ChannelEqParams) => Promise<void>;
  onDeleteCustomPreset: (presetId: string) => Promise<void>;
  onClose: () => void;
}

const CANVAS_WIDTH = 748;
const CANVAS_HEIGHT = 172;
const MIN_LOG_F = Math.log10(EQ_MIN_FREQ_HZ);
const MAX_LOG_F = Math.log10(20000);

const FILTER_TYPES: ReadonlyArray<{ kind: EqFilterKind; label: string; title: string }> = [
  { kind: 'lowshelf', label: 'LS', title: 'Low Shelf' },
  { kind: 'peak', label: 'PK', title: 'Peaking Bell' },
  { kind: 'highshelf', label: 'HS', title: 'High Shelf' },
  { kind: 'highpass', label: 'HP', title: 'High Pass Cut' },
  { kind: 'lowpass', label: 'LP', title: 'Low Pass Cut' },
];

interface EqPresetDef {
  label: string;
  enabled: boolean;
  preampDb: number;
  bands: EqBandParams[];
}

function buildPreset(
  label: string,
  enabled: boolean,
  preampDb: number,
  overrides: ReadonlyArray<Partial<EqBandParams>>,
): EqPresetDef {
  const base = createDefaultEqBands();
  return {
    label,
    enabled,
    preampDb,
    bands: base.map((b, idx) => ({ ...b, ...(overrides[idx] ?? {}) })),
  };
}

const EQ_PRESETS: ReadonlyArray<EqPresetDef> = [
  buildPreset('FLAT', false, 0, []),
  buildPreset('VOICE', true, 0, [
    { kind: 'highpass', freqHz: 85, gainDb: 0, q: Math.SQRT1_2 },
    {},
    {},
    { gainDb: -3.0, q: 1.6 },
    {},
    {},
    { gainDb: 2.0 },
    { gainDb: 3.5 },
    { gainDb: 2.5 },
    { gainDb: 1.5 },
  ]),
  buildPreset('PODCAST', true, 1.0, [
    { kind: 'highpass', freqHz: 95, gainDb: 0, q: Math.SQRT1_2 },
    {},
    { gainDb: 2.5, q: 1.2 },
    { gainDb: -3.5, q: 1.8 },
    {},
    {},
    { gainDb: 2.0 },
    { gainDb: 3.0 },
    { gainDb: 2.0 },
    {},
  ]),
  buildPreset('FPS GAME', true, 0, [
    { kind: 'highpass', freqHz: 55, gainDb: 0, q: Math.SQRT1_2 },
    { gainDb: -2.0 },
    { gainDb: -1.5 },
    {},
    {},
    {},
    { gainDb: 2.5 },
    { gainDb: 4.5, q: 1.6 },
    { gainDb: 3.0 },
    {},
  ]),
  buildPreset('BASS', true, -1.5, [
    { gainDb: 4.5 },
    { gainDb: 3.5 },
    { gainDb: 1.5 },
    {},
    { gainDb: -1.0 },
    {},
    {},
    { gainDb: 1.0 },
    { gainDb: 1.5 },
    {},
  ]),
  buildPreset('SOFT BG', true, 0, [
    { gainDb: -1.5 },
    {},
    {},
    {},
    {},
    { gainDb: -2.5 },
    { gainDb: -3.5, q: 1.1 },
    { gainDb: -2.5 },
    {},
    { gainDb: -1.0 },
  ]),
];

interface BiquadCoeff {
  b0: number;
  b1: number;
  b2: number;
  a1: number;
  a2: number;
}

function computeBandCoeff(sampleRate: number, band: EqBandParams): BiquadCoeff {
  const isPass = band.kind === 'highpass' || band.kind === 'lowpass';
  if (!band.enabled || (!isPass && Math.abs(band.gainDb) < 0.05)) {
    return { b0: 1, b1: 0, b2: 0, a1: 0, a2: 0 };
  }
  const sr = Math.max(1, sampleRate);
  const fc = Math.min(sr * 0.45, Math.max(EQ_MIN_FREQ_HZ, band.freqHz));
  const q = Math.min(EQ_MAX_Q, Math.max(EQ_MIN_Q, band.q));
  const w0 = (2 * Math.PI * fc) / sr;
  const cosW0 = Math.cos(w0);
  const sinW0 = Math.sin(w0);
  const alpha = sinW0 / (2 * q);
  const a = Math.pow(10, band.gainDb * 0.025);

  let b0 = 1;
  let b1 = 0;
  let b2 = 0;
  let a0 = 1;
  let a1 = 0;
  let a2 = 0;

  if (band.kind === 'lowshelf') {
    const twoSqrtA = 2 * Math.sqrt(a) * alpha;
    b0 = a * (a + 1 - (a - 1) * cosW0 + twoSqrtA);
    b1 = 2 * a * (a - 1 - (a + 1) * cosW0);
    b2 = a * (a + 1 - (a - 1) * cosW0 - twoSqrtA);
    a0 = a + 1 + (a - 1) * cosW0 + twoSqrtA;
    a1 = -2 * (a - 1 + (a + 1) * cosW0);
    a2 = a + 1 + (a - 1) * cosW0 - twoSqrtA;
  } else if (band.kind === 'highshelf') {
    const twoSqrtA = 2 * Math.sqrt(a) * alpha;
    b0 = a * (a + 1 + (a - 1) * cosW0 + twoSqrtA);
    b1 = -2 * a * (a - 1 + (a + 1) * cosW0);
    b2 = a * (a + 1 + (a - 1) * cosW0 - twoSqrtA);
    a0 = a + 1 - (a - 1) * cosW0 + twoSqrtA;
    a1 = 2 * (a - 1 - (a + 1) * cosW0);
    a2 = a + 1 - (a - 1) * cosW0 - twoSqrtA;
  } else if (band.kind === 'highpass') {
    b0 = (1 + cosW0) * 0.5;
    b1 = -(1 + cosW0);
    b2 = (1 + cosW0) * 0.5;
    a0 = 1 + alpha;
    a1 = -2 * cosW0;
    a2 = 1 - alpha;
  } else if (band.kind === 'lowpass') {
    b0 = (1 - cosW0) * 0.5;
    b1 = 1 - cosW0;
    b2 = (1 - cosW0) * 0.5;
    a0 = 1 + alpha;
    a1 = -2 * cosW0;
    a2 = 1 - alpha;
  } else {
    b0 = 1 + alpha * a;
    b1 = -2 * cosW0;
    b2 = 1 - alpha * a;
    a0 = 1 + alpha / a;
    a1 = -2 * cosW0;
    a2 = 1 - alpha / a;
  }

  return {
    b0: b0 / a0,
    b1: b1 / a0,
    b2: b2 / a0,
    a1: a1 / a0,
    a2: a2 / a0,
  };
}

function evalBiquadMagSq(c: BiquadCoeff, w: number): number {
  const cos1 = Math.cos(w);
  const cos2 = Math.cos(2 * w);
  const num =
    c.b0 * c.b0 +
    c.b1 * c.b1 +
    c.b2 * c.b2 +
    2 * (c.b0 * c.b1 + c.b1 * c.b2) * cos1 +
    2 * c.b0 * c.b2 * cos2;
  const den =
    1 +
    c.a1 * c.a1 +
    c.a2 * c.a2 +
    2 * (c.a1 + c.a1 * c.a2) * cos1 +
    2 * c.a2 * cos2;
  return Math.max(1e-12, num / Math.max(1e-12, den));
}

function freqToX(freqHz: number): number {
  const clamped = Math.min(20000, Math.max(EQ_MIN_FREQ_HZ, freqHz));
  const ratio = (Math.log10(clamped) - MIN_LOG_F) / (MAX_LOG_F - MIN_LOG_F);
  return ratio * CANVAS_WIDTH;
}

function xToFreq(x: number): number {
  const ratio = Math.min(1, Math.max(0, x / CANVAS_WIDTH));
  const hz = Math.pow(10, MIN_LOG_F + ratio * (MAX_LOG_F - MIN_LOG_F));
  const clamped = Math.min(EQ_MAX_FREQ_HZ, Math.max(EQ_MIN_FREQ_HZ, hz));
  return clamped >= 1000 ? Math.round(clamped / 10) * 10 : Math.round(clamped);
}

function freqToLogSlider(freqHz: number): number {
  const maxLogEditable = Math.log10(EQ_MAX_FREQ_HZ);
  const clamped = Math.min(EQ_MAX_FREQ_HZ, Math.max(EQ_MIN_FREQ_HZ, freqHz));
  return (Math.log10(clamped) - MIN_LOG_F) / (maxLogEditable - MIN_LOG_F);
}

function logSliderToFreq(norm: number): number {
  const maxLogEditable = Math.log10(EQ_MAX_FREQ_HZ);
  const ratio = Math.min(1, Math.max(0, norm));
  const hz = Math.pow(10, MIN_LOG_F + ratio * (maxLogEditable - MIN_LOG_F));
  return hz >= 1000 ? Math.round(hz / 10) * 10 : Math.round(hz);
}

function dbToY(db: number): number {
  const ratio = (EQ_MAX_GAIN_DB - db) / (EQ_MAX_GAIN_DB - EQ_MIN_GAIN_DB);
  return Math.min(CANVAS_HEIGHT - 2, Math.max(2, ratio * CANVAS_HEIGHT));
}

function yToDb(y: number): number {
  const ratio = 1 - Math.min(1, Math.max(0, y / CANVAS_HEIGHT));
  const raw = EQ_MIN_GAIN_DB + ratio * (EQ_MAX_GAIN_DB - EQ_MIN_GAIN_DB);
  return Math.round(raw * 2) / 2;
}

function formatFreqShort(freqHz: number): string {
  if (freqHz >= 1000) {
    const khz = freqHz / 1000;
    return Number.isInteger(khz) ? `${khz}K` : `${khz.toFixed(1)}K`;
  }
  return `${Math.round(freqHz)}`;
}

function formatEqDb(gainDb: number): string {
  const rounded = Math.abs(gainDb) < 0.05 ? 0 : gainDb;
  const sign = rounded > 0.05 ? '+' : '';
  return `${sign}${rounded.toFixed(1)}`;
}

function eqMatchesPreset(eq: ChannelEqParams, preset: CustomEqPreset): boolean {
  if (
    eq.enabled !== preset.enabled ||
    Math.abs(eq.preampDb - preset.preampDb) > 0.05 ||
    eq.bands.length !== preset.bands.length
  ) {
    return false;
  }
  return eq.bands.every((band, idx) => {
    const target = preset.bands[idx];
    if (!target) return false;
    return (
      band.enabled === target.enabled &&
      band.kind === target.kind &&
      Math.abs(band.freqHz - target.freqHz) < 0.5 &&
      Math.abs(band.gainDb - target.gainDb) < 0.05 &&
      Math.abs(band.q - target.q) < 0.02
    );
  });
}

function normalizeDraftName(raw: string): string {
  return raw.trim().replace(/\s+/g, ' ').slice(0, 16).trim().toUpperCase();
}

export function EqualizerModal({
  channel,
  sampleRate,
  spectrumRef,
  customPresets,
  onChangeEq,
  onInspectChannel,
  onSaveCustomPreset,
  onDeleteCustomPreset,
  onClose,
}: EqualizerModalProps) {
  const [selectedBand, setSelectedBand] = useState<number>(0);
  const [activeSlot, setActiveSlot] = useState<'A' | 'B'>('A');
  const [altSlotEq, setAltSlotEq] = useState<ChannelEqParams>(() => ({
    enabled: channel.eqEnabled,
    preampDb: channel.eqPreampDb,
    bands: channel.eqBands.map((b) => ({ ...b })),
  }));
  const [freqDraft, setFreqDraft] = useState<string>(() =>
    String(Math.round(channel.eqBands[0]?.freqHz ?? 32)),
  );
  const [presetNameDraft, setPresetNameDraft] = useState<string>('');
  const [savingPreset, setSavingPreset] = useState<boolean>(false);
  const [presetStatusText, setPresetStatusText] = useState<string | null>(null);
  const [presetError, setPresetError] = useState<string | null>(null);
  const [deletingPresetId, setDeletingPresetId] = useState<string | null>(null);
  const savedFeedbackTimerRef = useRef<number | null>(null);

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);
  const draggingBandRef = useRef<number | null>(null);

  const currentEq: ChannelEqParams = {
    enabled: channel.eqEnabled,
    preampDb: channel.eqPreampDb,
    bands: channel.eqBands,
  };

  // Live refs so the 60 FPS canvas RAF loop never restarts on drag pixels.
  const eqStateRef = useRef(currentEq);
  eqStateRef.current = currentEq;
  const selectedBandRef = useRef(selectedBand);
  selectedBandRef.current = selectedBand;
  const sampleRateRef = useRef(sampleRate);
  sampleRateRef.current = sampleRate;

  const activeBand = channel.eqBands[selectedBand] ?? createDefaultEqBands()[0];

  useEffect(() => {
    setFreqDraft(String(Math.round(activeBand.freqHz)));
  }, [selectedBand, activeBand.freqHz]);

  useEffect(() => {
    return () => {
      if (savedFeedbackTimerRef.current !== null) {
        window.clearTimeout(savedFeedbackTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    onInspectChannel(channel.id);
    const previousFocus = document.activeElement as HTMLElement | null;
    closeButtonRef.current?.focus();

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      onInspectChannel(null);
      previousFocus?.focus?.();
    };
  }, [channel.id, onInspectChannel, onClose]);

  useEffect(() => {
    let rafId = 0;

    const renderFrame = () => {
      const canvas = canvasRef.current;
      if (canvas) {
        const dpr = Math.max(1, window.devicePixelRatio || 1);
        const targetW = Math.round(CANVAS_WIDTH * dpr);
        const targetH = Math.round(CANVAS_HEIGHT * dpr);
        if (canvas.width !== targetW || canvas.height !== targetH) {
          canvas.width = targetW;
          canvas.height = targetH;
        }
        const ctx = canvas.getContext('2d');
        if (ctx) {
          const eq = eqStateRef.current;
          const sr = Math.max(1, sampleRateRef.current);
          const sel = selectedBandRef.current;
          const bins = spectrumRef.current;

          ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
          ctx.fillStyle = '#000000';
          ctx.fillRect(0, 0, CANVAS_WIDTH, CANVAS_HEIGHT);

          // Live 32-bin post-DSP FFT spectrum RTA bars
          if (bins) {
            const barStep = CANVAS_WIDTH / EQ_SPECTRUM_BINS;
            const barWidth = Math.max(2, Math.floor(barStep) - 2);
            for (let i = 0; i < EQ_SPECTRUM_BINS; i++) {
              const level = Math.min(1, Math.max(0, bins[i] ?? 0));
              if (level > 0.005) {
                const h = Math.round(level * (CANVAS_HEIGHT - 4));
                const x = Math.round(i * barStep + 1);
                const y = CANVAS_HEIGHT - h;
                ctx.fillStyle = 'rgba(255, 255, 255, 0.14)';
                ctx.fillRect(x, y, barWidth, h);
                ctx.fillStyle = 'rgba(255, 255, 255, 0.35)';
                ctx.fillRect(x, y, barWidth, 1);
              }
            }
          }

          // Frequency gridlines (ISO octave centers) and +/-6 dB rails
          ctx.strokeStyle = 'rgba(255, 255, 255, 0.14)';
          ctx.lineWidth = 1;
          ctx.font = '9px Helvetica, Arial, sans-serif';
          ctx.fillStyle = 'rgba(255, 255, 255, 0.45)';
          for (const freq of EQ_BAND_FREQS) {
            const x = Math.round(freqToX(freq)) + 0.5;
            ctx.beginPath();
            ctx.moveTo(x, 0);
            ctx.lineTo(x, CANVAS_HEIGHT);
            ctx.stroke();
            ctx.fillText(formatFreqShort(freq), x + 2, CANVAS_HEIGHT - 4);
          }
          for (const db of [-6, 6]) {
            const y = Math.round(dbToY(db)) + 0.5;
            ctx.beginPath();
            ctx.moveTo(0, y);
            ctx.lineTo(CANVAS_WIDTH, y);
            ctx.stroke();
            ctx.fillText(`${db > 0 ? '+' : ''}${db}`, 4, y - 3);
          }

          // Center 0 dB line
          const zeroY = Math.round(CANVAS_HEIGHT * 0.5) + 0.5;
          ctx.strokeStyle = 'rgba(255, 255, 255, 0.35)';
          ctx.beginPath();
          ctx.moveTo(0, zeroY);
          ctx.lineTo(CANVAS_WIDTH, zeroY);
          ctx.stroke();

          const coeffs = eq.bands.map((b) => computeBandCoeff(sr, b));

          // Selected band solo dashed preview curve
          const selBand = eq.bands[sel];
          if (selBand) {
            const selCoeff = coeffs[sel];
            ctx.save();
            ctx.setLineDash([4, 3]);
            ctx.strokeStyle = selBand.enabled
              ? 'rgba(255, 255, 255, 0.48)'
              : 'rgba(255, 255, 255, 0.2)';
            ctx.lineWidth = 1;
            ctx.beginPath();
            for (let px = 0; px <= CANVAS_WIDTH; px += 3) {
              const freq = Math.pow(
                10,
                MIN_LOG_F + (px / CANVAS_WIDTH) * (MAX_LOG_F - MIN_LOG_F),
              );
              const w = (2 * Math.PI * freq) / sr;
              const db = 10 * Math.log10(evalBiquadMagSq(selCoeff, w));
              const y = dbToY(db);
              if (px === 0) ctx.moveTo(px, y);
              else ctx.lineTo(px, y);
            }
            ctx.stroke();
            ctx.restore();
          }

          // Composite 10-band + preamp EQ curve
          ctx.strokeStyle = eq.enabled
            ? '#FFFFFF'
            : 'rgba(255, 255, 255, 0.38)';
          ctx.lineWidth = 1.5;
          ctx.beginPath();
          for (let px = 0; px <= CANVAS_WIDTH; px += 2) {
            const freq = Math.pow(
              10,
              MIN_LOG_F + (px / CANVAS_WIDTH) * (MAX_LOG_F - MIN_LOG_F),
            );
            const w = (2 * Math.PI * freq) / sr;
            let magSq = 1;
            for (const c of coeffs) {
              magSq *= evalBiquadMagSq(c, w);
            }
            const db = 10 * Math.log10(magSq) + eq.preampDb;
            const y = dbToY(db);
            if (px === 0) ctx.moveTo(px, y);
            else ctx.lineTo(px, y);
          }
          ctx.stroke();

          // 10 draggable square nodes
          for (let i = 0; i < eq.bands.length; i++) {
            const b = eq.bands[i];
            const isPass = b.kind === 'highpass' || b.kind === 'lowpass';
            const nodeX = Math.round(freqToX(b.freqHz));
            const nodeY = Math.round(dbToY(isPass ? 0 : b.gainDb));
            const isSelected = i === sel;
            const size = isSelected ? 9 : 7;
            const half = Math.floor(size / 2);

            if (!b.enabled) {
              ctx.fillStyle = '#000000';
              ctx.fillRect(nodeX - half, nodeY - half, size, size);
              ctx.strokeStyle = 'rgba(255, 255, 255, 0.35)';
              ctx.lineWidth = 1;
              ctx.strokeRect(nodeX - half + 0.5, nodeY - half + 0.5, size - 1, size - 1);
            } else if (isSelected) {
              ctx.fillStyle = '#FFFFFF';
              ctx.fillRect(nodeX - half, nodeY - half, size, size);
              ctx.fillStyle = '#000000';
              ctx.fillRect(nodeX - 1, nodeY - 1, 3, 3);
            } else {
              ctx.fillStyle = '#000000';
              ctx.fillRect(nodeX - half, nodeY - half, size, size);
              ctx.strokeStyle = eq.enabled
                ? '#FFFFFF'
                : 'rgba(255, 255, 255, 0.55)';
              ctx.lineWidth = 1;
              ctx.strokeRect(nodeX - half + 0.5, nodeY - half + 0.5, size - 1, size - 1);
            }
          }
        }
      }
      rafId = window.requestAnimationFrame(renderFrame);
    };

    rafId = window.requestAnimationFrame(renderFrame);
    return () => window.cancelAnimationFrame(rafId);
  }, [spectrumRef]);

  const updateBand = (
    bandIdx: number,
    patch: Partial<EqBandParams>,
    options?: { autoEnableGlobal?: boolean; saveImmediately?: boolean },
  ) => {
    const autoEnable = options?.autoEnableGlobal ?? true;
    const nextBands = channel.eqBands.map((b, i) =>
      i === bandIdx ? { ...b, ...patch } : b,
    );
    onChangeEq(
      channel.id,
      {
        enabled: autoEnable ? true : channel.eqEnabled,
        preampDb: channel.eqPreampDb,
        bands: nextBands,
      },
      options?.saveImmediately ?? false,
    );
  };

  const getCanvasCoords = (e: React.PointerEvent<HTMLCanvasElement> | React.MouseEvent<HTMLCanvasElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const x = ((e.clientX - rect.left) / Math.max(1, rect.width)) * CANVAS_WIDTH;
    const y = ((e.clientY - rect.top) / Math.max(1, rect.height)) * CANVAS_HEIGHT;
    return { x, y };
  };

  const findNearestBand = (x: number, y: number): { index: number; distSq: number } => {
    let bestIdx = 0;
    let bestDistSq = Number.POSITIVE_INFINITY;
    for (let i = 0; i < channel.eqBands.length; i++) {
      const b = channel.eqBands[i];
      const isPass = b.kind === 'highpass' || b.kind === 'lowpass';
      const nx = freqToX(b.freqHz);
      const ny = dbToY(isPass ? 0 : b.gainDb);
      const d = (nx - x) * (nx - x) + (ny - y) * (ny - y);
      if (d < bestDistSq) {
        bestDistSq = d;
        bestIdx = i;
      }
    }
    return { index: bestIdx, distSq: bestDistSq };
  };

  const handleCanvasPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const { x, y } = getCanvasCoords(e);
    const { index, distSq } = findNearestBand(x, y);
    // If clicked away from any node, pick horizontally closest band or keep selected.
    const targetIdx = distSq <= 22 * 22 ? index : findNearestBand(x, dbToY(channel.eqBands[index]?.gainDb ?? 0)).index;
    setSelectedBand(targetIdx);
    draggingBandRef.current = targetIdx;
    e.currentTarget.setPointerCapture(e.pointerId);

    const band = channel.eqBands[targetIdx];
    const isPass = band.kind === 'highpass' || band.kind === 'lowpass';
    updateBand(
      targetIdx,
      {
        enabled: true,
        freqHz: xToFreq(x),
        gainDb: isPass ? 0 : yToDb(y),
      },
      { autoEnableGlobal: true, saveImmediately: false },
    );
  };

  const handleCanvasPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const idx = draggingBandRef.current;
    if (idx === null) return;
    const { x, y } = getCanvasCoords(e);
    const band = channel.eqBands[idx];
    const isPass = band.kind === 'highpass' || band.kind === 'lowpass';
    updateBand(
      idx,
      {
        freqHz: xToFreq(x),
        gainDb: isPass ? 0 : yToDb(y),
      },
      { autoEnableGlobal: true, saveImmediately: false },
    );
  };

  const handleCanvasPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (draggingBandRef.current === null) return;
    draggingBandRef.current = null;
    try {
      e.currentTarget.releasePointerCapture(e.pointerId);
    } catch {
      // Ignore if capture already released.
    }
    onChangeEq(channel.id, currentEq, true);
  };

  const handleCanvasDoubleClick = (e: React.MouseEvent<HTMLCanvasElement>) => {
    const { x, y } = getCanvasCoords(e);
    const { index } = findNearestBand(x, y);
    setSelectedBand(index);
    updateBand(
      index,
      { gainDb: 0 },
      { autoEnableGlobal: false, saveImmediately: true },
    );
  };

  const handleCanvasWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    const delta = e.deltaY < 0 ? 0.15 : -0.15;
    const nextQ = Math.min(
      EQ_MAX_Q,
      Math.max(EQ_MIN_Q, Math.round((activeBand.q + delta) * 20) / 20),
    );
    updateBand(selectedBand, { q: nextQ }, { autoEnableGlobal: false, saveImmediately: false });
  };

  const handleSwitchAb = (nextSlot: 'A' | 'B') => {
    if (nextSlot === activeSlot) return;
    const previousSnapshot: ChannelEqParams = {
      enabled: currentEq.enabled,
      preampDb: currentEq.preampDb,
      bands: currentEq.bands.map((b) => ({ ...b })),
    };
    const nextSnapshot: ChannelEqParams = {
      enabled: altSlotEq.enabled,
      preampDb: altSlotEq.preampDb,
      bands: altSlotEq.bands.map((b) => ({ ...b })),
    };
    setAltSlotEq(previousSnapshot);
    setActiveSlot(nextSlot);
    onChangeEq(channel.id, nextSnapshot, true);
  };

  const commitFreqInput = (rawStr: string) => {
    const parsed = Number(rawStr);
    if (!Number.isFinite(parsed)) {
      setFreqDraft(String(Math.round(activeBand.freqHz)));
      return;
    }
    const clamped = Math.round(
      Math.min(EQ_MAX_FREQ_HZ, Math.max(EQ_MIN_FREQ_HZ, parsed)),
    );
    setFreqDraft(String(clamped));
    updateBand(
      selectedBand,
      { freqHz: clamped },
      { autoEnableGlobal: true, saveImmediately: true },
    );
  };

  const stepFreqHz = (direction: -1 | 1, fine: boolean) => {
    const cur = Math.round(activeBand.freqHz);
    const delta = fine ? 1 : cur < 100 ? 1 : cur < 1000 ? 5 : 25;
    const next = Math.min(
      EQ_MAX_FREQ_HZ,
      Math.max(EQ_MIN_FREQ_HZ, cur + direction * delta),
    );
    setFreqDraft(String(next));
    updateBand(
      selectedBand,
      { freqHz: next },
      { autoEnableGlobal: true, saveImmediately: true },
    );
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center"
      style={{ backgroundColor: 'rgba(0, 0, 0, 0.85)' }}
      onClick={(e) => {
        if (e.target === e.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="eq-modal-title"
        className="w-[782px] max-h-[92vh] overflow-y-auto bg-pitch p-4 text-white"
        style={{ border: '1px solid #FFFFFF' }}
      >
        {/* Row 1: Title + Global Bypass + A/B Compare + Preamp + Close */}
        <div
          className="flex items-center justify-between gap-3 pb-2.5"
          style={{ borderBottom: '1px solid var(--border-grid)' }}
        >
          <div className="flex items-center gap-2.5">
            <h2
              id="eq-modal-title"
              className="tech-label m-0 font-bold text-white"
            >
              {channel.label} — 10-BAND PARAMETRIC EQ
            </h2>

            <button
              type="button"
              aria-pressed={channel.eqEnabled}
              onClick={() =>
                onChangeEq(
                  channel.id,
                  { ...currentEq, enabled: !channel.eqEnabled },
                  true,
                )
              }
              className="tech-label px-2.5 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                backgroundColor: channel.eqEnabled ? '#FFFFFF' : '#000000',
                color: channel.eqEnabled ? '#000000' : '#FFFFFF',
                border: channel.eqEnabled
                  ? '1px solid #FFFFFF'
                  : '1px solid var(--border-grid)',
                fontWeight: channel.eqEnabled ? 700 : 400,
              }}
            >
              {channel.eqEnabled ? 'EQ ON' : 'BYPASS'}
            </button>

            <div className="flex items-center">
              {(['A', 'B'] as const).map((slot, idx) => {
                const isSel = slot === activeSlot;
                return (
                  <button
                    key={slot}
                    type="button"
                    aria-pressed={isSel}
                    onClick={() => handleSwitchAb(slot)}
                    className="tech-label px-2 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                    style={{
                      backgroundColor: isSel ? '#FFFFFF' : '#000000',
                      color: isSel ? '#000000' : '#FFFFFF',
                      borderTop: '1px solid var(--border-grid)',
                      borderBottom: '1px solid var(--border-grid)',
                      borderLeft:
                        idx === 0 ? '1px solid var(--border-grid)' : 'none',
                      borderRight: '1px solid var(--border-grid)',
                      fontWeight: isSel ? 700 : 400,
                    }}
                  >
                    {slot}
                  </button>
                );
              })}
              <button
                type="button"
                title={`Copy slot ${activeSlot} to ${activeSlot === 'A' ? 'B' : 'A'}`}
                onClick={() =>
                  setAltSlotEq({
                    enabled: currentEq.enabled,
                    preampDb: currentEq.preampDb,
                    bands: currentEq.bands.map((b) => ({ ...b })),
                  })
                }
                className="tech-label ml-1 px-2 py-1 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{ border: '1px solid var(--border-grid)' }}
              >
                {activeSlot === 'A' ? 'A→B' : 'B→A'}
              </button>
            </div>
          </div>

          <div className="flex items-center gap-2.5">
            <div
              className="flex items-center gap-2 px-2 py-1"
              style={{ border: '1px solid var(--border-grid)' }}
              onDoubleClick={() =>
                onChangeEq(channel.id, { ...currentEq, preampDb: 0 }, true)
              }
              title="Preamp gain (double-click for 0.0 dB)"
            >
              <span
                className="tech-label"
                style={{ color: 'var(--text-secondary)' }}
              >
                PRE
              </span>
              <input
                type="range"
                min={EQ_MIN_GAIN_DB}
                max={EQ_MAX_GAIN_DB}
                step={0.5}
                value={channel.eqPreampDb}
                aria-label={`${channel.label} EQ preamp gain`}
                onChange={(e) =>
                  onChangeEq(
                    channel.id,
                    { ...currentEq, enabled: true, preampDb: Number(e.target.value) },
                    false,
                  )
                }
                className="h-2 w-16 accent-white"
              />
              <span className="tech-label w-12 text-right tabular-nums text-white">
                {formatEqDb(channel.eqPreampDb)}
              </span>
            </div>

            <button
              ref={closeButtonRef}
              type="button"
              aria-label="Close equalizer"
              onClick={onClose}
              className="tech-label px-2.5 py-1 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{ border: '1px solid #FFFFFF' }}
            >
              ×
            </button>
          </div>
        </div>

        {/* Row 2: Symmetrical 6 Studio Presets */}
        <div className="my-2 flex items-center gap-2">
          <span
            className="tech-label w-14 shrink-0"
            style={{ color: 'var(--text-secondary)' }}
          >
            PRESETS
          </span>
          <div className="grid flex-1 grid-cols-6 gap-1.5">
            {EQ_PRESETS.map((preset) => (
              <button
                key={preset.label}
                type="button"
                onClick={() => {
                  setPresetError(null);
                  onChangeEq(
                    channel.id,
                    {
                      enabled: preset.enabled,
                      preampDb: preset.preampDb,
                      bands: preset.bands.map((b) => ({ ...b })),
                    },
                    true,
                  );
                }}
                className="tech-label flex h-7 w-full items-center justify-center whitespace-nowrap px-2 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{ border: '1px solid var(--border-grid)' }}
              >
                {preset.label}
              </button>
            ))}
          </div>
        </div>

        {/* Row 2B: Shared Custom User EQ Presets */}
        <div className="mb-2 flex items-center gap-2">
          <span
            className="tech-label w-14 shrink-0"
            style={{ color: 'var(--text-secondary)' }}
          >
            USER
          </span>
          <div className="flex min-w-0 flex-1 items-center gap-2">
            <form
              className="flex shrink-0 items-center"
              onSubmit={(e) => {
                e.preventDefault();
                const cleanName = normalizeDraftName(presetNameDraft);
                if (!cleanName || savingPreset) return;
                setSavingPreset(true);
                setPresetError(null);
                void onSaveCustomPreset(cleanName, {
                  enabled: eqStateRef.current.enabled,
                  preampDb: eqStateRef.current.preampDb,
                  bands: eqStateRef.current.bands.map((b) => ({ ...b })),
                })
                  .then(() => {
                    setPresetNameDraft(cleanName);
                    setPresetStatusText('SAVED');
                    if (savedFeedbackTimerRef.current !== null) {
                      window.clearTimeout(savedFeedbackTimerRef.current);
                    }
                    savedFeedbackTimerRef.current = window.setTimeout(() => {
                      setPresetStatusText(null);
                      savedFeedbackTimerRef.current = null;
                    }, 1200);
                  })
                  .catch((err: unknown) => {
                    const msg =
                      err instanceof Error ? err.message : String(err);
                    setPresetError(msg.toUpperCase());
                  })
                  .finally(() => {
                    setSavingPreset(false);
                  });
              }}
            >
              <input
                type="text"
                value={presetNameDraft}
                onChange={(e) => {
                  setPresetNameDraft(e.target.value);
                  if (presetError) setPresetError(null);
                }}
                maxLength={16}
                placeholder="PRESET NAME"
                aria-label="Custom EQ preset name"
                className="tech-label h-7 w-32 bg-pitch px-2 text-white uppercase placeholder:text-white/40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{ border: '1px solid var(--border-grid)' }}
              />
              <button
                type="submit"
                disabled={
                  savingPreset ||
                  normalizeDraftName(presetNameDraft).length === 0
                }
                className="tech-label h-7 shrink-0 bg-pitch px-2.5 text-white hover:bg-white hover:text-pitch disabled:cursor-not-allowed disabled:opacity-40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  border: '1px solid var(--border-grid)',
                  borderLeft: 'none',
                }}
              >
                {presetStatusText ??
                  (customPresets.some(
                    (p) => p.name === normalizeDraftName(presetNameDraft),
                  )
                    ? 'OVERWRITE'
                    : 'SAVE')}
              </button>
            </form>

            <div className="flex min-w-0 flex-1 items-center gap-1.5 overflow-x-auto">
              {customPresets.length === 0 ? (
                <span
                  className="tech-label whitespace-nowrap"
                  style={{ color: 'var(--text-muted)' }}
                >
                  NO SAVED PRESETS
                </span>
              ) : (
                customPresets.map((preset) => {
                  const isActive = eqMatchesPreset(currentEq, preset);
                  return (
                    <div
                      key={preset.id}
                      className="flex h-7 shrink-0 items-stretch"
                      style={{ border: '1px solid var(--border-grid)' }}
                    >
                      <button
                        type="button"
                        aria-pressed={isActive}
                        title={`Load custom EQ preset ${preset.name}`}
                        onClick={() => {
                          setPresetError(null);
                          setPresetNameDraft(preset.name);
                          onChangeEq(
                            channel.id,
                            {
                              enabled: preset.enabled,
                              preampDb: preset.preampDb,
                              bands: preset.bands.map((b) => ({ ...b })),
                            },
                            true,
                          );
                        }}
                        className={`tech-label flex items-center whitespace-nowrap px-2 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white ${
                          isActive
                            ? 'bg-white text-pitch'
                            : 'bg-pitch text-white hover:bg-white hover:text-pitch'
                        }`}
                      >
                        {preset.name}
                      </button>
                      <button
                        type="button"
                        aria-label={`Delete custom EQ preset ${preset.name}`}
                        title={`Delete ${preset.name}`}
                        disabled={deletingPresetId === preset.id}
                        onClick={() => {
                          setPresetError(null);
                          setDeletingPresetId(preset.id);
                          void onDeleteCustomPreset(preset.id)
                            .then(() => {
                              if (
                                normalizeDraftName(presetNameDraft) ===
                                preset.name
                              ) {
                                setPresetNameDraft('');
                              }
                            })
                            .catch((err: unknown) => {
                              const msg =
                                err instanceof Error
                                  ? err.message
                                  : String(err);
                              setPresetError(msg.toUpperCase());
                            })
                            .finally(() => {
                              setDeletingPresetId(null);
                            });
                        }}
                        className="tech-label flex w-6 items-center justify-center bg-pitch text-white hover:bg-white hover:text-pitch disabled:opacity-40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                        style={{ borderLeft: '1px solid var(--border-grid)' }}
                      >
                        X
                      </button>
                    </div>
                  );
                })
              )}
            </div>
          </div>
        </div>

        {presetError && (
          <div
            role="alert"
            className="mb-2 px-2 py-1 tech-label text-white"
            style={{ border: '1px solid var(--border-active)' }}
          >
            {presetError}
          </div>
        )}

        {/* Row 3: 60 FPS Interactive Curve + Live 32-Bin FFT RTA Spectrum */}
        <div
          className="bg-pitch"
          style={{ border: '1px solid var(--border-grid)' }}
        >
          <div
            className="flex items-center justify-between px-2 py-1"
            style={{ borderBottom: '1px solid var(--border-grid)' }}
          >
            <span
              className="tech-label"
              style={{ color: 'var(--text-secondary)' }}
            >
              RTA SPECTRUM + PARAMETRIC CURVE
            </span>
            <span
              className="tech-label"
              style={{ color: 'var(--text-secondary)' }}
            >
              DRAG NODES · SCROLL = Q · DBL-CLICK = 0 DB
            </span>
          </div>
          <canvas
            ref={canvasRef}
            width={CANVAS_WIDTH}
            height={CANVAS_HEIGHT}
            aria-label={`${channel.label} interactive parametric frequency curve`}
            onPointerDown={handleCanvasPointerDown}
            onPointerMove={handleCanvasPointerMove}
            onPointerUp={handleCanvasPointerUp}
            onPointerCancel={handleCanvasPointerUp}
            onDoubleClick={handleCanvasDoubleClick}
            onWheel={handleCanvasWheel}
            className="block h-[172px] w-full cursor-crosshair touch-none"
          />
        </div>

        {/* Row 4: Selected Band Parametric Inspector (Editable Hz + Type + Q + Band ON/OFF) */}
        <div
          className="my-2.5 flex flex-wrap items-center justify-between gap-2 px-2.5 py-2"
          style={{ border: '1px solid var(--border-grid)' }}
        >
          <div className="flex items-center gap-2">
            <span className="tech-label font-bold tabular-nums text-white">
              BAND {selectedBand + 1}
            </span>
            <button
              type="button"
              aria-pressed={activeBand.enabled}
              onClick={() =>
                updateBand(
                  selectedBand,
                  { enabled: !activeBand.enabled },
                  { autoEnableGlobal: false, saveImmediately: true },
                )
              }
              className="tech-label px-2 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                backgroundColor: activeBand.enabled ? '#FFFFFF' : '#000000',
                color: activeBand.enabled ? '#000000' : '#FFFFFF',
                border: activeBand.enabled
                  ? '1px solid #FFFFFF'
                  : '1px solid var(--border-grid)',
                fontWeight: activeBand.enabled ? 700 : 400,
              }}
            >
              {activeBand.enabled ? 'ON' : 'OFF'}
            </button>

            <div className="flex items-center">
              {FILTER_TYPES.map((ft, idx) => {
                const isTypeActive = activeBand.kind === ft.kind;
                return (
                  <button
                    key={ft.kind}
                    type="button"
                    title={ft.title}
                    aria-pressed={isTypeActive}
                    onClick={() =>
                      updateBand(
                        selectedBand,
                        { kind: ft.kind },
                        { autoEnableGlobal: true, saveImmediately: true },
                      )
                    }
                    className="tech-label px-2 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                    style={{
                      backgroundColor: isTypeActive ? '#FFFFFF' : '#000000',
                      color: isTypeActive ? '#000000' : '#FFFFFF',
                      borderTop: '1px solid var(--border-grid)',
                      borderBottom: '1px solid var(--border-grid)',
                      borderLeft:
                        idx === 0 ? '1px solid var(--border-grid)' : 'none',
                      borderRight: '1px solid var(--border-grid)',
                      fontWeight: isTypeActive ? 700 : 400,
                    }}
                  >
                    {ft.label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex items-center gap-3">
            <div className="flex items-center gap-1.5">
              <span
                className="tech-label"
                style={{ color: 'var(--text-secondary)' }}
              >
                FREQ
              </span>
              <input
                type="range"
                min={0}
                max={1}
                step={0.002}
                value={freqToLogSlider(activeBand.freqHz)}
                aria-label={`Band ${selectedBand + 1} frequency slider`}
                onChange={(e) => {
                  const hz = logSliderToFreq(Number(e.target.value));
                  setFreqDraft(String(hz));
                  updateBand(
                    selectedBand,
                    { freqHz: hz },
                    { autoEnableGlobal: true, saveImmediately: false },
                  );
                }}
                onMouseUp={() => onChangeEq(channel.id, currentEq, true)}
                className="h-2 w-24 accent-white"
              />
              <div className="flex items-center">
                <button
                  type="button"
                  aria-label={`Decrease Band ${selectedBand + 1} frequency`}
                  title="Decrease Hz (Shift+Click for 1 Hz)"
                  onClick={(e) => stepFreqHz(-1, e.shiftKey)}
                  className="tech-label flex h-7 w-6 items-center justify-center bg-pitch text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{ border: '1px solid var(--border-grid)' }}
                >
                  -
                </button>
                <input
                  type="number"
                  min={EQ_MIN_FREQ_HZ}
                  max={EQ_MAX_FREQ_HZ}
                  step={1}
                  value={freqDraft}
                  aria-label={`Band ${selectedBand + 1} frequency in Hz`}
                  onChange={(e) => {
                    setFreqDraft(e.target.value);
                    const n = Number(e.target.value);
                    if (Number.isFinite(n) && n >= EQ_MIN_FREQ_HZ && n <= EQ_MAX_FREQ_HZ) {
                      updateBand(
                        selectedBand,
                        { freqHz: Math.round(n) },
                        { autoEnableGlobal: true, saveImmediately: false },
                      );
                    }
                  }}
                  onBlur={(e) => commitFreqInput(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') {
                      commitFreqInput(freqDraft);
                    }
                  }}
                  className="no-number-spinner tech-label h-7 w-[62px] bg-pitch px-2 text-right tabular-nums text-white focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{
                    borderTop: '1px solid var(--border-grid)',
                    borderBottom: '1px solid var(--border-grid)',
                  }}
                />
                <button
                  type="button"
                  aria-label={`Increase Band ${selectedBand + 1} frequency`}
                  title="Increase Hz (Shift+Click for 1 Hz)"
                  onClick={(e) => stepFreqHz(1, e.shiftKey)}
                  className="tech-label flex h-7 w-6 items-center justify-center bg-pitch text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{ border: '1px solid var(--border-grid)' }}
                >
                  +
                </button>
              </div>
              <span
                className="tech-label"
                style={{ color: 'var(--text-secondary)' }}
              >
                HZ
              </span>
            </div>

            <label className="flex items-center gap-1.5">
              <span
                className="tech-label"
                style={{ color: 'var(--text-secondary)' }}
              >
                Q
              </span>
              <input
                type="range"
                min={EQ_MIN_Q}
                max={EQ_MAX_Q}
                step={0.05}
                value={activeBand.q}
                aria-label={`Band ${selectedBand + 1} Q factor`}
                onChange={(e) =>
                  updateBand(
                    selectedBand,
                    { q: Number(e.target.value) },
                    { autoEnableGlobal: false, saveImmediately: false },
                  )
                }
                onMouseUp={() => onChangeEq(channel.id, currentEq, true)}
                className="h-2 w-20 accent-white"
              />
              <span className="tech-label w-9 text-right tabular-nums text-white">
                {activeBand.q.toFixed(2)}
              </span>
            </label>

            <button
              type="button"
              onClick={() => {
                const def = createDefaultEqBands()[selectedBand];
                updateBand(
                  selectedBand,
                  def,
                  { autoEnableGlobal: false, saveImmediately: true },
                );
              }}
              className="tech-label px-2 py-1 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{ border: '1px solid var(--border-grid)' }}
            >
              RESET B{selectedBand + 1}
            </button>
          </div>
        </div>

        {/* Row 5: 10-Band Vertical Gain Strip */}
        <div className="grid grid-cols-10 gap-1.5">
          {Array.from({ length: EQ_BAND_COUNT }, (_, idx) => {
            const band = channel.eqBands[idx] ?? createDefaultEqBands()[idx];
            const isSel = idx === selectedBand;
            const isPass = band.kind === 'highpass' || band.kind === 'lowpass';
            const gain = isPass ? 0 : band.gainDb;
            const span = EQ_MAX_GAIN_DB - EQ_MIN_GAIN_DB;
            const normPct = ((gain - EQ_MIN_GAIN_DB) / span) * 100;
            const fillBottomPct = gain >= 0 ? 50 : normPct;
            const fillHeightPct = Math.abs(normPct - 50);
            const activeLook = channel.eqEnabled && band.enabled;

            return (
              <div
                key={idx}
                className="flex flex-col items-center gap-1.5"
                onPointerDown={() => setSelectedBand(idx)}
              >
                <button
                  type="button"
                  onClick={() => setSelectedBand(idx)}
                  aria-label={`Select Band ${idx + 1} (${Math.round(band.freqHz)} Hz)`}
                  className="tech-label w-full py-0.5 text-center tabular-nums focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{
                    backgroundColor: isSel ? '#FFFFFF' : '#000000',
                    color: isSel ? '#000000' : 'var(--text-secondary)',
                    border: isSel
                      ? '1px solid #FFFFFF'
                      : '1px solid var(--border-grid)',
                    fontWeight: isSel ? 700 : 400,
                  }}
                >
                  {formatFreqShort(band.freqHz)}
                </button>

                <div
                  className="relative h-[96px] w-7"
                  style={{
                    border: isSel
                      ? '1px solid #FFFFFF'
                      : '1px solid var(--border-grid)',
                    backgroundColor: '#000000',
                    opacity: band.enabled ? 1 : 0.4,
                  }}
                  onDoubleClick={() =>
                    updateBand(
                      idx,
                      { gainDb: 0 },
                      { autoEnableGlobal: false, saveImmediately: true },
                    )
                  }
                  title="Double-click for 0.0 dB"
                >
                  <div
                    aria-hidden="true"
                    className="pointer-events-none absolute inset-x-0 h-[1px]"
                    style={{
                      top: '50%',
                      backgroundColor: 'rgba(255, 255, 255, 0.35)',
                    }}
                  />

                  {!isPass && (
                    <div
                      aria-hidden="true"
                      className="pointer-events-none absolute inset-x-0"
                      style={{
                        bottom: `${fillBottomPct}%`,
                        height: `${fillHeightPct}%`,
                        backgroundColor: activeLook
                          ? '#FFFFFF'
                          : 'rgba(255, 255, 255, 0.35)',
                      }}
                    />
                  )}

                  <div
                    aria-hidden="true"
                    className="pointer-events-none absolute inset-x-0 h-[3px]"
                    style={{
                      bottom: `calc(${normPct}% - 1.5px)`,
                      backgroundColor: '#FFFFFF',
                      borderTop: '1px solid #000000',
                    }}
                  />

                  <input
                    type="range"
                    min={EQ_MIN_GAIN_DB}
                    max={EQ_MAX_GAIN_DB}
                    step={0.5}
                    value={gain}
                    disabled={isPass}
                    aria-label={`${channel.label} Band ${idx + 1} (${Math.round(band.freqHz)} Hz) gain`}
                    aria-valuetext={
                      isPass
                        ? band.kind.toUpperCase()
                        : `${formatEqDb(gain)} dB`
                    }
                    onChange={(e) => {
                      setSelectedBand(idx);
                      updateBand(
                        idx,
                        { enabled: true, gainDb: Number(e.target.value) },
                        { autoEnableGlobal: true, saveImmediately: false },
                      );
                    }}
                    className="fader-range-vertical relative z-10"
                  />
                </div>

                <span
                  className="tech-label tabular-nums"
                  style={{
                    color:
                      isPass || !band.enabled
                        ? 'var(--text-secondary)'
                        : '#FFFFFF',
                  }}
                >
                  {isPass
                    ? band.kind === 'highpass'
                      ? 'HPF'
                      : 'LPF'
                    : formatEqDb(gain)}
                </span>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
