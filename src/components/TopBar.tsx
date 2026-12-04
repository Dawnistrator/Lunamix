import type { EngineStatus } from '../types/ipc';

export interface TopBarProps {
  status: EngineStatus;
  activeProfile: string;
  profiles: readonly string[];
  isConnected: boolean;
  canAddChannel: boolean;
  autoStart: boolean;
  onSelectProfile: (profile: string) => void;
  onRefreshSessions: () => void;
  onAddChannel: () => void;
  onToggleAutoStart: (enabled: boolean) => void;
}

export function TopBar({
  status,
  activeProfile,
  profiles,
  isConnected,
  canAddChannel,
  autoStart,
  onSelectProfile,
  onRefreshSessions,
  onAddChannel,
  onToggleAutoStart,
}: TopBarProps) {
  const sampleRateKhz = (status.sampleRate / 1000).toFixed(1);
  const latencyMs = status.latencyMs.toFixed(1);

  return (
    <header
      className="flex h-12 shrink-0 items-center justify-between bg-pitch px-4"
      style={{ borderBottom: '1px solid var(--border-grid)' }}
    >
      <div className="flex items-center gap-6">
        <div className="flex items-center gap-2">
          <span className="tech-label font-bold tracking-[0.14em] text-white">
            LUNAMIX
          </span>
          <span
            className="tech-label px-1.5 py-0.5 tabular-nums"
            style={{
              border: '1px solid var(--border-grid)',
              color: isConnected ? '#FFFFFF' : 'var(--text-secondary)',
            }}
          >
            {status.running ? 'LIVE' : 'STANDBY'}
          </span>
        </div>

        <nav aria-label="Routing profiles" className="flex items-center">
          {profiles.map((profile, idx) => {
            const active = profile === activeProfile;
            return (
              <button
                key={profile}
                type="button"
                onClick={() => onSelectProfile(profile)}
                aria-pressed={active}
                className="tech-label px-3 py-1.5 transition-none focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                style={{
                  backgroundColor: active ? 'var(--bg-inverted)' : 'var(--bg-pitch)',
                  color: active ? 'var(--text-inverted)' : 'var(--text-primary)',
                  fontWeight: active ? 700 : 400,
                  borderTop: '1px solid var(--border-grid)',
                  borderBottom: '1px solid var(--border-grid)',
                  borderLeft: idx === 0 ? '1px solid var(--border-grid)' : 'none',
                  borderRight: '1px solid var(--border-grid)',
                }}
              >
                {profile}
              </button>
            );
          })}
        </nav>
      </div>

      <div className="flex items-center gap-2.5">
        <div
          className="tech-label tabular-nums"
          style={{ color: 'var(--text-secondary)' }}
        >
          {sampleRateKhz} KHZ | {latencyMs} MS | {status.bitDepth} | XRUN {status.xrunCount}
        </div>

        <button
          type="button"
          aria-pressed={autoStart}
          onClick={() => onToggleAutoStart(!autoStart)}
          className="tech-label px-2.5 py-1.5 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
          style={{
            backgroundColor: autoStart ? '#FFFFFF' : '#000000',
            color: autoStart ? '#000000' : '#FFFFFF',
            border: autoStart ? '1px solid #FFFFFF' : '1px solid var(--border-grid)',
            fontWeight: autoStart ? 700 : 400,
          }}
        >
          AUTO START
        </button>

        <button
          type="button"
          onClick={onAddChannel}
          disabled={!canAddChannel}
          className="tech-label px-3 py-1.5 text-white hover:bg-white hover:text-pitch disabled:opacity-40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
          style={{
            border: '1px solid var(--border-grid)',
          }}
        >
          + CH
        </button>

        <button
          type="button"
          onClick={onRefreshSessions}
          className="tech-label px-3 py-1.5 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
          style={{
            border: '1px solid var(--border-grid)',
          }}
        >
          SCAN APPS
        </button>
      </div>
    </header>
  );
}
