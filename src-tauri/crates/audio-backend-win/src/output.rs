//! Windows WASAPI render device enumeration and real-time output streams.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use audio_dsp::CHANNELS;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Media::Audio::{
    IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    DEVICE_STATE_ACTIVE, eConsole, eRender,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetThreadPriority, WaitForSingleObject,
    THREAD_PRIORITY_TIME_CRITICAL,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows_core::{HSTRING, PCWSTR};

use crate::{
    canonical_wave_format, AudioDeviceInfo, AudioRingConsumer, BackendError, ComMtaGuard,
    OwnedHandle, StereoJitterReader, DEFAULT_JITTER_HIGH_WATER_FRAMES,
    DEFAULT_JITTER_TARGET_FRAMES,
};

const WAIT_TICK_MS: u32 = 50;

/// Enumerates all active Windows audio render endpoints.
pub fn enumerate_output_devices() -> Result<Vec<AudioDeviceInfo>, BackendError> {
    let handle = thread::Builder::new()
        .name("lunamix-device-enum".to_string())
        .spawn(enumerate_output_devices_mta)
        .map_err(BackendError::ThreadSpawn)?;

    handle.join().unwrap_or_else(|_| {
        Err(BackendError::Wasapi {
            context: "enumerate_output_devices",
            message: "device enumeration thread panicked".to_string(),
        })
    })
}

fn enumerate_output_devices_mta() -> Result<Vec<AudioDeviceInfo>, BackendError> {
    let _com = ComMtaGuard::init()?;

    // SAFETY: COM is initialized on this thread.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| {
            BackendError::Wasapi {
                context: "CoCreateInstance(MMDeviceEnumerator)",
                message: e.to_string(),
            }
        })?;

    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
        .ok()
        .and_then(|dev| query_device_id(&dev));

    // SAFETY: `enumerator` is valid; queries active render endpoints.
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .map_err(|e| BackendError::Wasapi {
            context: "EnumAudioEndpoints",
            message: e.to_string(),
        })?;

    // SAFETY: `collection` is a valid `IMMDeviceCollection`.
    let count = unsafe { collection.GetCount() }.map_err(|e| BackendError::Wasapi {
        context: "IMMDeviceCollection::GetCount",
        message: e.to_string(),
    })?;

    let mut devices = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `idx < count` for `collection`.
        let Ok(dev) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        let Some(id) = query_device_id(&dev) else {
            continue;
        };
        let name = query_device_friendly_name(&dev).unwrap_or_else(|| id.clone());
        let is_default = default_id.as_deref() == Some(id.as_str());
        let is_virtual = is_virtual_endpoint_name(&name);

        devices.push(AudioDeviceInfo {
            id,
            name,
            is_default,
            is_virtual,
        });
    }

    devices.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(devices)
}

pub(crate) fn is_virtual_endpoint_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.contains("virtual")
        || lower.contains("vb-audio")
        || lower.contains("cable")
        || lower.contains("voicemeeter")
        || lower.contains("vac")
        || lower.contains("obs")
}

pub(crate) fn query_device_id(device: &IMMDevice) -> Option<String> {
    // SAFETY: `device` is a valid `IMMDevice`; `GetId` returns a CoTaskMem-allocated UTF-16 string.
    let pwstr = unsafe { device.GetId() }.ok()?;
    let id = if pwstr.is_null() {
        None
    } else {
        // SAFETY: `pwstr` is a valid null-terminated UTF-16 string.
        unsafe { pwstr.to_string() }.ok()
    };
    // SAFETY: `pwstr` was allocated by COM task allocator.
    unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
    id
}

pub(crate) fn query_device_friendly_name(device: &IMMDevice) -> Option<String> {
    // SAFETY: `device` is valid; opens read-only property store.
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }.ok()?;
    // SAFETY: `PKEY_Device_FriendlyName` is a valid constant property key.
    let prop = unsafe { store.GetValue(&PKEY_Device_FriendlyName) }.ok()?;

    // SAFETY: Reading `Anonymous` fields on a valid `PROPVARIANT` initialized by `GetValue`.
    // `windows 0.62`'s `PROPVARIANT::drop` calls `PropVariantClear` automatically on drop.
    unsafe {
        let inner = &prop.Anonymous.Anonymous;
        if inner.vt == VT_LPWSTR && !inner.Anonymous.pwszVal.is_null() {
            inner.Anonymous.pwszVal.to_string().ok()
        } else {
            None
        }
    }
}

