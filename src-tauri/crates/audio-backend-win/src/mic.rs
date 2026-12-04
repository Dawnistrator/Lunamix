//! Windows WASAPI physical microphone (`eCapture`) enumeration and capture stream.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use audio_dsp::CHANNELS;
use ringbuf::traits::Producer;
use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::Media::Audio::{
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    DEVICE_STATE_ACTIVE, eCapture, eCommunications, eConsole,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetThreadPriority, WaitForSingleObject,
    THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_core::{HSTRING, PCWSTR};

use crate::output::{is_virtual_endpoint_name, query_device_friendly_name, query_device_id};
use crate::{
    canonical_mono_wave_format, canonical_wave_format, AudioDeviceInfo, AudioRingProducer,
    BackendError, ComMtaGuard, OwnedHandle,
};

const WAIT_TICK_MS: u32 = 50;
const CHUNK_FRAMES: usize = 480;
const CHUNK_STEREO_SAMPLES: usize = CHUNK_FRAMES * CHANNELS;

/// Enumerates all active Windows physical/virtual audio input (`eCapture`) endpoints.
pub fn enumerate_input_devices() -> Result<Vec<AudioDeviceInfo>, BackendError> {
    let handle = thread::Builder::new()
        .name("lunamix-mic-enum".to_string())
        .spawn(enumerate_input_devices_mta)
        .map_err(BackendError::ThreadSpawn)?;

    handle.join().unwrap_or_else(|_| {
        Err(BackendError::Wasapi {
            context: "enumerate_input_devices",
            message: "input device enumeration thread panicked".to_string(),
        })
    })
}

fn enumerate_input_devices_mta() -> Result<Vec<AudioDeviceInfo>, BackendError> {
    let _com = ComMtaGuard::init()?;

    // SAFETY: COM is initialized on this thread.
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| {
            BackendError::Wasapi {
                context: "CoCreateInstance(MMDeviceEnumerator)",
                message: e.to_string(),
            }
        })?;

    // SAFETY: Queries default communications microphone with console fallback.
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
        .or_else(|_| unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) })
        .ok()
        .and_then(|dev| query_device_id(&dev));

    // SAFETY: `enumerator` is valid; queries active capture endpoints.
    let collection = unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }
        .map_err(|e| BackendError::Wasapi {
            context: "EnumAudioEndpoints(eCapture)",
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

/// Active WASAPI microphone capture stream feeding 48 kHz stereo `f32` samples into a ring buffer.
pub struct MicCaptureStream {
    device_id: String,
    stop_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl MicCaptureStream {
    /// Starts capturing from `device_id` (or the default communications/console mic when `None`).
    pub fn start(
        device_id: Option<&str>,
        producer: AudioRingProducer,
    ) -> Result<Self, BackendError> {
        let requested_id = device_id.map(ToOwned::to_owned);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let alive_flag = Arc::new(AtomicBool::new(false));
        let alive_clone = Arc::clone(&alive_flag);
        let (ready_tx, ready_rx) =
            std::sync::mpsc::sync_channel::<Result<String, BackendError>>(1);

        let thread = thread::Builder::new()
            .name("lunamix-mic-cap".to_string())
            .spawn(move || {
                mic_thread_entry(requested_id, producer, stop_clone, alive_clone, ready_tx);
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
                    context: "MicCaptureStream::start",
                    message: "microphone capture thread exited before initialization".to_string(),
                })
            }
        }
    }

    /// Returns the resolved Windows capture device ID.
    #[must_use]
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Returns `true` while the microphone capture loop is actively running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.alive_flag.load(Ordering::Acquire)
    }

    /// Stops the microphone capture thread and joins cleanly.
    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for MicCaptureStream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn mic_thread_entry(
    requested_id: Option<String>,
    mut producer: AudioRingProducer,
    stop_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<Result<String, BackendError>>,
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

    let init_res: Result<(String, IAudioClient, IAudioCaptureClient, usize, OwnedHandle), BackendError> =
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
                    // SAFETY: Queries default communications/console capture device.
                    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
                        .or_else(|_| unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) })
                        .map_err(|e| BackendError::Wasapi {
                            context: "GetDefaultAudioEndpoint(eCapture)",
                            message: e.to_string(),
                        })?
                }
            };

            let resolved_id = query_device_id(&device).unwrap_or_default();

            // SAFETY: `device` is a valid `IMMDevice` activating `IAudioClient`.
            let audio_client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
                .map_err(|e| BackendError::Wasapi {
                    context: "IMMDevice::Activate(IAudioClient)",
                    message: e.to_string(),
                })?;

            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

            let stereo_fmt = canonical_wave_format();
            let mono_fmt = canonical_mono_wave_format();

            // Attempt stereo 48 kHz f32 first; fallback to mono 48 kHz f32 for mono mics.
            let capture_channels = if unsafe {
                audio_client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    flags,
                    400_000, // 40 ms
                    0,
                    &stereo_fmt,
                    None,
                )
            }
            .is_ok()
            {
                2_usize
            } else {
                // SAFETY: `audio_client` is valid; fallback initializes mono 48 kHz IEEE float.
                unsafe {
                    audio_client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        flags,
                        400_000, // 40 ms
                        0,
                        &mono_fmt,
                        None,
                    )
                }
                .map_err(|e| BackendError::Wasapi {
                    context: "IAudioClient::Initialize(eCapture)",
                    message: e.to_string(),
                })?;
                1_usize
            };

            // SAFETY: Creates unnamed auto-reset event for WASAPI sample-ready notifications.
            let sample_event = unsafe { CreateEventW(None, false, false, None) }.map_err(|e| {
                BackendError::Wasapi {
                    context: "CreateEventW(mic)",
                    message: e.to_string(),
                }
            })?;
            let event_guard = OwnedHandle(sample_event);

            // SAFETY: `sample_event` is a valid Win32 event handle.
            unsafe { audio_client.SetEventHandle(sample_event) }.map_err(|e| {
                BackendError::Wasapi {
                    context: "IAudioClient::SetEventHandle(mic)",
                    message: e.to_string(),
                }
            })?;

            // SAFETY: `audio_client` is initialized.
            let capture_client: IAudioCaptureClient =
                unsafe { audio_client.GetService() }.map_err(|e| BackendError::Wasapi {
                    context: "GetService(IAudioCaptureClient)",
                    message: e.to_string(),
                })?;

            // SAFETY: `audio_client` is initialized with event handle set.
            unsafe { audio_client.Start() }.map_err(|e| BackendError::Wasapi {
                context: "IAudioClient::Start(mic)",
                message: e.to_string(),
            })?;

            Ok((
                resolved_id,
                audio_client,
                capture_client,
                capture_channels,
                event_guard,
            ))
        })();

    let (_resolved_id, audio_client, capture_client, capture_channels, event_guard) = match init_res
    {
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

    // Pre-allocate silence and mono-to-stereo upmix buffers before entering the RT loop.
    let silence_buf = [0.0_f32; CHUNK_STEREO_SAMPLES];
    let mut upmix_buf = [0.0_f32; CHUNK_STEREO_SAMPLES];

    // SAFETY: Raising thread priority on the current capture thread is safe.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }

    while !stop_flag.load(Ordering::Acquire) {
        // SAFETY: `event_guard.0` is a valid Win32 event handle owned by this thread.
        let wait = unsafe { WaitForSingleObject(event_guard.0, WAIT_TICK_MS) };
        if wait != WAIT_OBJECT_0 && stop_flag.load(Ordering::Acquire) {
            break;
        }

        loop {
            // SAFETY: `capture_client` is a valid `IAudioCaptureClient`.
            let packet_frames = match unsafe { capture_client.GetNextPacketSize() } {
                Ok(n) => n,
                Err(_) => {
                    stop_flag.store(true, Ordering::Release);
                    break;
                }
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
                        let chunk = remaining.min(CHUNK_STEREO_SAMPLES);
                        let _ = producer.push_slice(&silence_buf[..chunk]);
                        remaining -= chunk;
                    }
                } else if capture_channels == 2 {
                    let total_samples = (num_frames as usize) * 2;
                    // SAFETY: `GetBuffer` returned `num_frames` stereo 32-bit float samples.
                    let samples =
                        unsafe { std::slice::from_raw_parts(data_ptr.cast::<f32>(), total_samples) };
                    let _ = producer.push_slice(samples);
                } else {
                    let total_frames = num_frames as usize;
                    // SAFETY: `GetBuffer` returned `num_frames` mono 32-bit float samples.
                    let mono =
                        unsafe { std::slice::from_raw_parts(data_ptr.cast::<f32>(), total_frames) };
                    let mut offset = 0_usize;
                    while offset < total_frames {
                        let chunk = (total_frames - offset).min(CHUNK_FRAMES);
                        for (i, &s) in mono[offset..offset + chunk].iter().enumerate() {
                            upmix_buf[i * 2] = s;
                            upmix_buf[i * 2 + 1] = s;
                        }
                        let _ = producer.push_slice(&upmix_buf[..chunk * 2]);
                        offset += chunk;
                    }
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
