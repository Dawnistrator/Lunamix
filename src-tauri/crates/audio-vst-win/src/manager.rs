//! Single COM STA owner thread coordinating VST3 & VST2 lifecycle, parameter control, and safe teardown.

use std::collections::HashMap;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::thread::{self, JoinHandle};

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};

use crate::vst2::Vst2ControlHandle;
use crate::vst3_slot::Vst3ControlHandle;
use crate::{RtVstPlugin, SavedVstSlotConfig, VstFormat, VstHostError, VstSlotSnapshot};

/// Result returned when loading a plugin synchronously on the VST STA thread.
pub struct LoadedVstResult {
    pub slot_id: u64,
    pub snapshot: VstSlotSnapshot,
    pub runner: Box<RtVstPlugin>,
}

enum SlotHandle {
    Vst3(Vst3ControlHandle),
    Vst2(Vst2ControlHandle),
}

struct SlotRecord {
    path: String,
    name: String,
    format: VstFormat,
    bypassed: bool,
    handle: Option<SlotHandle>,
}

enum StaCommand {
    LoadPlugin {
        path: String,
        bypassed: bool,
        saved_params: Vec<(u32, f32)>,
        saved_state_hex: Option<String>,
        reply: mpsc::SyncSender<Result<LoadedVstResult, VstHostError>>,
    },
    SetBypass {
        slot_id: u64,
        bypassed: bool,
        reply: mpsc::SyncSender<Result<(), VstHostError>>,
    },
    SetParameter {
        slot_id: u64,
        param_id: u32,
        value: f32,
        reply: mpsc::SyncSender<Result<String, VstHostError>>,
    },
    OpenEditor {
        slot_id: u64,
        reply: mpsc::SyncSender<Result<(), VstHostError>>,
    },
    CloseEditor {
        slot_id: u64,
        reply: mpsc::SyncSender<Result<(), VstHostError>>,
    },
    GetSnapshot {
        slot_id: u64,
        reply: mpsc::SyncSender<Option<VstSlotSnapshot>>,
    },
    ExportSlotConfig {
        slot_id: u64,
        reply: mpsc::SyncSender<Option<SavedVstSlotConfig>>,
    },
    RetireRunner {
        slot_id: u64,
        runner: Box<RtVstPlugin>,
    },
    Shutdown,
}

/// Manages all external VST2/VST3 plugins on a single dedicated Win32 COM STA thread.
pub struct VstManager {
    tx: Sender<StaCommand>,
    thread: Option<JoinHandle<()>>,
}

impl VstManager {
    /// Spawns the dedicated `"lunamix-vst-sta"` COM apartment thread.
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<StaCommand>();
        let thread = thread::Builder::new()
            .name("lunamix-vst-sta".to_string())
            .spawn(move || sta_thread_loop(rx))
            .ok();
        Self { tx, thread }
    }

    /// Loads a `.vst3` or `.dll` VST2 plugin, returning the RT runner + control snapshot.
    pub fn load_plugin(
        &self,
        path: &str,
        bypassed: bool,
        saved_params: &[(u32, f32)],
        saved_state_hex: Option<&str>,
    ) -> Result<LoadedVstResult, VstHostError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::LoadPlugin {
                path: path.to_string(),
                bypassed,
                saved_params: saved_params.to_vec(),
                saved_state_hex: saved_state_hex.map(ToOwned::to_owned),
                reply: reply_tx,
            })
            .map_err(|_| VstHostError::WorkerUnavailable)?;
        reply_rx.recv().map_err(|_| VstHostError::WorkerUnavailable)?
    }

    /// Updates plugin bypass state atomically.
    pub fn set_bypass(&self, slot_id: u64, bypassed: bool) -> Result<(), VstHostError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::SetBypass {
                slot_id,
                bypassed,
                reply: reply_tx,
            })
            .map_err(|_| VstHostError::WorkerUnavailable)?;
        reply_rx.recv().map_err(|_| VstHostError::WorkerUnavailable)?
    }

    /// Pushes a normalized parameter edit (`0.0..=1.0`) lock-free to the plugin and returns formatted display text.
    pub fn set_parameter(&self, slot_id: u64, param_id: u32, value: f32) -> Result<String, VstHostError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::SetParameter {
                slot_id,
                param_id,
                value,
                reply: reply_tx,
            })
            .map_err(|_| VstHostError::WorkerUnavailable)?;
        reply_rx.recv().map_err(|_| VstHostError::WorkerUnavailable)?
    }

    /// Opens native Win32 editor window when supported by the plugin (VST2).
    pub fn open_editor(&self, slot_id: u64) -> Result<(), VstHostError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::OpenEditor {
                slot_id,
                reply: reply_tx,
            })
            .map_err(|_| VstHostError::WorkerUnavailable)?;
        reply_rx.recv().map_err(|_| VstHostError::WorkerUnavailable)?
    }

    /// Closes an open native editor window.
    pub fn close_editor(&self, slot_id: u64) -> Result<(), VstHostError> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::CloseEditor {
                slot_id,
                reply: reply_tx,
            })
            .map_err(|_| VstHostError::WorkerUnavailable)?;
        reply_rx.recv().map_err(|_| VstHostError::WorkerUnavailable)?
    }

    /// Queries the latest snapshot (parameters, bypass, GUI open status) for `slot_id`.
    #[must_use]
    pub fn slot_snapshot(&self, slot_id: u64) -> Option<VstSlotSnapshot> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::GetSnapshot {
                slot_id,
                reply: reply_tx,
            })
            .ok()?;
        reply_rx.recv().ok().flatten()
    }

    /// Exports persistent config parameters for saving into `config.json`.
    #[must_use]
    pub fn export_slot_config(&self, slot_id: u64) -> Option<SavedVstSlotConfig> {
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        self.tx
            .send(StaCommand::ExportSlotConfig {
                slot_id,
                reply: reply_tx,
            })
            .ok()?;
        reply_rx.recv().ok().flatten()
    }

    /// Hands a detached real-time plugin runner back to the STA thread for safe COM teardown.
    pub fn retire_runner(&self, slot_id: u64, runner: Box<RtVstPlugin>) {
        let _ = self.tx.send(StaCommand::RetireRunner { slot_id, runner });
    }
}