/// Active WASAPI render stream pulling 48 kHz stereo `f32` audio from a lock-free ring buffer.
pub struct WasapiOutputStream {
    device_id: String,
    stop_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl WasapiOutputStream {
    /// Starts rendering audio from `consumer` to `device_id` (or the default console render endpoint when `None`).
    pub fn start(
        device_id: Option<&str>,
        consumer: AudioRingConsumer,
    ) -> Result<Self, BackendError> {
        let requested_id = device_id.map(ToOwned::to_owned);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let alive_flag = Arc::new(AtomicBool::new(false));
        let alive_clone = Arc::clone(&alive_flag);
        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel::<Result<String, BackendError>>(1);

        let thread = thread::Builder::new()
            .name("lunamix-wasapi-out".to_string())
            .spawn(move || {
                output_thread_entry(requested_id, consumer, stop_clone, alive_clone, ready_tx);
            })
            .map_err(BackendError::ThreadSpawn)?;

        match ready_rx.recv() {
            Ok(Ok(resolved_id)) => Ok(Self {
                device_id: resolved_id,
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
                Err(BackendError::Wasapi {
                    context: "WasapiOutputStream::start",
                    message: "output thread exited before completing initialization".to_string(),
                })
            }
        }
    }

    /// Returns the resolved Windows device ID used by this render stream.
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Returns `true` while the output render loop is actively running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.alive_flag.load(Ordering::Acquire)
    }

    /// Stops the render thread and waits for it to exit cleanly.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for WasapiOutputStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn output_thread_entry(
    requested_id: Option<String>,
    mut consumer: AudioRingConsumer,
    stop_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<Result<String, BackendError>>,
) {
    // Keep COM MTA initialized for the entire thread lifetime so `CoUninitialize` runs
    // only AFTER `audio_client` and `render_client` are dropped.
    let _com = match ComMtaGuard::init() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let init_res: Result<(String, IAudioClient, IAudioRenderClient, u32, OwnedHandle), BackendError> =
        (|| {
            // SAFETY: COM is initialized on this thread.
            let enumerator: IMMDeviceEnumerator =
                unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(
                    |e| BackendError::Wasapi {
                        context: "CoCreateInstance(MMDeviceEnumerator)",
                        message: e.to_string(),
                    },
                )?;

            let device = match requested_id {
                Some(ref id) => {
                    let wide = HSTRING::from(id.as_str());
                    // SAFETY: `wide` is a valid null-terminated UTF-16 string.
                    unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) }.map_err(|_| {
                        BackendError::DeviceNotFound(id.clone())
                    })?
                }
                None => {
                    // SAFETY: Queries default render console device.
                    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }.map_err(
                        |e| BackendError::Wasapi {
                            context: "GetDefaultAudioEndpoint",
                            message: e.to_string(),
                        },
                    )?
                }
            };

            let resolved_id = query_device_id(&device).unwrap_or_default();

