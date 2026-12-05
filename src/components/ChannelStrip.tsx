import { useState } from 'react';
import {
  type AppSession,
  type AudioDeviceInfo,
  type ChannelState,
  type MicDspParams,
  type MixBus,
  UNITY_GAIN_NORM,
  formatNormalizedDb,
} from '../types/ipc';
import { VUMeterCanvas } from './VUMeterCanvas';

export interface ChannelStripProps {
  channel: ChannelState;
  sessions: AppSession[];
  inputDevices: AudioDeviceInfo[];
  metersRef: React.RefObject<Float32Array>;
  canRemove: boolean;
  micDsp: MicDspParams;
  onGainChange: (channelId: string, bus: MixBus, value: number) => void;
  onMuteToggle: (channelId: string, bus: MixBus, muted: boolean) => void;
  onSoloToggle: (channelId: string, solo: boolean) => void;
  onToggleLink: (channelId: string, linked: boolean) => void;
  onToggleDucking: (channelId: string, enabled: boolean, amountDb: number) => void;
  onOpenEq: (channelId: string) => void;
  onOpenVoiceFx: () => void;
  onOpenVst: (channelId: string) => void;
  onRename: (channelId: string, label: string) => void;
  onRemove: (channelId: string) => void;
  onChangeMicDsp: (dsp: MicDspParams) => void;
  onAssignApp: (pid: number, channelId: string) => void;
  onToggleAutoGame: (channelId: string, enabled: boolean) => void;
  onAssignMic: (channelId: string, deviceId: string | null) => void;
}

interface VerticalFaderProps {
  label: 'STR' | 'MON';
  variant: 'solid' | 'hollow';
  value: number;
  ariaLabel: string;
  onChange: (value: number) => void;
  onReset: () => void;
}

function VerticalFader({
  label,
  variant,
  value,
  ariaLabel,
  onChange,
  onReset,
}: VerticalFaderProps) {
  const clamped = Math.min(1, Math.max(0, value));
  const pct = clamped * 100;
  const dbText = formatNormalizedDb(clamped);

  return (
    <div className="flex flex-1 flex-col items-center gap-2">
      <span className="tech-label" style={{ color: 'var(--text-secondary)' }}>
        {label}
      </span>

      <div
        className="relative h-[200px] w-7"
        style={{ border: '1px solid var(--border-grid)', backgroundColor: '#000000' }}
        onDoubleClick={onReset}
        title="Double-click for 0.0 dB"
      >
        {variant === 'solid' ? (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0 bottom-0"
            style={{
              height: `${pct}%`,
              backgroundColor: '#FFFFFF',
            }}
          />
        ) : (
          <div
            aria-hidden="true"
            className="pointer-events-none absolute inset-x-0.5 bottom-0"
            style={{
              height: `${pct}%`,
              border: '1px solid #FFFFFF',
              borderBottom: 'none',
              backgroundColor: '#000000',
            }}
          />
        )}

        <div
          aria-hidden="true"
          className="pointer-events-none absolute inset-x-0 h-[3px]"
          style={{
            bottom: `calc(${pct}% - 1.5px)`,
            backgroundColor: '#FFFFFF',
            borderTop: variant === 'solid' ? '1px solid #000000' : 'none',
          }}
        />

        <input
          type="range"
          min={0}
          max={1}
          step={0.005}
          value={clamped}
          aria-label={ariaLabel}
          aria-valuetext={`${dbText} dB`}
          onChange={(e) => onChange(Number(e.target.value))}
          className="fader-range-vertical relative z-10"
        />
      </div>

      <span className="tech-label tabular-nums text-white">{dbText}</span>
    </div>
  );
}

