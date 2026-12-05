//! Windows WASAPI Process Loopback capture and per-PID audio session enumeration.

use std::collections::HashSet;
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use audio_dsp::CHANNELS;
use ringbuf::traits::Producer;
use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, AudioSessionStateActive, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, IAudioSessionControl2, IAudioSessionManager2,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_PARAMS_0,
    AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK, AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE, VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
    eConsole, eRender,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IAgileObject, IAgileObject_Impl, BLOB, CLSCTX_ALL,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW,
    SetEvent, SetThreadPriority, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::System::Variant::VT_BLOB;
use windows_core::{implement, IUnknown, Interface, Ref, Result as WinResult, HRESULT};

use crate::{
    canonical_wave_format, AudioRingProducer, AudioSessionInfo, BackendError, ComMtaGuard,
    OwnedHandle,
};

const ACTIVATION_TIMEOUT_MS: u32 = 5_000;
const WAIT_TICK_MS: u32 = 50;
const SILENCE_FRAMES: usize = 480;
const SILENCE_SAMPLES: usize = SILENCE_FRAMES * CHANNELS;
const STILL_ACTIVE_CODE: u32 = 259;

/// Returns `true` if the Windows process with `pid` is currently running.
#[must_use]
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` is safe for any PID.
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
        return false;
    };
    let _guard = OwnedHandle(handle);

    let mut exit_code = 0_u32;
    // SAFETY: `handle` is valid and `exit_code` is a valid mutable local.
    if unsafe { GetExitCodeProcess(handle, &mut exit_code) }.is_err() {
        return false;
    }
    exit_code == STILL_ACTIVE_CODE
}

/// Enumerates active Windows audio render sessions mapped to process IDs.
pub fn enumerate_audio_sessions() -> Result<Vec<AudioSessionInfo>, BackendError> {
    let handle = thread::Builder::new()
        .name("lunamix-session-enum".to_string())
        .spawn(enumerate_sessions_mta)
        .map_err(BackendError::ThreadSpawn)?;

    handle.join().unwrap_or_else(|_| {
        Err(BackendError::Wasapi {
            context: "enumerate_audio_sessions",
            message: "session enumeration thread panicked".to_string(),
        })
    })
}

fn enumerate_sessions_mta() -> Result<Vec<AudioSessionInfo>, BackendError> {
    let _com = ComMtaGuard::init()?;

    // SAFETY: COM is initialized on this thread; `MMDeviceEnumerator` is a standard system CLSID.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| {
            BackendError::Wasapi {
                context: "CoCreateInstance(MMDeviceEnumerator)",
                message: e.to_string(),
            }
        })?;

    // SAFETY: `enumerator` is a valid COM pointer; queries the default render console endpoint.
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(|e| {
        BackendError::Wasapi {
            context: "GetDefaultAudioEndpoint",
            message: e.to_string(),
        }
    })?;

    // SAFETY: `device` is a valid `IMMDevice` activating `IAudioSessionManager2`.
    let session_mgr: IAudioSessionManager2 = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|e| BackendError::Wasapi {
            context: "IMMDevice::Activate(IAudioSessionManager2)",
            message: e.to_string(),
        })?;

    // SAFETY: `session_mgr` is valid; returns the enumerator over active/inactive sessions.
    let session_enum = unsafe { session_mgr.GetSessionEnumerator() }.map_err(|e| {
        BackendError::Wasapi {
            context: "GetSessionEnumerator",
            message: e.to_string(),
        }
    })?;

    // SAFETY: `session_enum` is a valid `IAudioSessionEnumerator`.
    let count = unsafe { session_enum.GetCount() }.map_err(|e| BackendError::Wasapi {
        context: "IAudioSessionEnumerator::GetCount",
        message: e.to_string(),
    })?;

    let mut seen_pids = HashSet::new();
    let mut sessions = Vec::new();
    let current_pid = std::process::id();

    for idx in 0..count {
        // SAFETY: `idx < count` for `session_enum`.
        let Ok(ctrl) = (unsafe { session_enum.GetSession(idx) }) else {
            continue;
        };
        let Ok(ctrl2) = ctrl.cast::<IAudioSessionControl2>() else {
            continue;
        };
        // SAFETY: `ctrl2` is a valid `IAudioSessionControl2`.
        let Ok(pid) = (unsafe { ctrl2.GetProcessId() }) else {
            continue;
        };
        if pid == 0 || pid == current_pid || !seen_pids.insert(pid) {
            continue;
        }

        // SAFETY: `ctrl2` is valid; reads session state.
        let is_active = unsafe { ctrl2.GetState() }
            .map(|st| st == AudioSessionStateActive)
            .unwrap_or(false);

        let exe_path = query_process_image_path(pid);
        let process_name = exe_path
            .as_deref()
            .and_then(|path| Path::new(path).file_name().and_then(|n| n.to_str()))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("PID {pid}"));
        let display_name = query_session_display_name(&ctrl2).unwrap_or_else(|| process_name.clone());

        sessions.push(AudioSessionInfo {
            pid,
            process_name,
            display_name,
            exe_path,
            is_active,
        });
    }

    sessions.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
    });

    Ok(sessions)
}

fn query_session_display_name(ctrl2: &IAudioSessionControl2) -> Option<String> {
    // SAFETY: `ctrl2` is valid; `GetDisplayName` allocates a CoTaskMem string freed below.
    let pwstr = unsafe { ctrl2.GetDisplayName() }.ok()?;
    let result = if pwstr.is_null() {
        None
    } else {
        // SAFETY: `pwstr` is a valid null-terminated UTF-16 string returned by COM.
        let s = unsafe { pwstr.to_string() }.ok();
        s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    };
    // SAFETY: `pwstr` was allocated by COM task allocator.
    unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
    result
}

pub(crate) fn query_process_image_path(pid: u32) -> Option<String> {
    // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` is safe for any PID.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let _guard = OwnedHandle(handle);

    let mut buf = [0_u16; 512];
    let mut len = buf.len() as u32;
    // SAFETY: `handle` is valid and `buf` holds `len` UTF-16 code units.
    unsafe {
        QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            windows_core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    }
    .ok()?;

    let full_path = String::from_utf16_lossy(&buf[..len as usize]);
    if full_path.is_empty() {
        None
    } else {
        Some(full_path)
    }
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct ActivationCompletionHandler {
    event: HANDLE,
    result: Mutex<Option<Result<IAudioClient, BackendError>>>,
}

