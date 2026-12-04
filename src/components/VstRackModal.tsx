import { useEffect, useRef, useState } from 'react';
import type { ChannelState, DiscoveredVstPlugin } from '../types/ipc';

export interface VstRackModalProps {
  channel: ChannelState;
  scanPaths: string[];
  onScanPlugins: () => Promise<DiscoveredVstPlugin[]>;
  onAddScanPath: (path: string | null) => Promise<string[]>;
  onRemoveScanPath: (path: string) => Promise<string[]>;
  onLoadPlugin: (channelId: string, path: string) => Promise<void>;
  onPickAndLoadPlugin: (channelId: string) => Promise<void>;
  onRemovePlugin: (channelId: string, slotId: number) => Promise<void>;
  onMovePlugin: (
    channelId: string,
    slotId: number,
    direction: number,
  ) => Promise<void>;
  onSetBypass: (
    channelId: string,
    slotId: number,
    bypassed: boolean,
  ) => Promise<void>;
  onSetParameter: (
    channelId: string,
    slotId: number,
    paramId: number,
    value: number,
  ) => Promise<string>;
  onOpenEditor: (slotId: number) => Promise<void>;
  onCloseEditor: (slotId: number) => Promise<void>;
  onClose: () => void;
}

const MAX_SLOTS = 4;