impl Default for VstManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VstManager {
    fn drop(&mut self) {
        let _ = self.tx.send(StaCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn build_snapshot(slot_id: u64, rec: &SlotRecord) -> Option<VstSlotSnapshot> {
    let handle = rec.handle.as_ref()?;
    let (has_native_gui, gui_open, params) = match handle {
        SlotHandle::Vst3(h) => (false, false, h.params().to_vec()),
        SlotHandle::Vst2(h) => (h.has_native_gui(), h.is_gui_open(), h.params().to_vec()),
    };
    Some(VstSlotSnapshot {
        slot_id,
        name: rec.name.clone(),
        path: rec.path.clone(),
        format: rec.format,
        bypassed: rec.bypassed,
        has_native_gui,
        gui_open,
        params,
    })
}

fn sta_thread_loop(rx: mpsc::Receiver<StaCommand>) {
    // SAFETY: Keeps COM STA apartment active across the entire plugin host lifetime.
    let com_ok = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();

    let mut next_slot_id: u64 = 1;
    let mut slots: HashMap<u64, SlotRecord> = HashMap::new();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            StaCommand::LoadPlugin {
                path,
                bypassed,
                saved_params,
                saved_state_hex,
                reply,
            } => {
                let p = Path::new(&path);
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase);

                let res = match ext.as_deref() {
                    Some("vst3") => {
                        Vst3ControlHandle::load(p, bypassed, &saved_params, saved_state_hex.as_deref())
                            .map(|(runner, handle)| {
                                let slot_id = next_slot_id;
                                next_slot_id += 1;
                                let name = handle.name().to_string();
                                let rec = SlotRecord {
                                    path,
                                    name,
                                    format: VstFormat::Vst3,
                                    bypassed,
                                    handle: Some(SlotHandle::Vst3(handle)),
                                };
                                let snapshot = build_snapshot(slot_id, &rec).unwrap_or(VstSlotSnapshot {
                                    slot_id,
                                    name: rec.name.clone(),
                                    path: rec.path.clone(),
                                    format: rec.format,
                                    bypassed: rec.bypassed,
                                    has_native_gui: false,
                                    gui_open: false,
                                    params: Vec::new(),
                                });
                                slots.insert(slot_id, rec);
                                LoadedVstResult {
                                    slot_id,
                                    snapshot,
                                    runner: Box::new(RtVstPlugin::Vst3(Box::new(runner))),
                                }
                            })
                    }
                    Some("dll") => {
                        Vst2ControlHandle::load(p, bypassed, &saved_params).map(|(runner, handle)| {
                            let slot_id = next_slot_id;
                            next_slot_id += 1;
                            let name = handle.name().to_string();
                            let rec = SlotRecord {
                                path,
                                name,
                                format: VstFormat::Vst2,
                                bypassed,
                                handle: Some(SlotHandle::Vst2(handle)),
                            };
                            let snapshot = build_snapshot(slot_id, &rec).unwrap_or(VstSlotSnapshot {
                                slot_id,
                                name: rec.name.clone(),
                                path: rec.path.clone(),
                                format: rec.format,
                                bypassed: rec.bypassed,
                                has_native_gui: false,
                                gui_open: false,
                                params: Vec::new(),
                            });
                            slots.insert(slot_id, rec);
                            LoadedVstResult {
                                slot_id,
                                snapshot,
                                runner: Box::new(RtVstPlugin::Vst2(Box::new(runner))),
                            }
                        })
                    }
                    _ => Err(VstHostError::UnsupportedFormat(path)),
                };
                let _ = reply.send(res);
            }
            StaCommand::SetBypass {
                slot_id,
                bypassed,
                reply,
            } => {
                let res = if let Some(rec) = slots.get_mut(&slot_id) {
                    rec.bypassed = bypassed;
                    if let Some(ref handle) = rec.handle {
                        match handle {
                            SlotHandle::Vst3(h) => h.set_bypass(bypassed),
                            SlotHandle::Vst2(h) => h.set_bypass(bypassed),
                        }
                    }
                    Ok(())
                } else {
                    Err(VstHostError::OperationFailed("unknown VST slot".to_string()))
                };
                let _ = reply.send(res);
            }
            StaCommand::SetParameter {
                slot_id,
                param_id,
                value,
                reply,
            } => {
                let res = if let Some(rec) = slots.get_mut(&slot_id) {
                    if let Some(ref mut handle) = rec.handle {
                        match handle {
                            SlotHandle::Vst3(h) => h.set_parameter(param_id, value),
                            SlotHandle::Vst2(h) => h.set_parameter(param_id, value),
                        }
                    } else {
                        Err(VstHostError::OperationFailed("slot retired".to_string()))
                    }
                } else {
                    Err(VstHostError::OperationFailed("unknown VST slot".to_string()))
                };
                let _ = reply.send(res);
            }
            StaCommand::OpenEditor { slot_id, reply } => {
                let res = if let Some(rec) = slots.get_mut(&slot_id) {
                    match rec.handle.as_mut() {
                        Some(SlotHandle::Vst2(h)) => h.open_editor(),
                        Some(SlotHandle::Vst3(_)) => Err(VstHostError::OperationFailed(
                            "VST3 uses the Live Parameter Rack for lock-free real-time control"
                                .to_string(),
                        )),
                        None => Err(VstHostError::OperationFailed("slot retired".to_string())),
                    }
                } else {
                    Err(VstHostError::OperationFailed("unknown VST slot".to_string()))
                };
                let _ = reply.send(res);
            }
            StaCommand::CloseEditor { slot_id, reply } => {
                let res = if let Some(rec) = slots.get_mut(&slot_id) {
                    if let Some(SlotHandle::Vst2(h)) = rec.handle.as_mut() {
                        h.close_editor();
                    }
                    Ok(())
                } else {
                    Err(VstHostError::OperationFailed("unknown VST slot".to_string()))
                };
                let _ = reply.send(res);
            }
            StaCommand::GetSnapshot { slot_id, reply } => {
                let snap = slots.get(&slot_id).and_then(|rec| build_snapshot(slot_id, rec));
                let _ = reply.send(snap);
            }
            StaCommand::ExportSlotConfig { slot_id, reply } => {
                let exported = slots.get(&slot_id).and_then(|rec| {
                    let handle = rec.handle.as_ref()?;
                    let params: Vec<(u32, f32)> = match handle {
                        SlotHandle::Vst3(h) => h.params().iter().map(|p| (p.id, p.value)).collect(),
                        SlotHandle::Vst2(h) => h.params().iter().map(|p| (p.id, p.value)).collect(),
                    };
                    Some(SavedVstSlotConfig {
                        path: rec.path.clone(),
                        format: rec.format,
                        bypassed: rec.bypassed,
                        params,
                        state_hex: None,
                    })
                });
                let _ = reply.send(exported);
            }
            StaCommand::RetireRunner { slot_id, runner } => {
                if let Some(mut rec) = slots.remove(&slot_id) {
                    match (rec.handle.take(), *runner) {
                        (Some(SlotHandle::Vst3(h)), RtVstPlugin::Vst3(r)) => h.teardown(*r),
                        (Some(SlotHandle::Vst2(mut h)), RtVstPlugin::Vst2(r)) => h.teardown(*r),
                        _ => {}
                    }
                }
            }
            StaCommand::Shutdown => break,
        }
    }

    slots.clear();
    if com_ok {
        // SAFETY: Paired with `CoInitializeEx` on this exact STA thread.
        unsafe { CoUninitialize() };
    }
}