// SAFETY: `HANDLE` is thread-safe across MTA threads and `result` is protected by `Mutex`.
unsafe impl Send for ActivationCompletionHandler {}
// SAFETY: `HANDLE` is thread-safe across MTA threads and `result` is protected by `Mutex`.
unsafe impl Sync for ActivationCompletionHandler {}

impl IAgileObject_Impl for ActivationCompletionHandler_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationCompletionHandler_Impl {
    fn ActivateCompleted(
        &self,
        activateoperation: Ref<IActivateAudioInterfaceAsyncOperation>,
    ) -> WinResult<()> {
        let outcome = match activateoperation.as_ref() {
            Some(op) => {
                let mut hr = HRESULT(0);
                let mut unk: Option<IUnknown> = None;
                // SAFETY: `op` is a valid COM interface pointer and output pointers are valid stack locals.
                let res = unsafe { op.GetActivateResult(&mut hr, &mut unk) };
                match res {
                    Ok(()) if hr.is_ok() => match unk.and_then(|u| u.cast::<IAudioClient>().ok()) {
                        Some(client) => Ok(client),
                        None => Err(BackendError::Wasapi {
                            context: "GetActivateResult",
                            message: "activated interface did not implement IAudioClient".to_string(),
                        }),
                    },
                    Ok(()) => Err(BackendError::Wasapi {
                        context: "GetActivateResult",
                        message: format!("activation returned HRESULT 0x{:08X}", hr.0),
                    }),
                    Err(e) => Err(BackendError::Wasapi {
                        context: "GetActivateResult",
                        message: e.to_string(),
                    }),
                }
            }
            None => Err(BackendError::Wasapi {
                context: "ActivateCompleted",
                message: "missing activation operation".to_string(),
            }),
        };

        if let Ok(mut slot) = self.result.lock() {
            *slot = Some(outcome);
        }
        // SAFETY: `self.event` is a valid Win32 auto/manual reset event created before async activation.
        unsafe {
            let _ = SetEvent(self.event);
        }
        Ok(())
    }
}

/// Active WASAPI Process Loopback capture stream feeding a lock-free ring buffer.
pub struct ProcessLoopbackCapture {
    pid: u32,
    stop_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ProcessLoopbackCapture {
    /// Starts capturing audio for `pid` (and its process tree) into `producer`.
    pub fn start(pid: u32, producer: AudioRingProducer) -> Result<Self, BackendError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let alive_flag = Arc::new(AtomicBool::new(false));
        let alive_clone = Arc::clone(&alive_flag);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), BackendError>>(1);

