import { useEffect, useRef } from 'react';
import { type MicDspParams, createDefaultMicDsp } from '../types/ipc';

export interface VoiceFxModalProps {
  dsp: MicDspParams;
  micFxTelemetryRef: React.RefObject<Float32Array>;
  onChangeDsp: (dsp: MicDspParams, saveImmediately?: boolean) => void;
  onInspect: (enabled: boolean) => void;
  onClose: () => void;
}

const TELEMETRY_W = 796;
const TELEMETRY_H = 38;

interface VoiceFxPreset {
  label: string;
  dsp: MicDspParams;
}

const VOICE_FX_PRESETS: ReadonlyArray<VoiceFxPreset> = [
  {
    label: 'FLAT / OFF',
    dsp: createDefaultMicDsp(),
  },
  {
    label: 'STREAM PRO',
    dsp: {
      hpfEnabled: true,
      hpfFreqHz: 85,
      rnnoise: { enabled: true, strength: 0.9, vadThreshold: 0 },
      gateEnabled: true,
      gateThresholdDb: -46,
      gateReleaseMs: 140,
      deesser: { enabled: true, freqHz: 6500, thresholdDb: -22, maxReductionDb: 4 },
      compressor: {
        enabled: true,
        thresholdDb: -20,
        ratio: 4.0,
        attackMs: 8,
        releaseMs: 120,
        makeupDb: 6,
      },
      limiter: { enabled: true, ceilingDb: -1.0 },
    },
  },
  {
    label: 'FAR MIC',
    dsp: {
      hpfEnabled: true,
      hpfFreqHz: 85,
      rnnoise: { enabled: true, strength: 1.0, vadThreshold: 0 },
      gateEnabled: false,
      gateThresholdDb: -54,
      gateReleaseMs: 180,
      deesser: { enabled: true, freqHz: 6500, thresholdDb: -20, maxReductionDb: 5 },
      compressor: {
        enabled: true,
        thresholdDb: -28,
        ratio: 5.0,
        attackMs: 6,
        releaseMs: 160,
        makeupDb: 13,
      },
      limiter: { enabled: true, ceilingDb: -1.0 },
    },
  },
  {
    label: 'BROADCAST',
    dsp: {
      hpfEnabled: true,
      hpfFreqHz: 95,
      rnnoise: { enabled: true, strength: 0.85, vadThreshold: 0 },
      gateEnabled: true,
      gateThresholdDb: -44,
      gateReleaseMs: 120,
      deesser: { enabled: true, freqHz: 6000, thresholdDb: -21, maxReductionDb: 5.5 },
      compressor: {
        enabled: true,
        thresholdDb: -18,
        ratio: 4.5,
        attackMs: 5,
        releaseMs: 100,
        makeupDb: 7,
      },
      limiter: { enabled: true, ceilingDb: -0.8 },
    },
  },
  {
    label: 'NOISY ROOM',
    dsp: {
      hpfEnabled: true,
      hpfFreqHz: 110,
      rnnoise: { enabled: true, strength: 1.0, vadThreshold: 0.35 },
      gateEnabled: true,
      gateThresholdDb: -40,
      gateReleaseMs: 110,
      deesser: { enabled: true, freqHz: 6800, thresholdDb: -24, maxReductionDb: 4 },
      compressor: {
        enabled: true,
        thresholdDb: -22,
        ratio: 4.0,
        attackMs: 8,
        releaseMs: 140,
        makeupDb: 7,
      },
      limiter: { enabled: true, ceilingDb: -1.0 },
    },
  },
];

interface ParamRowProps {
  label: string;
  valueText: string;
  min: number;
  max: number;
  step: number;
  value: number;
  defaultValue: number;
  ariaLabel: string;
  onChange: (val: number) => void;
  onCommit: () => void;
  onReset: (val: number) => void;
}