            // SAFETY: `device` is a valid `IMMDevice` activating `IAudioClient`.
            let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|e| BackendError::Wasapi {
                    context: "IMMDevice::Activate(IAudioClient)",
                    message: e.to_string(),
                })?;

            let wave_format = canonical_wave_format();
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

            // SAFETY: `audio_client` is valid and `wave_format` is 48 kHz IEEE float stereo.
            unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    300_000, // 30 ms
                    0,
                    &wave_format,
                    None,
                )
            }
            .map_err(|e| BackendError::Wasapi {
                context: "IAudioClient::Initialize",
                message: e.to_string(),
            })?;

            // SAFETY: `audio_client` is initialized.
            let buffer_frames = unsafe { audio_client.GetBufferSize() }.map_err(|e| {
                BackendError::Wasapi {
                    context: "IAudioClient::GetBufferSize",
                    message: e.to_string(),
                }
            })?;

            // SAFETY: Creates an unnamed auto-reset Win32 event for buffer-ready signaling.
            let ready_event = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
                BackendError::Wasapi {
                    context: "CreateEventW(output)",
                    message: e.to_string(),
                }
            })?;
            let event_guard = OwnedHandle(ready_event);

            // SAFETY: `ready_event` is a valid Win32 event handle.
            unsafe { audio_client.SetEventHandle(ready_event) }.map_err(|e| {
                BackendError::Wasapi {
                    context: "IAudioClient::SetEventHandle",
                    message: e.to_string(),
                }
            })?;

            // SAFETY: `audio_client` is initialized.
            let render_client: IAudioRenderClient =
                unsafe { audio_client.GetService() }.map_err(|e| BackendError::Wasapi {
                    context: "GetService(IAudioRenderClient)",
                    message: e.to_string(),
                })?;

            // Pre-fill initial buffer with silence before starting playback to prevent startup click.
            if buffer_frames > 0 {
                // SAFETY: `buffer_frames` equals full buffer capacity before `Start()`.
                if let Ok(ptr) = unsafe { render_client.GetBuffer(buffer_frames) } {
                    let total_samples = (buffer_frames as usize) * CHANNELS;
                    // SAFETY: `ptr` points to `buffer_frames` stereo `f32` frames.
                    let slice = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<f32>(), total_samples) };
                    slice.fill(0.0);
                    // SAFETY: Paired 1:1 with `GetBuffer`.
                    let _ = unsafe { render_client.ReleaseBuffer(buffer_frames, 0) };
                }
            }

            // SAFETY: `audio_client` is initialized and pre-filled.
            unsafe { audio_client.Start() }.map_err(|e| BackendError::Wasapi {
                context: "IAudioClient::Start",
                message: e.to_string(),
            })?;

            Ok((
                resolved_id,
                audio_client,
                render_client,
                buffer_frames,
                event_guard,
            ))
        })();

    let (_resolved_id, audio_client, render_client, buffer_frames, event_guard) = match init_res {
        Ok(parts) => {
            alive_flag.store(true, Ordering::Release);
            let _ = ready_tx.send(Ok(parts.0.clone()));
            parts
        }
        Err(err) => {
            alive_flag.store(false, Ordering::Release);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let mut jitter = StereoJitterReader::new(
        DEFAULT_JITTER_TARGET_FRAMES,
        DEFAULT_JITTER_HIGH_WATER_FRAMES,
    );

    // SAFETY: Raising thread priority on the current render thread is safe.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }

    while !stop_flag.load(Ordering::Acquire) {
        // SAFETY: `event_guard.0` is a valid Win32 event handle owned by this thread.
        let wait = unsafe { WaitForSingleObject(event_guard.0, WAIT_TICK_MS) };
        if wait != WAIT_OBJECT_0 && stop_flag.load(Ordering::Acquire) {
            break;
        }

        // SAFETY: `audio_client` is valid and started.
        let Ok(padding) = (unsafe { audio_client.GetCurrentPadding() }) else {
            break;
        };
        let available_frames = buffer_frames.saturating_sub(padding);
        if available_frames == 0 {
            continue;
        }

        // SAFETY: `available_frames <= buffer_frames - padding`; buffer stays valid until `ReleaseBuffer`.
        let Ok(ptr) = (unsafe { render_client.GetBuffer(available_frames) }) else {
            break;
        };
        let total_samples = (available_frames as usize) * CHANNELS;
        // SAFETY: `ptr` points to `total_samples` writable `f32` samples.
        let dest = unsafe { std::slice::from_raw_parts_mut(ptr.cast::<f32>(), total_samples) };

        let _ = jitter.read_interleaved(&mut consumer, dest);

        // SAFETY: Paired 1:1 with `GetBuffer(available_frames)` above.
        if unsafe { render_client.ReleaseBuffer(available_frames, 0) }.is_err() {
            break;
        }
    }

    alive_flag.store(false, Ordering::Release);
    // SAFETY: `audio_client` was started on this thread.
    unsafe {
        let _ = audio_client.Stop();
    }
}