        let thread = thread::Builder::new()
            .name(format!("lunamix-cap-{pid}"))
            .spawn(move || {
                capture_thread_entry(pid, producer, stop_clone, alive_clone, ready_tx);
            })
            .map_err(BackendError::ThreadSpawn)?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                pid,
                stop_flag,
                alive_flag,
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
                Err(BackendError::LoopbackActivation {
                    pid,
                    message: "capture thread exited before completing initialization".to_string(),
                })
            }
        }
    }

    /// Returns the captured target process ID.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Returns `true` while the capture thread is actively running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.alive_flag.load(Ordering::Acquire)
    }

    /// Stops the capture thread and waits for it to exit cleanly.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ProcessLoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_process_loopback_propvariant(
    activation_params: &mut AUDIOCLIENT_ACTIVATION_PARAMS,
) -> std::mem::ManuallyDrop<PROPVARIANT> {
    // SAFETY: `pBlobData` points to stack-owned `activation_params` (not CoTaskMem-allocated),
    // so `ManuallyDrop` is mandatory to prevent `PROPVARIANT::drop` from calling `PropVariantClear`
    // (`CoTaskMemFree`) on a stack pointer.
    std::mem::ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: PROPVARIANT_0_0_0 {
                    blob: BLOB {
                        cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: (activation_params as *mut AUDIOCLIENT_ACTIVATION_PARAMS)
                            .cast::<u8>(),
                    },
                },
            }),
        },
    })
}

fn activate_process_loopback_client(pid: u32) -> Result<IAudioClient, BackendError> {
    // SAFETY: `CreateEventW` with null security attributes creates an unnamed manual-reset event.
    let done_event = unsafe { CreateEventW(None, true, false, None) }.map_err(|e| {
        BackendError::LoopbackActivation {
            pid,
            message: format!("CreateEventW failed: {e}"),
        }
    })?;
    let _done_guard = OwnedHandle(done_event);

    let mut activation_params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };

    let propvariant = build_process_loopback_propvariant(&mut activation_params);

    let handler: IActivateAudioInterfaceCompletionHandler = ActivationCompletionHandler {
        event: done_event,
        result: Mutex::new(None),
    }
    .into();

    // SAFETY: `VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK` and `propvariant` remain valid until
    // `WaitForSingleObject` completes below.
    let _operation = unsafe {
        ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*propvariant),
            &handler,
        )
    }
    .map_err(|e| BackendError::LoopbackActivation {
        pid,
        message: format!("ActivateAudioInterfaceAsync failed: {e}"),
    })?;

    // SAFETY: `done_event` is a valid event handle; waits up to `ACTIVATION_TIMEOUT_MS`.
    let wait_res = unsafe { WaitForSingleObject(done_event, ACTIVATION_TIMEOUT_MS) };
    if wait_res != WAIT_OBJECT_0 {
        return Err(BackendError::LoopbackActivation {
            pid,
            message: "timed out waiting for WASAPI process loopback activation".to_string(),
        });
    }

    // SAFETY: `handler` was constructed from `ActivationCompletionHandler` above.
    let handler_impl: &ActivationCompletionHandler =
        unsafe { windows_core::AsImpl::as_impl(&handler) };
    let outcome = handler_impl
        .result
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
        .unwrap_or_else(|| {
            Err(BackendError::LoopbackActivation {
                pid,
                message: "activation completion produced no result".to_string(),
            })
        });

    outcome
}

