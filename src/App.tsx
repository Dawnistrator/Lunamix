import { useState } from 'react';
import { ChannelStrip } from './components/ChannelStrip';
import { EqualizerModal } from './components/EqualizerModal';
import { MasterSection } from './components/MasterSection';
import { TopBar } from './components/TopBar';
import { VoiceFxModal } from './components/VoiceFxModal';
import { VstRackModal } from './components/VstRackModal';
import { useAudioEngine } from './hooks/useAudioEngine';

export default function App() {
  const {
    snapshot,
    sessions,
    devices,
    inputDevices,
    metersRef,
    spectrumRef,
    micFxTelemetryRef,
    isConnected,
    refreshSessions,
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
  } = useAudioEngine();

  const [eqChannelId, setEqChannelId] = useState<string | null>(null);
  const [voiceFxOpen, setVoiceFxOpen] = useState<boolean>(false);
  const [vstChannelId, setVstChannelId] = useState<string | null>(null);
  const canRemoveChannel = snapshot.channels.length > 2;
  const activeEqChannel =
    eqChannelId !== null
      ? snapshot.channels.find((ch) => ch.id === eqChannelId) ?? null
      : null;
  const activeVstChannel =
    vstChannelId !== null
      ? snapshot.channels.find((ch) => ch.id === vstChannelId) ?? null
      : null;

  return (
    <div className="flex h-screen w-screen flex-col bg-pitch text-white">
      <TopBar
        status={snapshot.status}
        activeProfile={snapshot.activeProfile}
        profiles={snapshot.profiles}
        isConnected={isConnected}
        canAddChannel={snapshot.canAddChannel}
        autoStart={snapshot.autoStart}
        onSelectProfile={(profile) => {
          void selectProfile(profile);
        }}
        onRefreshSessions={() => {
          void refreshSessions();
        }}
        onAddChannel={() => {
          void addChannel();
        }}
        onToggleAutoStart={(enabled) => {
          void setAutoStart(enabled);
        }}
      />

      <main className="flex flex-1 overflow-hidden">
        <div className="flex min-w-0 flex-1 overflow-x-auto">
          {snapshot.channels.map((channel) => (
            <ChannelStrip
              key={channel.id}
              channel={channel}
              sessions={sessions}
              inputDevices={inputDevices}
              metersRef={metersRef}
              canRemove={canRemoveChannel}
              micDsp={snapshot.micDsp}
              onGainChange={setChannelGain}
              onMuteToggle={setChannelMute}
              onSoloToggle={setChannelSolo}
              onToggleLink={setChannelLink}
              onToggleDucking={setChannelDucking}
              onOpenEq={setEqChannelId}
              onOpenVoiceFx={() => setVoiceFxOpen(true)}
              onOpenVst={setVstChannelId}
              onRename={(channelId, label) => {
                void renameChannel(channelId, label);
              }}
              onRemove={(channelId) => {
                void removeChannel(channelId);
              }}
              onChangeMicDsp={(dsp) => setMicVoiceFx(dsp, true)}
              onAssignApp={(pid, channelId) => {
                void assignApp(pid, channelId);
              }}
              onToggleAutoGame={(channelId, enabled) => {
                void setChannelAutoGame(channelId, enabled);
              }}
              onAssignMic={(channelId, deviceId) => {
                void assignMic(channelId, deviceId);
              }}
            />
          ))}
        </div>

        <div className="w-[280px] shrink-0">
          <MasterSection
            masterMonitor={snapshot.masterMonitor}
            masterStream={snapshot.masterStream}
            devices={devices}
            metersRef={metersRef}
            masterLimiter={snapshot.masterLimiter}
            onMasterGain={setMasterGain}
            onMasterMute={setMasterMute}
            onSelectDevice={(bus, deviceId) => {
              void setOutputDevice(bus, deviceId);
            }}
            onToggleLimiter={setMasterLimiter}
          />
        </div>
      </main>

      {activeEqChannel && (
        <EqualizerModal
          channel={activeEqChannel}
          sampleRate={snapshot.status.sampleRate}
          spectrumRef={spectrumRef}
          customPresets={snapshot.customEqPresets}
          onChangeEq={setChannelEq}
          onInspectChannel={setEqInspectChannel}
          onSaveCustomPreset={saveCustomEqPreset}
          onDeleteCustomPreset={deleteCustomEqPreset}
          onClose={() => setEqChannelId(null)}
        />
      )}

      {voiceFxOpen && (
        <VoiceFxModal
          dsp={snapshot.micDsp}
          micFxTelemetryRef={micFxTelemetryRef}
          onChangeDsp={setMicVoiceFx}
          onInspect={setMicFxInspect}
          onClose={() => setVoiceFxOpen(false)}
        />
      )}

      {activeVstChannel && (
        <VstRackModal
          channel={activeVstChannel}
          scanPaths={snapshot.vstScanPaths}
          onScanPlugins={scanVstPlugins}
          onAddScanPath={addVstScanPath}
          onRemoveScanPath={removeVstScanPath}
          onLoadPlugin={loadVstPlugin}
          onPickAndLoadPlugin={pickAndLoadVstPlugin}
          onRemovePlugin={removeVstPlugin}
          onMovePlugin={moveVstPlugin}
          onSetBypass={setVstBypass}
          onSetParameter={setVstParameter}
          onOpenEditor={openVstEditor}
          onCloseEditor={closeVstEditor}
          onClose={() => setVstChannelId(null)}
        />
      )}
    </div>
  );
}
