import {
  type AudioDeviceInfo,
  type MasterBusState,
  type MixBus,
  UNITY_GAIN_NORM,
  formatNormalizedDb,
} from '../types/ipc';
import { VUMeterCanvas } from './VUMeterCanvas';

export interface MasterSectionProps {
  masterMonitor: MasterBusState;
  masterStream: MasterBusState;
  devices: AudioDeviceInfo[];
  metersRef: React.RefObject<Float32Array>;
  masterLimiter: boolean;
  onMasterGain: (bus: MixBus, value: number) => void;
  onMasterMute: (bus: MixBus, muted: boolean) => void;
  onSelectDevice: (bus: MixBus, deviceId: string | null) => void;
  onToggleLimiter: (enabled: boolean) => void;
}

interface MasterBusColumnProps {
  title: string;
  variant: 'solid' | 'hollow';
  state: MasterBusState;
  devices: AudioDeviceInfo[];
  metersRef: React.RefObject<Float32Array>;
  onGain: (value: number) => void;
  onMute: (muted: boolean) => void;
  onDevice: (deviceId: string | null) => void;
}

function MasterBusColumn({
  title,
  variant,
  state,
  devices,
  metersRef,
  onGain,
  onMute,
  onDevice,
}: MasterBusColumnProps) {
  const clamped = Math.min(1, Math.max(0, state.gain));
  const pct = clamped * 100;
  const dbText = formatNormalizedDb(clamped);

  return (
    <div className="flex flex-1 flex-col justify-between gap-3">
      <div className="flex flex-col gap-1.5">
        <span className="tech-label font-bold text-white">{title}</span>
        <select
          aria-label={`${title} output device`}
          value={state.deviceId ?? ''}
          onChange={(e) => onDevice(e.target.value ? e.target.value : null)}
          className="tech-label w-full truncate bg-pitch px-1.5 py-1 text-white focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
          style={{ border: '1px solid var(--border-grid)' }}
        >
          <option value="">UNASSIGNED</option>
          {devices.map((d) => (
            <option key={d.id} value={d.id}>
              {d.isVirtual ? '[V] ' : ''}
              {d.name.toUpperCase()}
            </option>
          ))}
        </select>
      </div>

      <div className="flex items-center justify-center gap-2">
        <div className="flex flex-col items-center gap-1.5">
          <div
            className="relative h-[200px] w-7"
            style={{ border: '1px solid var(--border-grid)', backgroundColor: '#000000' }}
            onDoubleClick={() => onGain(UNITY_GAIN_NORM)}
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
              aria-label={`${title} master fader`}
              aria-valuetext={`${dbText} dB`}
              onChange={(e) => onGain(Number(e.target.value))}
              className="fader-range-vertical relative z-10"
            />
          </div>

          <span className="tech-label tabular-nums text-white">{dbText}</span>
        </div>

        <VUMeterCanvas
          channelIndex={state.meterIndex}
          metersRef={metersRef}
          width={24}
          height={200}
        />
      </div>

      <button
        type="button"
        aria-pressed={state.muted}
        onClick={() => onMute(!state.muted)}
        className="tech-label w-full py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
        style={{
          backgroundColor: state.muted ? '#FFFFFF' : '#000000',
          color: state.muted ? '#000000' : '#FFFFFF',
          border: state.muted
            ? '1px solid #FFFFFF'
            : '1px solid rgba(255, 255, 255, 0.25)',
          fontWeight: state.muted ? 700 : 400,
        }}
      >
        MUTE
      </button>
    </div>
  );
}

export function MasterSection({
  masterMonitor,
  masterStream,
  devices,
  metersRef,
  masterLimiter,
  onMasterGain,
  onMasterMute,
  onSelectDevice,
  onToggleLimiter,
}: MasterSectionProps) {
  return (
    <aside
      aria-label="Master outputs"
      className="flex h-full flex-col justify-between bg-pitch p-3"
      style={{ borderLeft: '1px solid var(--border-active)' }}
    >
      <div className="flex items-center justify-between">
        <h2 className="tech-label m-0 font-bold text-white">MASTER BUS</h2>
        <span className="tech-label" style={{ color: 'var(--text-secondary)' }}>
          OUT 1/2
        </span>
      </div>

      <div className="my-2 flex flex-1 gap-3">
        <MasterBusColumn
          title="MONITOR"
          variant="hollow"
          state={masterMonitor}
          devices={devices}
          metersRef={metersRef}
          onGain={(v) => onMasterGain('monitor', v)}
          onMute={(m) => onMasterMute('monitor', m)}
          onDevice={(id) => onSelectDevice('monitor', id)}
        />

        <MasterBusColumn
          title="STREAM"
          variant="solid"
          state={masterStream}
          devices={devices}
          metersRef={metersRef}
          onGain={(v) => onMasterGain('stream', v)}
          onMute={(m) => onMasterMute('stream', m)}
          onDevice={(id) => onSelectDevice('stream', id)}
        />
      </div>

      <button
        type="button"
        aria-pressed={masterLimiter}
        onClick={() => onToggleLimiter(!masterLimiter)}
        className="tech-label w-full py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
        style={{
          backgroundColor: masterLimiter ? '#FFFFFF' : '#000000',
          color: masterLimiter ? '#000000' : '#FFFFFF',
          border: masterLimiter
            ? '1px solid #FFFFFF'
            : '1px solid rgba(255, 255, 255, 0.25)',
          fontWeight: masterLimiter ? 700 : 400,
        }}
      >
        LIMITER -0.5 DB
      </button>
    </aside>
  );
}