fn capture_thread_entry(
    pid: u32,
    mut producer: AudioRingProducer,
    stop_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<Result<(), BackendError>>,
) {
    // Keep COM MTA initialized for the entire thread lifetime so `CoUninitialize` runs
    // only AFTER `audio_client` and `capture_client` are dropped.
    let _com = match ComMtaGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let init_res: Result<(IAudioClient, IAudioCaptureClient, OwnedHandle), BackendError> = (|| {
        let audio_client = activate_process_loopback_client(pid)?;
        let wave_format = canonical_wave_format();

        // Do NOT call GetMixFormat() on Process Loopback IAudioClient (returns E_NOTIMPL).
        // SAFETY: `audio_client` is valid and `wave_format` is a valid 48 kHz IEEE float stereo format.
        unsafe {
            audio_client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                400_000, // 40 ms
                0,
                &wave_format,
                None,
            )
        }
        .map_err(|e| BackendError::LoopbackActivation {
            pid,
            message: format!("IAudioClient::Initialize failed: {e}"),
        })?;

        // SAFETY: Creates unnamed auto-reset event for WASAPI sample-ready notifications.
        let sample_event = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
            BackendError::LoopbackActivation {
                pid,
                message: format!("CreateEventW(sample) failed: {e}"),
            }
        })?;
        let event_guard = OwnedHandle(sample_event);

        // SAFETY: `sample_event` is a valid Win32 event handle.
        unsafe { audio_client.SetEventHandle(sample_event) }.map_err(|e| {
            BackendError::LoopbackActivation {
                pid,
                message: format!("SetEventHandle failed: {e}"),
            }
        })?;

        // SAFETY: `audio_client` is initialized.
        let capture_client: IAudioCaptureClient =
            unsafe { audio_client.GetService() }.map_err(|e| BackendError::LoopbackActivation {
                pid,
                message: format!("GetService(IAudioCaptureClient) failed: {e}"),
            })?;

        // SAFETY: `audio_client` is initialized with event handle set.
        unsafe { audio_client.Start() }.map_err(|e| BackendError::LoopbackActivation {
            pid,
            message: format!("IAudioClient::Start failed: {e}"),
        })?;

        Ok((audio_client, capture_client, event_guard))
    })();

    let (audio_client, capture_client, event_guard) = match init_res {
        Ok(parts) => {
            alive_flag.store(true, Ordering::Release);
            let _ = ready_tx.send(Ok(()));
            parts
        }
        Err(err) => {
            alive_flag.store(false, Ordering::Release);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    // Pre-allocate silence buffer before entering the real-time loop (zero heap allocations inside loop).
    let silence_buf = [0.0_f32; SILENCE_SAMPLES];

    // SAFETY: Raising priority on the current capture thread is always safe.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }

    while !stop_flag.load(Ordering::Acquire) {
        // SAFETY: `event_guard.0` is a valid event handle owned by this thread.
        unsafe {
            let _ = WaitForSingleObject(event_guard.0, WAIT_TICK_MS);
        }

        loop {
            // SAFETY: `capture_client` is a valid `IAudioCaptureClient`.
            let packet_frames = match unsafe { capture_client.GetNextPacketSize() } {
                Ok(n) => n,
                Err(_) => break,
            };
            if packet_frames == 0 {
                break;
            }

            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames = 0_u32;
            let mut flags = 0_u32;

            // SAFETY: Pointers are valid stack locals; buffer stays valid until `ReleaseBuffer`.
            if unsafe {
                capture_client.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None)
            }
            .is_err()
            {
                break;
            }

            if num_frames > 0 {
                if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null() {
                    let mut remaining = (num_frames as usize) * CHANNELS;
                    while remaining > 0 {
                        let chunk = remaining.min(SILENCE_SAMPLES);
                        let _ = producer.push_slice(&silence_buf[..chunk]);
                        remaining -= chunk;
                    }
                } else {
                    let total_samples = (num_frames as usize) * CHANNELS;
                    // SAFETY: `GetBuffer` returned `num_frames` of 32-bit float stereo samples
                    // matching `canonical_wave_format()`.
                    let samples =
                        unsafe { std::slice::from_raw_parts(data_ptr.cast::<f32>(), total_samples) };
                    let _ = producer.push_slice(samples);
                }
            }

            // SAFETY: Paired 1:1 with `GetBuffer` above.
            let _ = unsafe { capture_client.ReleaseBuffer(num_frames) };
        }
    }

    alive_flag.store(false, Ordering::Release);
    // SAFETY: `audio_client` was started on this thread.
    unsafe {
        let _ = audio_client.Stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manually_drop_vt_blob_propvariant_does_not_free_stack_memory() {
        let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: 1234,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        };
        let _prop = build_process_loopback_propvariant(&mut params);
        // SAFETY: Reading VT_BLOB metadata fields set by `build_process_loopback_propvariant`.
        unsafe {
            assert_eq!(_prop.Anonymous.Anonymous.vt, VT_BLOB);
            assert_eq!(
                _prop.Anonymous.Anonymous.Anonymous.blob.cbSize,
                size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32
            );
        }
    }

    #[test]
    fn process_alive_detects_self_and_rejects_zero() {
        assert!(is_process_alive(std::process::id()));
        assert!(!is_process_alive(0));
    }
}