export function ChannelStrip({
  channel,
  sessions,
  inputDevices,
  metersRef,
  canRemove,
  micDsp,
  onGainChange,
  onMuteToggle,
  onSoloToggle,
  onToggleLink,
  onToggleDucking,
  onOpenEq,
  onOpenVoiceFx,
  onOpenVst,
  onRename,
  onRemove,
  onChangeMicDsp,
  onAssignApp,
  onToggleAutoGame,
  onAssignMic,
}: ChannelStripProps) {
  const [editing, setEditing] = useState(false);
  const [draftLabel, setDraftLabel] = useState(channel.label);

  const anyVoiceFxActive =
    micDsp.hpfEnabled ||
    micDsp.rnnoise.enabled ||
    micDsp.gateEnabled ||
    micDsp.deesser.enabled ||
    micDsp.compressor.enabled ||
    micDsp.limiter.enabled;
  const anyVstActive = channel.vstSlots.some((s) => !s.bypassed);

  const cycleDuckAmount = () => {
    const steps = [-6, -10, -14, -18];
    const currentIdx = steps.findIndex(
      (s) => Math.abs(s - Math.round(channel.duckAmountDb)) <= 1,
    );
    const nextDb = steps[(currentIdx + 1) % steps.length];
    onToggleDucking(channel.id, true, nextDb);
  };

  const commitRename = () => {
    setEditing(false);
    const trimmed = draftLabel.trim().toUpperCase();
    if (trimmed && trimmed !== channel.label) {
      onRename(channel.id, trimmed);
    } else {
      setDraftLabel(channel.label);
    }
  };

  return (
    <section
      aria-label={`${channel.label} channel strip`}
      className="flex h-full min-w-[208px] flex-1 flex-col justify-between overflow-hidden bg-pitch p-3"
      style={{ borderRight: '1px solid var(--border-grid)' }}
    >
      {/* Header + Inline Rename + Physical Mic or Windows Process Loopback Picker */}
      <div className="flex min-w-0 flex-col gap-2">
        <div className="flex h-5 items-center justify-between gap-1">
          {editing ? (
            <input
              type="text"
              value={draftLabel}
              maxLength={12}
              autoFocus
              aria-label={`Rename ${channel.label} channel`}
              onChange={(e) => setDraftLabel(e.target.value.toUpperCase())}
              onBlur={commitRename}
              onKeyDown={(e) => {
                if (e.key === 'Enter') commitRename();
                if (e.key === 'Escape') {
                  setDraftLabel(channel.label);
                  setEditing(false);
                }
              }}
              className="tech-label h-5 min-w-0 w-28 bg-pitch px-1 font-bold text-white focus-visible:outline-none"
              style={{ border: '1px solid #FFFFFF' }}
            />
          ) : (
            <h2
              className="tech-label m-0 min-w-0 cursor-text truncate font-bold text-white"
              title="Double-click to rename channel"
              onDoubleClick={() => {
                setDraftLabel(channel.label);
                setEditing(true);
              }}
            >
              {channel.label}
            </h2>
          )}

          <div className="flex shrink-0 items-center gap-1.5">
            {channel.kind === 'app' && (channel.index === 1 || channel.autoGame) && (
              <button
                type="button"
                aria-pressed={channel.autoGame}
                aria-label={`Toggle auto active game detection for ${channel.label}`}
                title="Auto-detect active game (manual selection or SCAN APPS overrides)"
                onClick={() => onToggleAutoGame(channel.id, !channel.autoGame)}
                className="tech-label inline-flex h-5 items-center justify-center px-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: channel.autoGame ? '#FFFFFF' : '#000000',
                  color: channel.autoGame ? '#000000' : '#FFFFFF',
                  border: channel.autoGame
                    ? '1px solid #FFFFFF'
                    : '1px solid var(--border-grid)',
                  fontWeight: channel.autoGame ? 700 : 400,
                }}
              >
                AUTO
              </button>
            )}
            <span
              className="tech-label whitespace-nowrap tabular-nums"
              style={{ color: 'var(--text-secondary)' }}
            >
              {channel.kind === 'mic' ? 'MIC IN' : `CH ${channel.index + 1}`}
            </span>
            {channel.kind === 'app' && canRemove && (
              <button
                type="button"
                aria-label={`Remove ${channel.label} channel`}
                onClick={() => onRemove(channel.id)}
                className="tech-label inline-flex h-5 w-5 items-center justify-center text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{ border: '1px solid var(--border-grid)' }}
              >
                ×
              </button>
            )}
          </div>
        </div>

        {channel.kind === 'mic' ? (
          <select
            aria-label={`${channel.label} physical microphone`}
            value={channel.assignedDeviceId ?? ''}
            onChange={(e) =>
              onAssignMic(channel.id, e.target.value ? e.target.value : null)
            }
            className="tech-label h-7 min-w-0 w-full truncate bg-pitch px-2 text-white focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <option value="">UNASSIGNED</option>
            {channel.assignedDeviceId !== null &&
              !inputDevices.some((d) => d.id === channel.assignedDeviceId) && (
                <option value={channel.assignedDeviceId}>
                  {(channel.assignedDeviceName ?? 'MICROPHONE').toUpperCase()}
                </option>
              )}
            {inputDevices.map((d) => (
              <option key={d.id} value={d.id}>
                {d.isDefault ? '[DEF] ' : ''}
                {d.name.toUpperCase()}
              </option>
            ))}
          </select>
        ) : (
          <select
            aria-label={`${channel.label} application source`}
            value={channel.assignedPid ?? (channel.autoGame ? -1 : 0)}
            onChange={(e) => {
              const selected = Number(e.target.value);
              if (selected === -1) {
                onToggleAutoGame(channel.id, true);
              } else {
                onAssignApp(selected, channel.id);
              }
            }}
            className="tech-label h-7 min-w-0 w-full truncate bg-pitch px-2 text-white focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            {(channel.index === 1 || channel.autoGame) && (
              <option value={-1}>
                {channel.autoGame && channel.assignedPid === null
                  ? 'AUTO: SCANNING GAME...'
                  : 'AUTO: DETECT ACTIVE GAME'}
              </option>
            )}
            <option value={0}>
              {channel.autoGame
                ? 'UNASSIGNED (MANUAL)'
                : channel.savedAppName
                  ? `AUTO: ${channel.savedAppName.toUpperCase()}`
                  : 'UNASSIGNED'}
            </option>
            {channel.assignedPid !== null &&
              !sessions.some((s) => s.pid === channel.assignedPid) && (
                <option value={channel.assignedPid}>
                  {channel.autoGame ? 'AUTO: ' : ''}
                  {(channel.assignedAppName ?? `PID ${channel.assignedPid}`).toUpperCase()}
                </option>
              )}
            {sessions.map((s) => (
              <option key={s.pid} value={s.pid}>
                {channel.autoGame && channel.assignedPid === s.pid ? 'AUTO: ' : ''}
                {s.processName.toUpperCase()} ({s.pid})
              </option>
            ))}
          </select>
        )}
      </div>

      {/* Dual Faders (STR solid / MON hollow) + 60 FPS Canvas VU Meter */}
      <div className="my-3 flex items-center justify-center gap-3">
        <VerticalFader
          label="STR"
          variant="solid"
          value={channel.streamGain}
          ariaLabel={`${channel.label} stream fader`}
          onChange={(v) => onGainChange(channel.id, 'stream', v)}
          onReset={() => onGainChange(channel.id, 'stream', UNITY_GAIN_NORM)}
        />

        <VUMeterCanvas
          channelIndex={channel.index}
          metersRef={metersRef}
          width={28}
          height={200}
        />

        <VerticalFader
          label="MON"
          variant="hollow"
          value={channel.monitorGain}
          ariaLabel={`${channel.label} monitor fader`}
          onChange={(v) => onGainChange(channel.id, 'monitor', v)}
          onReset={() => onGainChange(channel.id, 'monitor', UNITY_GAIN_NORM)}
        />
      </div>

      {/* Status & DSP Buttons (Strict B&W Inversion, Uniform 3-Row Grid) */}
      <div className="flex flex-col gap-1.5">
        {channel.kind === 'mic' ? (
          <div className="grid grid-cols-[1.25fr_1fr_0.85fr] gap-1.5">
            <button
              type="button"
              aria-pressed={micDsp.rnnoise.enabled}
              onClick={() =>
                onChangeMicDsp({
                  ...micDsp,
                  rnnoise: {
                    ...micDsp.rnnoise,
                    enabled: !micDsp.rnnoise.enabled,
                  },
                })
              }
              className="tech-label whitespace-nowrap px-1 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                backgroundColor: micDsp.rnnoise.enabled ? '#FFFFFF' : '#000000',
                color: micDsp.rnnoise.enabled ? '#000000' : '#FFFFFF',
                border: micDsp.rnnoise.enabled
                  ? '1px solid #FFFFFF'
                  : '1px solid rgba(255, 255, 255, 0.25)',
                fontWeight: micDsp.rnnoise.enabled ? 700 : 400,
              }}
            >
              RNNOISE
            </button>

            <button
              type="button"
              aria-pressed={micDsp.compressor.enabled}
              onClick={() =>
                onChangeMicDsp({
                  ...micDsp,
                  compressor: {
                    ...micDsp.compressor,
                    enabled: !micDsp.compressor.enabled,
                  },
                })
              }
              className="tech-label whitespace-nowrap px-1 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                backgroundColor: micDsp.compressor.enabled ? '#FFFFFF' : '#000000',
                color: micDsp.compressor.enabled ? '#000000' : '#FFFFFF',
                border: micDsp.compressor.enabled
                  ? '1px solid #FFFFFF'
                  : '1px solid rgba(255, 255, 255, 0.25)',
                fontWeight: micDsp.compressor.enabled ? 700 : 400,
              }}
            >
              COMP
            </button>

            <button
              type="button"
              aria-label="Open MIC Voice FX chain"
              aria-pressed={anyVoiceFxActive}
              onClick={onOpenVoiceFx}
              className="tech-label whitespace-nowrap px-1 py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                backgroundColor: anyVoiceFxActive ? '#FFFFFF' : '#000000',
                color: anyVoiceFxActive ? '#000000' : '#FFFFFF',
                border: anyVoiceFxActive
                  ? '1px solid #FFFFFF'
                  : '1px solid rgba(255, 255, 255, 0.25)',
                fontWeight: anyVoiceFxActive ? 700 : 400,
              }}
            >
              FX
            </button>
          </div>
        ) : (
          <div className="grid grid-cols-2 gap-1.5">
            <button
              type="button"
              aria-pressed={channel.duckEnabled}
              title="Auto-duck volume when speaking into MIC"
              onClick={() =>
                onToggleDucking(
                  channel.id,
                  !channel.duckEnabled,
                  channel.duckAmountDb,
                )
              }
              className="tech-label py-1 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                backgroundColor: channel.duckEnabled ? '#FFFFFF' : '#000000',
                color: channel.duckEnabled ? '#000000' : '#FFFFFF',
                border: channel.duckEnabled
                  ? '1px solid #FFFFFF'
                  : '1px solid rgba(255, 255, 255, 0.25)',
                fontWeight: channel.duckEnabled ? 700 : 400,
              }}
            >
              DUCK
            </button>

            <button
              type="button"
              title="Click to cycle ducking depth (-6 / -10 / -14 / -18 dB)"
              onClick={cycleDuckAmount}
              className="tech-label py-1 tabular-nums text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{
                border: '1px solid rgba(255, 255, 255, 0.25)',
              }}
            >
              {Math.round(channel.duckAmountDb)} DB
            </button>
          </div>
        )}

        <div className="grid grid-cols-2 gap-1.5">
          <button
            type="button"
            aria-pressed={channel.streamMute}
            onClick={() => onMuteToggle(channel.id, 'stream', !channel.streamMute)}
            className="tech-label py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{
              backgroundColor: channel.streamMute ? '#FFFFFF' : '#000000',
              color: channel.streamMute ? '#000000' : '#FFFFFF',
              border: channel.streamMute
                ? '1px solid #FFFFFF'
                : '1px solid rgba(255, 255, 255, 0.25)',
              fontWeight: channel.streamMute ? 700 : 400,
            }}
          >
            MUTE STR
          </button>

          <button
            type="button"
            aria-pressed={channel.monitorMute}
            onClick={() => onMuteToggle(channel.id, 'monitor', !channel.monitorMute)}
            className="tech-label py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{
              backgroundColor: channel.monitorMute ? '#FFFFFF' : '#000000',
              color: channel.monitorMute ? '#000000' : '#FFFFFF',
              border: channel.monitorMute
                ? '1px solid #FFFFFF'
                : '1px solid rgba(255, 255, 255, 0.25)',
              fontWeight: channel.monitorMute ? 700 : 400,
            }}
          >
            MUTE MON
          </button>
        </div>

        <div className="grid grid-cols-4 gap-1.5">
          <button
            type="button"
            aria-pressed={channel.solo}
            onClick={() => onSoloToggle(channel.id, !channel.solo)}
            className="tech-label py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{
              backgroundColor: channel.solo ? '#FFFFFF' : '#000000',
              color: channel.solo ? '#000000' : '#FFFFFF',
              border: channel.solo
                ? '1px solid #FFFFFF'
                : '1px solid rgba(255, 255, 255, 0.25)',
              fontWeight: channel.solo ? 700 : 400,
            }}
          >
            SOLO
          </button>

          <button
            type="button"
            aria-pressed={channel.linked}
            onClick={() => onToggleLink(channel.id, !channel.linked)}
            className="tech-label py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{
              backgroundColor: channel.linked ? '#FFFFFF' : '#000000',
              color: channel.linked ? '#000000' : '#FFFFFF',
              border: channel.linked
                ? '1px solid #FFFFFF'
                : '1px solid rgba(255, 255, 255, 0.25)',
              fontWeight: channel.linked ? 700 : 400,
            }}
          >
            LINK
          </button>

          <button
            type="button"
            aria-label={`Open equalizer for ${channel.label}`}
            aria-pressed={channel.eqEnabled}
            onClick={() => onOpenEq(channel.id)}
            className="tech-label py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{
              backgroundColor: channel.eqEnabled ? '#FFFFFF' : '#000000',
              color: channel.eqEnabled ? '#000000' : '#FFFFFF',
              border: channel.eqEnabled
                ? '1px solid #FFFFFF'
                : '1px solid rgba(255, 255, 255, 0.25)',
              fontWeight: channel.eqEnabled ? 700 : 400,
            }}
          >
            EQ
          </button>

          <button
            type="button"
            aria-label={`Open VST rack for ${channel.label}`}
            aria-pressed={anyVstActive}
            onClick={() => onOpenVst(channel.id)}
            className="tech-label py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
            style={{
              backgroundColor: anyVstActive ? '#FFFFFF' : '#000000',
              color: anyVstActive ? '#000000' : '#FFFFFF',
              border: anyVstActive
                ? '1px solid #FFFFFF'
                : '1px solid rgba(255, 255, 255, 0.25)',
              fontWeight: anyVstActive ? 700 : 400,
            }}
          >
            VST
          </button>
        </div>
      </div>
    </section>
  );
}