function ParamRow({
  label,
  valueText,
  min,
  max,
  step,
  value,
  defaultValue,
  ariaLabel,
  onChange,
  onCommit,
  onReset,
}: ParamRowProps) {
  return (
    <label
      className="flex items-center justify-between gap-2"
      onDoubleClick={() => onReset(defaultValue)}
      title="Double-click to reset default"
    >
      <span
        className="tech-label w-20 shrink-0"
        style={{ color: 'var(--text-secondary)' }}
      >
        {label}
      </span>
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        aria-label={ariaLabel}
        onChange={(e) => onChange(Number(e.target.value))}
        onPointerUp={onCommit}
        onKeyUp={onCommit}
        className="h-2 flex-1 accent-white"
      />
      <span className="tech-label w-16 shrink-0 text-right tabular-nums text-white">
        {valueText}
      </span>
    </label>
  );
}

export function VoiceFxModal({
  dsp,
  micFxTelemetryRef,
  onChangeDsp,
  onInspect,
  onClose,
}: VoiceFxModalProps) {
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  useEffect(() => {
    onInspect(true);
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
      onInspect(false);
      previousFocus?.focus?.();
    };
  }, [onInspect, onClose]);

  useEffect(() => {
    let rafId = 0;
    let smoothedGr = 0;
    let smoothedVad = 0;

    const draw = () => {
      const canvas = canvasRef.current;
      if (canvas) {
        const dpr = Math.max(1, window.devicePixelRatio || 1);
        const targetW = Math.round(TELEMETRY_W * dpr);
        const targetH = Math.round(TELEMETRY_H * dpr);
        if (canvas.width !== targetW || canvas.height !== targetH) {
          canvas.width = targetW;
          canvas.height = targetH;
        }
        const ctx = canvas.getContext('2d');
        if (ctx) {
          const tel = micFxTelemetryRef.current;
          const rawGr = Math.min(24, Math.max(0, tel?.[0] ?? 0));
          const rawVad = Math.min(1, Math.max(0, tel?.[1] ?? 0));
          smoothedGr = rawGr > smoothedGr ? rawGr : smoothedGr * 0.86 + rawGr * 0.14;
          smoothedVad = rawVad * 0.35 + smoothedVad * 0.65;

          ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
          ctx.fillStyle = '#000000';
          ctx.fillRect(0, 0, TELEMETRY_W, TELEMETRY_H);

          const halfW = Math.floor((TELEMETRY_W - 16) / 2);

          // Left gauge: Compressor Gain Reduction (0..24 dB right-to-left or bar)
          ctx.font = '10px Helvetica, Arial, sans-serif';
          ctx.fillStyle = 'rgba(255, 255, 255, 0.65)';
          ctx.fillText('COMP GAIN REDUCTION', 0, 11);
          ctx.fillStyle = '#FFFFFF';
          ctx.textAlign = 'right';
          ctx.fillText(`-${smoothedGr.toFixed(1)} DB`, halfW, 11);
          ctx.textAlign = 'left';

          ctx.strokeStyle = 'rgba(255, 255, 255, 0.25)';
          ctx.strokeRect(0.5, 17.5, halfW - 1, 14);
          const grFillW = Math.round((smoothedGr / 24) * (halfW - 4));
          if (grFillW > 0) {
            ctx.fillStyle = '#FFFFFF';
            ctx.fillRect(halfW - 2 - grFillW, 19, grFillW, 11);
          }

          // Right gauge: RNNoise Neural Voice Activity Probability (0..100%)
          const rx = halfW + 16;
          ctx.fillStyle = 'rgba(255, 255, 255, 0.65)';
          ctx.fillText('RNNOISE VOICE DETECT (VAD)', rx, 11);
          ctx.fillStyle = '#FFFFFF';
          ctx.textAlign = 'right';
          ctx.fillText(`${Math.round(smoothedVad * 100)}%`, rx + halfW, 11);
          ctx.textAlign = 'left';

          ctx.strokeStyle = 'rgba(255, 255, 255, 0.25)';
          ctx.strokeRect(rx + 0.5, 17.5, halfW - 1, 14);
          const vadFillW = Math.round(smoothedVad * (halfW - 4));
          if (vadFillW > 0) {
            ctx.fillStyle = '#FFFFFF';
            ctx.fillRect(rx + 2, 19, vadFillW, 11);
          }
        }
      }
      rafId = window.requestAnimationFrame(draw);
    };

    rafId = window.requestAnimationFrame(draw);
    return () => window.cancelAnimationFrame(rafId);
  }, [micFxTelemetryRef]);

  const patchDsp = (next: MicDspParams, saveImmediately = false) => {
    onChangeDsp(next, saveImmediately);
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
        aria-labelledby="voice-fx-title"
        className="w-[830px] max-h-[92vh] overflow-y-auto bg-pitch p-4 text-white"
        style={{ border: '1px solid #FFFFFF' }}
      >
        {/* Header */}
        <div
          className="flex items-center justify-between pb-2.5"
          style={{ borderBottom: '1px solid var(--border-grid)' }}
        >
          <div className="flex items-center gap-3">
            <h2 id="voice-fx-title" className="tech-label m-0 font-bold text-white">
              MIC — STREAMING VOICE FX CHAIN
            </h2>
            <span className="tech-label" style={{ color: 'var(--text-secondary)' }}>
              HPF → RNNOISE → GATE → DE-ESS → EQ → COMP → LIMITER
            </span>
          </div>

          <button
            ref={closeButtonRef}
            type="button"
            aria-label="Close Voice FX"
            onClick={onClose}
            className="tech-label flex h-7 w-7 items-center justify-center text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{ border: '1px solid #FFFFFF' }}
          >
            ×
          </button>
        </div>

        {/* Symmetrical Studio Presets */}
        <div className="my-2.5 flex items-center gap-2">
          <span
            className="tech-label shrink-0"
            style={{ color: 'var(--text-secondary)' }}
          >
            PRESETS
          </span>
          <div className="grid flex-1 grid-cols-5 gap-1.5">
            {VOICE_FX_PRESETS.map((preset) => (
              <button
                key={preset.label}
                type="button"
                onClick={() => patchDsp(preset.dsp, true)}
                className="tech-label flex h-7 w-full items-center justify-center whitespace-nowrap px-2 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{ border: '1px solid var(--border-grid)' }}
              >
                {preset.label}
              </button>
            ))}
          </div>
        </div>

        {/* Live 60 FPS Gain Reduction & RNNoise VAD Canvas */}
        <div
          className="mb-2.5 px-2.5 py-2"
          style={{ border: '1px solid var(--border-grid)' }}
        >
          <canvas
            ref={canvasRef}
            width={TELEMETRY_W}
            height={TELEMETRY_H}
            aria-label="Live compressor gain reduction and RNNoise VAD telemetry"
            className="block h-[38px] w-full"
          />
        </div>

        {/* Symmetrical 2x3 Modules Grid */}
        <div className="grid grid-cols-2 gap-2.5">
          {/* 01 High-Pass Filter */}
          <div
            className="flex flex-col gap-2 p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div className="flex items-center justify-between">
              <span className="tech-label font-bold text-white">
                01 HIGH-PASS RUMBLE FILTER
              </span>
              <button
                type="button"
                aria-pressed={dsp.hpfEnabled}
                onClick={() =>
                  patchDsp({ ...dsp, hpfEnabled: !dsp.hpfEnabled }, true)
                }
                className="tech-label h-6 w-12 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: dsp.hpfEnabled ? '#FFFFFF' : '#000000',
                  color: dsp.hpfEnabled ? '#000000' : '#FFFFFF',
                  border: dsp.hpfEnabled
                    ? '1px solid #FFFFFF'
                    : '1px solid var(--border-grid)',
                  fontWeight: dsp.hpfEnabled ? 700 : 400,
                }}
              >
                {dsp.hpfEnabled ? 'ON' : 'OFF'}
              </button>
            </div>
            <ParamRow
              label="CUTOFF"
              valueText={`${Math.round(dsp.hpfFreqHz)} HZ`}
              min={40}
              max={200}
              step={5}
              value={dsp.hpfFreqHz}
              defaultValue={80}
              ariaLabel="High-pass filter cutoff frequency"
              onChange={(v) => patchDsp({ ...dsp, hpfEnabled: true, hpfFreqHz: v })}
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) => patchDsp({ ...dsp, hpfFreqHz: v }, true)}
            />
          </div>

          {/* 02 RNNoise Neural Suppressor */}
          <div
            className="flex flex-col gap-2 p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div className="flex items-center justify-between">
              <span className="tech-label font-bold text-white">
                02 RNNOISE AI SUPPRESSOR
              </span>
              <button
                type="button"
                aria-pressed={dsp.rnnoise.enabled}
                onClick={() =>
                  patchDsp(
                    {
                      ...dsp,
                      rnnoise: { ...dsp.rnnoise, enabled: !dsp.rnnoise.enabled },
                    },
                    true,
                  )
                }
                className="tech-label h-6 w-12 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: dsp.rnnoise.enabled ? '#FFFFFF' : '#000000',
                  color: dsp.rnnoise.enabled ? '#000000' : '#FFFFFF',
                  border: dsp.rnnoise.enabled
                    ? '1px solid #FFFFFF'
                    : '1px solid var(--border-grid)',
                  fontWeight: dsp.rnnoise.enabled ? 700 : 400,
                }}
              >
                {dsp.rnnoise.enabled ? 'ON' : 'OFF'}
              </button>
            </div>
            <ParamRow
              label="STRENGTH"
              valueText={`${Math.round(dsp.rnnoise.strength * 100)}%`}
              min={0}
              max={1}
              step={0.05}
              value={dsp.rnnoise.strength}
              defaultValue={1.0}
              ariaLabel="RNNoise wet strength"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  rnnoise: { ...dsp.rnnoise, enabled: true, strength: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp({ ...dsp, rnnoise: { ...dsp.rnnoise, strength: v } }, true)
              }
            />
            <ParamRow
              label="VAD GATE"
              valueText={
                dsp.rnnoise.vadThreshold <= 0.01
                  ? 'OFF'
                  : `${Math.round(dsp.rnnoise.vadThreshold * 100)}%`
              }
              min={0}
              max={0.95}
              step={0.05}
              value={dsp.rnnoise.vadThreshold}
              defaultValue={0}
              ariaLabel="RNNoise VAD grace gate threshold"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  rnnoise: { ...dsp.rnnoise, enabled: true, vadThreshold: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, rnnoise: { ...dsp.rnnoise, vadThreshold: v } },
                  true,
                )
              }
            />
          </div>

          {/* 03 Noise Gate */}
          <div
            className="flex flex-col gap-2 p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div className="flex items-center justify-between">
              <span className="tech-label font-bold text-white">03 NOISE GATE</span>
              <button
                type="button"
                aria-pressed={dsp.gateEnabled}
                onClick={() =>
                  patchDsp({ ...dsp, gateEnabled: !dsp.gateEnabled }, true)
                }
                className="tech-label h-6 w-12 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: dsp.gateEnabled ? '#FFFFFF' : '#000000',
                  color: dsp.gateEnabled ? '#000000' : '#FFFFFF',
                  border: dsp.gateEnabled
                    ? '1px solid #FFFFFF'
                    : '1px solid var(--border-grid)',
                  fontWeight: dsp.gateEnabled ? 700 : 400,
                }}
              >
                {dsp.gateEnabled ? 'ON' : 'OFF'}
              </button>
            </div>
            <ParamRow
              label="THRESH"
              valueText={`${dsp.gateThresholdDb.toFixed(0)} DB`}
              min={-70}
              max={-15}
              step={1}
              value={dsp.gateThresholdDb}
              defaultValue={-45}
              ariaLabel="Noise gate open threshold"
              onChange={(v) =>
                patchDsp({ ...dsp, gateEnabled: true, gateThresholdDb: v })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) => patchDsp({ ...dsp, gateThresholdDb: v }, true)}
            />
            <ParamRow
              label="RELEASE"
              valueText={`${Math.round(dsp.gateReleaseMs)} MS`}
              min={30}
              max={500}
              step={10}
              value={dsp.gateReleaseMs}
              defaultValue={150}
              ariaLabel="Noise gate release time"
              onChange={(v) =>
                patchDsp({ ...dsp, gateEnabled: true, gateReleaseMs: v })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) => patchDsp({ ...dsp, gateReleaseMs: v }, true)}
            />
          </div>

          {/* 04 Split-Band De-Esser */}
          <div
            className="flex flex-col gap-2 p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div className="flex items-center justify-between">
              <span className="tech-label font-bold text-white">
                04 SPLIT-BAND DE-ESSER
              </span>
              <button
                type="button"
                aria-pressed={dsp.deesser.enabled}
                onClick={() =>
                  patchDsp(
                    {
                      ...dsp,
                      deesser: { ...dsp.deesser, enabled: !dsp.deesser.enabled },
                    },
                    true,
                  )
                }
                className="tech-label h-6 w-12 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: dsp.deesser.enabled ? '#FFFFFF' : '#000000',
                  color: dsp.deesser.enabled ? '#000000' : '#FFFFFF',
                  border: dsp.deesser.enabled
                    ? '1px solid #FFFFFF'
                    : '1px solid var(--border-grid)',
                  fontWeight: dsp.deesser.enabled ? 700 : 400,
                }}
              >
                {dsp.deesser.enabled ? 'ON' : 'OFF'}
              </button>
            </div>
            <ParamRow
              label="SIBILANCE"
              valueText={`${(dsp.deesser.freqHz / 1000).toFixed(1)} KHZ`}
              min={4000}
              max={10000}
              step={250}
              value={dsp.deesser.freqHz}
              defaultValue={6500}
              ariaLabel="De-esser target frequency"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  deesser: { ...dsp.deesser, enabled: true, freqHz: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp({ ...dsp, deesser: { ...dsp.deesser, freqHz: v } }, true)
              }
            />
            <ParamRow
              label="THRESH"
              valueText={`${dsp.deesser.thresholdDb.toFixed(0)} DB`}
              min={-45}
              max={-6}
              step={1}
              value={dsp.deesser.thresholdDb}
              defaultValue={-22}
              ariaLabel="De-esser threshold"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  deesser: { ...dsp.deesser, enabled: true, thresholdDb: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, deesser: { ...dsp.deesser, thresholdDb: v } },
                  true,
                )
              }
            />
            <ParamRow
              label="MAX CUT"
              valueText={`${dsp.deesser.maxReductionDb.toFixed(1)} DB`}
              min={0}
              max={12}
              step={0.5}
              value={dsp.deesser.maxReductionDb}
              defaultValue={5}
              ariaLabel="De-esser maximum reduction"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  deesser: { ...dsp.deesser, enabled: true, maxReductionDb: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, deesser: { ...dsp.deesser, maxReductionDb: v } },
                  true,
                )
              }
            />
          </div>

          {/* 05 Broadcast Compressor (Distant / Far Mic Lift) */}
          <div
            className="flex flex-col gap-1.5 p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div className="flex items-center justify-between">
              <span className="tech-label font-bold text-white">
                05 VOCAL COMPRESSOR
              </span>
              <button
                type="button"
                aria-pressed={dsp.compressor.enabled}
                onClick={() =>
                  patchDsp(
                    {
                      ...dsp,
                      compressor: {
                        ...dsp.compressor,
                        enabled: !dsp.compressor.enabled,
                      },
                    },
                    true,
                  )
                }
                className="tech-label h-6 w-12 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: dsp.compressor.enabled ? '#FFFFFF' : '#000000',
                  color: dsp.compressor.enabled ? '#000000' : '#FFFFFF',
                  border: dsp.compressor.enabled
                    ? '1px solid #FFFFFF'
                    : '1px solid var(--border-grid)',
                  fontWeight: dsp.compressor.enabled ? 700 : 400,
                }}
              >
                {dsp.compressor.enabled ? 'ON' : 'OFF'}
              </button>
            </div>
            <ParamRow
              label="THRESH"
              valueText={`${dsp.compressor.thresholdDb.toFixed(0)} DB`}
              min={-40}
              max={0}
              step={1}
              value={dsp.compressor.thresholdDb}
              defaultValue={-20}
              ariaLabel="Compressor threshold"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  compressor: { ...dsp.compressor, enabled: true, thresholdDb: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, compressor: { ...dsp.compressor, thresholdDb: v } },
                  true,
                )
              }
            />
            <ParamRow
              label="RATIO"
              valueText={`${dsp.compressor.ratio.toFixed(1)}:1`}
              min={1}
              max={20}
              step={0.5}
              value={dsp.compressor.ratio}
              defaultValue={4.0}
              ariaLabel="Compressor ratio"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  compressor: { ...dsp.compressor, enabled: true, ratio: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, compressor: { ...dsp.compressor, ratio: v } },
                  true,
                )
              }
            />
            <ParamRow
              label="ATTACK"
              valueText={`${Math.round(dsp.compressor.attackMs)} MS`}
              min={1}
              max={100}
              step={1}
              value={dsp.compressor.attackMs}
              defaultValue={8}
              ariaLabel="Compressor attack"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  compressor: { ...dsp.compressor, enabled: true, attackMs: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, compressor: { ...dsp.compressor, attackMs: v } },
                  true,
                )
              }
            />
            <ParamRow
              label="RELEASE"
              valueText={`${Math.round(dsp.compressor.releaseMs)} MS`}
              min={20}
              max={1000}
              step={10}
              value={dsp.compressor.releaseMs}
              defaultValue={120}
              ariaLabel="Compressor release"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  compressor: { ...dsp.compressor, enabled: true, releaseMs: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, compressor: { ...dsp.compressor, releaseMs: v } },
                  true,
                )
              }
            />
            <ParamRow
              label="MAKE-UP"
              valueText={`+${dsp.compressor.makeupDb.toFixed(1)} DB`}
              min={0}
              max={24}
              step={0.5}
              value={dsp.compressor.makeupDb}
              defaultValue={6}
              ariaLabel="Compressor make-up gain"
              onChange={(v) =>
                patchDsp({
                  ...dsp,
                  compressor: { ...dsp.compressor, enabled: true, makeupDb: v },
                })
              }
              onCommit={() => patchDsp(dsp, true)}
              onReset={(v) =>
                patchDsp(
                  { ...dsp, compressor: { ...dsp.compressor, makeupDb: v } },
                  true,
                )
              }
            />
          </div>

          {/* 06 Mic Brickwall Limiter */}
          <div
            className="flex flex-col justify-between gap-2 p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between">
                <span className="tech-label font-bold text-white">
                  06 BRICKWALL LIMITER
                </span>
                <button
                  type="button"
                  aria-pressed={dsp.limiter.enabled}
                  onClick={() =>
                    patchDsp(
                      {
                        ...dsp,
                        limiter: { ...dsp.limiter, enabled: !dsp.limiter.enabled },
                      },
                      true,
                    )
                  }
                  className="tech-label h-6 w-12 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{
                    backgroundColor: dsp.limiter.enabled ? '#FFFFFF' : '#000000',
                    color: dsp.limiter.enabled ? '#000000' : '#FFFFFF',
                    border: dsp.limiter.enabled
                      ? '1px solid #FFFFFF'
                      : '1px solid var(--border-grid)',
                    fontWeight: dsp.limiter.enabled ? 700 : 400,
                  }}
                >
                  {dsp.limiter.enabled ? 'ON' : 'OFF'}
                </button>
              </div>
              <ParamRow
                label="CEILING"
                valueText={`${dsp.limiter.ceilingDb.toFixed(1)} DB`}
                min={-6.0}
                max={-0.1}
                step={0.1}
                value={dsp.limiter.ceilingDb}
                defaultValue={-1.0}
                ariaLabel="Brickwall limiter ceiling"
                onChange={(v) =>
                  patchDsp({
                    ...dsp,
                    limiter: { ...dsp.limiter, enabled: true, ceilingDb: v },
                  })
                }
                onCommit={() => patchDsp(dsp, true)}
                onReset={(v) =>
                  patchDsp(
                    { ...dsp, limiter: { ...dsp.limiter, ceilingDb: v } },
                    true,
                  )
                }
              />
            </div>

            <div
              className="pt-2"
              style={{ borderTop: '1px solid var(--border-grid)' }}
            >
              <p
                className="tech-label m-0"
                style={{ color: 'var(--text-secondary)' }}
              >
                TIP: USE PRESET &quot;FAR MIC&quot; FOR DISTANT SPEECH PICKUP WITHOUT CLIPPING ON SHOUTS.
              </p>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