export function VstRackModal({
  channel,
  scanPaths,
  onScanPlugins,
  onAddScanPath,
  onRemoveScanPath,
  onLoadPlugin,
  onPickAndLoadPlugin,
  onRemovePlugin,
  onMovePlugin,
  onSetBypass,
  onSetParameter,
  onOpenEditor,
  onCloseEditor,
  onClose,
}: VstRackModalProps) {
  const [discovered, setDiscovered] = useState<DiscoveredVstPlugin[]>([]);
  const [scanning, setScanning] = useState<boolean>(false);
  const [loadingPath, setLoadingPath] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [selectedSlotId, setSelectedSlotId] = useState<number | null>(
    () => channel.vstSlots[0]?.slotId ?? null,
  );
  const [pluginQuery, setPluginQuery] = useState<string>('');
  const [paramQuery, setParamQuery] = useState<string>('');
  const closeButtonRef = useRef<HTMLButtonElement | null>(null);

  useEffect(() => {
    if (
      selectedSlotId === null ||
      !channel.vstSlots.some((s) => s.slotId === selectedSlotId)
    ) {
      setSelectedSlotId(channel.vstSlots[0]?.slotId ?? null);
    }
  }, [channel.vstSlots, selectedSlotId]);

  const runScan = async () => {
    setScanning(true);
    setErrorMsg(null);
    try {
      const list = await onScanPlugins();
      setDiscovered(list);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setScanning(false);
    }
  };

  useEffect(() => {
    const previousFocus = document.activeElement as HTMLElement | null;
    closeButtonRef.current?.focus();
    void runScan();

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      previousFocus?.focus?.();
    };
    // Initial scan once on modal mount
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [onClose]);

  const selectedSlot =
    channel.vstSlots.find((s) => s.slotId === selectedSlotId) ??
    channel.vstSlots[0] ??
    null;

  const normalizedPluginQuery = pluginQuery.trim().toLowerCase();
  const filteredPlugins = discovered.filter(
    (p) =>
      !normalizedPluginQuery ||
      p.name.toLowerCase().includes(normalizedPluginQuery) ||
      p.vendor.toLowerCase().includes(normalizedPluginQuery),
  );

  const normalizedParamQuery = paramQuery.trim().toLowerCase();
  const filteredParams =
    selectedSlot?.params.filter(
      (p) =>
        !normalizedParamQuery ||
        p.name.toLowerCase().includes(normalizedParamQuery),
    ) ?? [];

  const runSlotAction = async (action: () => Promise<unknown>) => {
    setErrorMsg(null);
    try {
      await action();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleLoadPath = async (path: string) => {
    setLoadingPath(path);
    setErrorMsg(null);
    try {
      await onLoadPlugin(channel.id, path);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingPath(null);
    }
  };

  const handlePickFile = async () => {
    setErrorMsg(null);
    try {
      await onPickAndLoadPlugin(channel.id);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  };

  const handleAddFolder = async () => {
    setErrorMsg(null);
    try {
      await onAddScanPath(null);
      await runScan();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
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
        aria-labelledby="vst-rack-title"
        className="flex h-[560px] max-h-[92vh] w-[860px] flex-col bg-pitch p-4 text-white"
        style={{ border: '1px solid #FFFFFF' }}
      >
        {/* Top Bar */}
        <div
          className="flex items-center justify-between pb-2.5"
          style={{ borderBottom: '1px solid var(--border-grid)' }}
        >
          <div className="flex items-center gap-3">
            <h2 id="vst-rack-title" className="tech-label m-0 font-bold text-white">
              {channel.label} — VST2 / VST3 PLUGIN RACK
            </h2>
            <span
              className="tech-label tabular-nums"
              style={{ color: 'var(--text-secondary)' }}
            >
              {channel.vstSlots.length}/{MAX_SLOTS} INSERTS
            </span>
          </div>

          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={() => void runScan()}
              disabled={scanning}
              className="tech-label h-7 px-2.5 text-white hover:bg-white hover:text-pitch disabled:opacity-40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{ border: '1px solid var(--border-grid)' }}
            >
              {scanning ? 'SCANNING...' : 'SCAN'}
            </button>
            <button
              type="button"
              onClick={() => void handleAddFolder()}
              className="tech-label h-7 px-2.5 text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{ border: '1px solid var(--border-grid)' }}
            >
              + FOLDER
            </button>
            <button
              type="button"
              disabled={channel.vstSlots.length >= MAX_SLOTS}
              onClick={() => void handlePickFile()}
              className="tech-label h-7 px-2.5 text-white hover:bg-white hover:text-pitch disabled:opacity-40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{ border: '1px solid var(--border-grid)' }}
            >
              + LOAD FILE
            </button>
            <button
              ref={closeButtonRef}
              type="button"
              aria-label="Close VST rack"
              onClick={onClose}
              className="tech-label flex h-7 w-7 items-center justify-center text-white hover:bg-white hover:text-pitch focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
              style={{ border: '1px solid #FFFFFF' }}
            >
              ×
            </button>
          </div>
        </div>

        {/* Inline Error Banner */}
        {errorMsg && (
          <div
            role="alert"
            className="mt-2 flex items-center justify-between px-2.5 py-1.5"
            style={{
              backgroundColor: '#FFFFFF',
              color: '#000000',
              border: '1px solid #FFFFFF',
            }}
          >
            <span className="tech-label font-bold">{errorMsg}</span>
            <button
              type="button"
              onClick={() => setErrorMsg(null)}
              className="tech-label font-bold px-1.5"
            >
              DISMISS
            </button>
          </div>
        )}

        {/* Dual Column Body */}
        <div className="mt-2.5 grid flex-1 grid-cols-2 gap-3 overflow-hidden">
          {/* Left Panel: Insert Chain + Discovered Plugins */}
          <div className="flex flex-col gap-2.5 overflow-hidden">
            {/* Active Insert Chain */}
            <div
              className="flex flex-col gap-1.5 p-2.5"
              style={{ border: '1px solid var(--border-grid)' }}
            >
              <span
                className="tech-label font-bold"
                style={{ color: 'var(--text-secondary)' }}
              >
                ACTIVE INSERT CHAIN (SIGNAL ORDER)
              </span>

              {channel.vstSlots.length === 0 ? (
                <div className="py-2">
                  <span
                    className="tech-label"
                    style={{ color: 'var(--text-secondary)' }}
                  >
                    EMPTY CHAIN — ADD A VST3 OR VST2 PLUGIN BELOW OR CLICK + LOAD FILE.
                  </span>
                </div>
              ) : (
                <div className="flex flex-col gap-1">
                  {channel.vstSlots.map((slot, idx) => {
                    const isSel = selectedSlot?.slotId === slot.slotId;
                    return (
                      <div
                        key={slot.slotId}
                        className="flex items-center justify-between gap-1.5 px-2 py-1"
                        style={{
                          border: isSel
                            ? '1px solid #FFFFFF'
                            : '1px solid var(--border-grid)',
                        }}
                      >
                        <button
                          type="button"
                          onClick={() => setSelectedSlotId(slot.slotId)}
                          className="tech-label flex flex-1 items-center gap-1.5 truncate text-left text-white"
                        >
                          <span className="tabular-nums opacity-60">
                            {idx + 1}.
                          </span>
                          <span className="truncate font-bold">{slot.name}</span>
                          <span
                            className="px-1 py-0.5 text-[9px]"
                            style={{ border: '1px solid var(--border-grid)' }}
                          >
                            {slot.format.toUpperCase()}
                          </span>
                        </button>

                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            type="button"
                            aria-pressed={!slot.bypassed}
                            onClick={() =>
                              void runSlotAction(() =>
                                onSetBypass(
                                  channel.id,
                                  slot.slotId,
                                  !slot.bypassed,
                                ),
                              )
                            }
                            className="tech-label h-6 px-1.5"
                            style={{
                              backgroundColor: !slot.bypassed
                                ? '#FFFFFF'
                                : '#000000',
                              color: !slot.bypassed ? '#000000' : '#FFFFFF',
                              border: '1px solid var(--border-grid)',
                              fontWeight: !slot.bypassed ? 700 : 400,
                            }}
                          >
                            {slot.bypassed ? 'BYP' : 'ON'}
                          </button>

                          {slot.hasNativeGui && (
                            <button
                              type="button"
                              aria-pressed={slot.guiOpen}
                              onClick={() =>
                                void runSlotAction(() =>
                                  slot.guiOpen
                                    ? onCloseEditor(slot.slotId)
                                    : onOpenEditor(slot.slotId),
                                )
                              }
                              className="tech-label h-6 px-1.5"
                              style={{
                                backgroundColor: slot.guiOpen
                                  ? '#FFFFFF'
                                  : '#000000',
                                color: slot.guiOpen ? '#000000' : '#FFFFFF',
                                border: '1px solid var(--border-grid)',
                              }}
                            >
                              GUI
                            </button>
                          )}

                          <button
                            type="button"
                            aria-label={`Move ${slot.name} up`}
                            disabled={idx === 0}
                            onClick={() =>
                              void runSlotAction(() =>
                                onMovePlugin(channel.id, slot.slotId, -1),
                              )
                            }
                            className="tech-label h-6 w-5 text-white disabled:opacity-30"
                            style={{ border: '1px solid var(--border-grid)' }}
                          >
                            ▲
                          </button>
                          <button
                            type="button"
                            aria-label={`Move ${slot.name} down`}
                            disabled={idx === channel.vstSlots.length - 1}
                            onClick={() =>
                              void runSlotAction(() =>
                                onMovePlugin(channel.id, slot.slotId, 1),
                              )
                            }
                            className="tech-label h-6 w-5 text-white disabled:opacity-30"
                            style={{ border: '1px solid var(--border-grid)' }}
                          >
                            ▼
                          </button>
                          <button
                            type="button"
                            aria-label={`Remove ${slot.name}`}
                            onClick={() =>
                              void runSlotAction(() =>
                                onRemovePlugin(channel.id, slot.slotId),
                              )
                            }
                            className="tech-label h-6 w-5 text-white hover:bg-white hover:text-pitch"
                            style={{ border: '1px solid var(--border-grid)' }}
                          >
                            ×
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Custom Scan Folders (if any) */}
            {scanPaths.length > 0 && (
              <div className="flex flex-wrap gap-1">
                {scanPaths.map((dir) => (
                  <div
                    key={dir}
                    className="flex items-center gap-1 px-1.5 py-0.5"
                    style={{ border: '1px solid var(--border-grid)' }}
                  >
                    <span
                      className="tech-label max-w-[210px] truncate"
                      title={dir}
                    >
                      {dir}
                    </span>
                    <button
                      type="button"
                      aria-label={`Remove scan folder ${dir}`}
                      onClick={() =>
                        void runSlotAction(async () => {
                          await onRemoveScanPath(dir);
                          await runScan();
                        })
                      }
                      className="tech-label text-white hover:opacity-70"
                    >
                      ×
                    </button>
                  </div>
                ))}
              </div>
            )}

            {/* Available Plugins List */}
            <div
              className="flex flex-1 flex-col gap-2 overflow-hidden p-2.5"
              style={{ border: '1px solid var(--border-grid)' }}
            >
              <div className="flex items-center justify-between gap-2">
                <span
                  className="tech-label shrink-0 font-bold"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  AVAILABLE ({filteredPlugins.length})
                </span>
                <input
                  type="text"
                  value={pluginQuery}
                  onChange={(e) => setPluginQuery(e.target.value)}
                  placeholder="SEARCH VST..."
                  aria-label="Search discovered VST plugins"
                  className="tech-label w-44 bg-pitch px-2 py-1 text-white placeholder:opacity-45 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{ border: '1px solid var(--border-grid)' }}
                />
              </div>

              <div className="flex-1 overflow-y-auto">
                {filteredPlugins.length === 0 ? (
                  <div className="flex flex-col gap-1.5 py-2">
                    <span
                      className="tech-label"
                      style={{ color: 'var(--text-secondary)' }}
                    >
                      {scanning
                        ? 'SCANNING SYSTEM VST3/VST2 DIRECTORIES...'
                        : 'NO X64 VST3 OR VST2 PLUGINS DETECTED IN SYSTEM FOLDERS.'}
                    </span>
                    <span
                      className="tech-label"
                      style={{ color: 'var(--text-secondary)' }}
                    >
                      DEFAULT: C:\PROGRAM FILES\COMMON FILES\VST3 · C:\PROGRAM FILES\VSTPLUGINS
                    </span>
                    <span
                      className="tech-label"
                      style={{ color: 'var(--text-secondary)' }}
                    >
                      CLICK + FOLDER OR + LOAD FILE TO BROWSE DIRECTLY.
                    </span>
                  </div>
                ) : (
                  <div className="flex flex-col gap-1">
                    {filteredPlugins.map((plugin) => (
                      <div
                        key={plugin.path}
                        className="flex items-center justify-between gap-2 px-2 py-1"
                        style={{ border: '1px solid var(--border-grid)' }}
                      >
                        <div className="flex min-w-0 flex-1 flex-col">
                          <span className="tech-label truncate font-bold text-white">
                            {plugin.name}
                          </span>
                          <span
                            className="tech-label truncate text-[9px]"
                            style={{ color: 'var(--text-secondary)' }}
                          >
                            {plugin.format.toUpperCase()} · {plugin.vendor}
                          </span>
                        </div>
                        <button
                          type="button"
                          disabled={
                            channel.vstSlots.length >= MAX_SLOTS ||
                            loadingPath === plugin.path
                          }
                          onClick={() => void handleLoadPath(plugin.path)}
                          className="tech-label h-6 shrink-0 px-2 text-white hover:bg-white hover:text-pitch disabled:opacity-40 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                          style={{ border: '1px solid var(--border-grid)' }}
                        >
                          {loadingPath === plugin.path ? 'LOADING' : '+ ADD'}
                        </button>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Right Panel: Selected Plugin Live Parameter Rack */}
          <div
            className="flex flex-col gap-2 overflow-hidden p-2.5"
            style={{ border: '1px solid var(--border-grid)' }}
          >
            <div
              className="flex items-center justify-between gap-2 pb-1.5"
              style={{ borderBottom: '1px solid var(--border-grid)' }}
            >
              <span className="tech-label truncate font-bold text-white">
                {selectedSlot
                  ? `${selectedSlot.name} — LIVE PARAMETERS`
                  : 'PARAMETER RACK'}
              </span>
              {selectedSlot && selectedSlot.params.length > 0 && (
                <input
                  type="text"
                  value={paramQuery}
                  onChange={(e) => setParamQuery(e.target.value)}
                  placeholder="FILTER PARAM..."
                  aria-label="Filter VST parameters"
                  className="tech-label w-36 bg-pitch px-2 py-0.5 text-white placeholder:opacity-45 focus-visible:outline focus-visible:outline-1 focus-visible:outline-white"
                  style={{ border: '1px solid var(--border-grid)' }}
                />
              )}
            </div>

            {!selectedSlot ? (
              <div className="flex flex-1 items-center justify-center">
                <span
                  className="tech-label text-center"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  SELECT OR ADD A PLUGIN SLOT ON THE LEFT TO ADJUST PARAMETERS LIVE.
                </span>
              </div>
            ) : filteredParams.length === 0 ? (
              <div className="flex flex-1 items-center justify-center">
                <span
                  className="tech-label text-center"
                  style={{ color: 'var(--text-secondary)' }}
                >
                  {selectedSlot.params.length === 0
                    ? 'PLUGIN EXPOSES ZERO AUTOMATABLE PARAMETERS (USE GUI IF AVAILABLE).'
                    : 'NO MATCHING PARAMETERS.'}
                </span>
              </div>
            ) : (
              <div className="flex-1 overflow-y-auto pr-1">
                <div className="flex flex-col gap-2">
                  {filteredParams.map((param) => (
                    <label
                      key={param.id}
                      className="flex items-center justify-between gap-2"
                      onDoubleClick={() =>
                        void onSetParameter(
                          channel.id,
                          selectedSlot.slotId,
                          param.id,
                          param.defaultValue,
                        )
                      }
                      title="Double-click to reset default"
                    >
                      <span
                        className="tech-label w-36 shrink-0 truncate"
                        style={{ color: 'var(--text-secondary)' }}
                        title={param.name}
                      >
                        {param.name}
                      </span>
                      <input
                        type="range"
                        min={0}
                        max={1}
                        step={0.005}
                        value={param.value}
                        aria-label={`${selectedSlot.name} ${param.name}`}
                        onChange={(e) =>
                          void onSetParameter(
                            channel.id,
                            selectedSlot.slotId,
                            param.id,
                            Number(e.target.value),
                          )
                        }
                        className="h-2 flex-1 accent-white"
                      />
                      <span className="tech-label w-20 shrink-0 truncate text-right tabular-nums text-white">
                        {param.displayValue}
                      </span>
                    </label>
                  ))}
                </div>
              </div>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
