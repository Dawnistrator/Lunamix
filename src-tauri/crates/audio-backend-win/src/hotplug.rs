//! Windows WASAPI endpoint hotplug monitor via `IMMNotificationClient`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Impl,
    MMDeviceEnumerator, DEVICE_STATE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows_core::{implement, Result as WinResult, PCWSTR};

use crate::{BackendError, ComMtaGuard, DeviceHotplugEvent};

#[implement(IMMNotificationClient)]
struct DeviceNotificationClient {
    tx: SyncSender<DeviceHotplugEvent>,
}

// SAFETY: `SyncSender<DeviceHotplugEvent>` is `Send` and `Sync`; callbacks only call `try_send`.
unsafe impl Sync for DeviceNotificationClient {}

impl IMMNotificationClient_Impl for DeviceNotificationClient_Impl {
    fn OnDeviceStateChanged(&self, pwstrdeviceid: &PCWSTR, dwnewstate: DEVICE_STATE) -> WinResult<()> {
        // SAFETY: `pwstrdeviceid` is provided by Windows MMDevice API for the duration of this callback.
        let device_id = unsafe { pwstrdeviceid.to_string() }.unwrap_or_default();
        let _ = self.tx.try_send(DeviceHotplugEvent::StateChanged {
            device_id,
            state: dwnewstate.0,
        });
        Ok(())
    }

    fn OnDeviceAdded(&self, pwstrdeviceid: &PCWSTR) -> WinResult<()> {
        // SAFETY: `pwstrdeviceid` is provided by Windows MMDevice API for the duration of this callback.
        let device_id = unsafe { pwstrdeviceid.to_string() }.unwrap_or_default();
        let _ = self.tx.try_send(DeviceHotplugEvent::Added { device_id });
        Ok(())
    }

    fn OnDeviceRemoved(&self, pwstrdeviceid: &PCWSTR) -> WinResult<()> {
        // SAFETY: `pwstrdeviceid` is provided by Windows MMDevice API for the duration of this callback.
        let device_id = unsafe { pwstrdeviceid.to_string() }.unwrap_or_default();
        let _ = self.tx.try_send(DeviceHotplugEvent::Removed { device_id });
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        _flow: EDataFlow,
        _role: ERole,
        pwstrdefaultdeviceid: &PCWSTR,
    ) -> WinResult<()> {
        // SAFETY: `pwstrdefaultdeviceid` is provided by Windows MMDevice API (may be null).
        let device_id = if pwstrdefaultdeviceid.is_null() {
            String::new()
        } else {
            unsafe { pwstrdefaultdeviceid.to_string() }.unwrap_or_default()
        };
        let _ = self
            .tx
            .try_send(DeviceHotplugEvent::DefaultChanged { device_id });
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> WinResult<()> {
        Ok(())
    }
}

/// Watches Windows audio endpoint attach/detach/default changes in the background.
pub struct HotplugWatcher {
    stop_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl HotplugWatcher {
    /// Starts the `IMMNotificationClient` watcher thread emitting events to `tx`.
    pub fn start(tx: SyncSender<DeviceHotplugEvent>) -> Result<Self, BackendError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), BackendError>>(1);

        let thread = thread::Builder::new()
            .name("lunamix-hotplug".to_string())
            .spawn(move || {
                hotplug_thread_entry(tx, stop_clone, ready_tx);
            })
            .map_err(BackendError::ThreadSpawn)?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                thread: Some(thread),
            }),
            Ok(Err(err)) => {
                stop_flag.store(true, Ordering::Release);
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                let _ = thread.join();
                Err(BackendError::Wasapi {
                    context: "HotplugWatcher::start",
                    message: "hotplug watcher thread exited prematurely".to_string(),
                })
            }
        }
    }

    /// Stops the hotplug watcher thread and unregisters the notification callback.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HotplugWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn hotplug_thread_entry(
    tx: SyncSender<DeviceHotplugEvent>,
    stop_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<Result<(), BackendError>>,
) {
    // Keep COM MTA initialized for the entire thread lifetime until after unregistering callback.
    let _com = match ComMtaGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let init_res: Result<(IMMDeviceEnumerator, IMMNotificationClient), BackendError> = (|| {
        // SAFETY: COM is initialized on this thread.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| {
                BackendError::Wasapi {
                    context: "CoCreateInstance(MMDeviceEnumerator)",
                    message: e.to_string(),
                }
            })?;

        let client: IMMNotificationClient = DeviceNotificationClient { tx }.into();

        // SAFETY: `enumerator` and `client` are valid COM pointers on this MTA thread.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.map_err(|e| {
            BackendError::Wasapi {
                context: "RegisterEndpointNotificationCallback",
                message: e.to_string(),
            }
        })?;

        Ok((enumerator, client))
    })();

    let (enumerator, client) = match init_res {
        Ok(pair) => {
            let _ = ready_tx.send(Ok(()));
            pair
        }
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    while !stop_flag.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(100));
    }

    // SAFETY: Paired 1:1 with `RegisterEndpointNotificationCallback` before COM uninitializes.
    unsafe {
        let _ = enumerator.UnregisterEndpointNotificationCallback(&client);
    }
}
