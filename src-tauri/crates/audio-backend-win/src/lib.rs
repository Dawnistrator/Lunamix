//! Windows WASAPI Process Loopback, Render Output, and Device Hotplug backend.

pub mod autostart;
pub mod capture;
pub mod game_detect;
pub mod hotplug;
pub mod jitter;
pub mod mic;
pub mod output;
pub mod rt_timer;

pub use autostart::{is_autostart_enabled, set_autostart_enabled};
pub use game_detect::{
    detect_best_game_session, foreground_window_pid, is_denylisted_process_name,
    is_known_non_game_pid, score_game_candidate, WindowSignal, GAME_SCORE_THRESHOLD,
};

pub use jitter::{
    JitterReadStatus, StereoJitterReader, DEFAULT_JITTER_HIGH_WATER_FRAMES,
    DEFAULT_JITTER_TARGET_FRAMES,
};
pub use rt_timer::{elevate_current_thread_rt, HighResTimer};

use audio_dsp::CHANNELS;
use ringbuf::{traits::Split, HeapCons, HeapProd, HeapRb};
use windows::Win32::Foundation::{CloseHandle, HANDLE, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::WAVEFORMATEX;

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

pub type AudioRingProducer = HeapProd<f32>;
pub type AudioRingConsumer = HeapCons<f32>;

/// Default per-stream ring buffer capacity: 200 ms of 48 kHz stereo f32 (9,600 frames).
pub const DEFAULT_RING_FRAMES: usize = 9_600;

/// Creates a lock-free SPSC ring buffer sized for `frames` stereo f32 frames.
#[must_use]
pub fn create_audio_ring_buffer(frames: usize) -> (AudioRingProducer, AudioRingConsumer) {
    let sample_capacity = frames.max(1) * CHANNELS;
    HeapRb::<f32>::new(sample_capacity).split()
}

/// Active Windows audio session metadata for process-loopback routing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioSessionInfo {
    pub pid: u32,
    pub process_name: String,
    pub display_name: String,
    pub exe_path: Option<String>,
    pub is_active: bool,
}

/// Windows render endpoint metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual: bool,
}

/// Endpoint hotplug notification emitted by `IMMNotificationClient`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceHotplugEvent {
    Added { device_id: String },
    Removed { device_id: String },
    StateChanged { device_id: String, state: u32 },
    DefaultChanged { device_id: String },
}

/// Error returned by the Windows WASAPI backend.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error("com initialization failed: {0}")]
    ComInit(String),
    #[error("wasapi call failed ({context}): {message}")]
    Wasapi {
        context: &'static str,
        message: String,
    },
    #[error("process loopback activation failed for pid {pid}: {message}")]
    LoopbackActivation { pid: u32, message: String },
    #[error("audio device not found: {0}")]
    DeviceNotFound(String),
    #[error("audio thread spawn failed: {0}")]
    ThreadSpawn(#[from] std::io::Error),
}

/// RAII guard for COM Multi-Threaded Apartment (MTA) initialization.
///
/// Only calls `CoUninitialize` when `CoInitializeEx` actually initialized COM on this thread.
pub(crate) struct ComMtaGuard {
    initialized: bool,
}

impl ComMtaGuard {
    pub(crate) fn init() -> Result<Self, BackendError> {
        // SAFETY: Initializing COM on the current thread with COINIT_MULTITHREADED has no preconditions.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { initialized: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { initialized: false })
        } else {
            Err(BackendError::ComInit(format!("HRESULT 0x{:08X}", hr.0)))
        }
    }
}

impl Drop for ComMtaGuard {
    fn drop(&mut self) {
        if self.initialized {
            // SAFETY: Paired 1:1 with a successful `CoInitializeEx` call on the same thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// RAII wrapper around a Win32 `HANDLE` that closes it on drop.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `OwnedHandle` exclusively owns a valid Win32 handle created by this crate.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Builds the canonical 48 kHz 32-bit IEEE float stereo `WAVEFORMATEX`.
pub(crate) fn canonical_wave_format() -> WAVEFORMATEX {
    let channels = CHANNELS as u16;
    let bits_per_sample = 32_u16;
    let block_align = channels * (bits_per_sample / 8);
    let sample_rate = audio_dsp::SAMPLE_RATE;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT_TAG,
        nChannels: channels,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * u32::from(block_align),
        nBlockAlign: block_align,
        wBitsPerSample: bits_per_sample,
        cbSize: 0,
    }
}

/// Builds a 48 kHz 32-bit IEEE float mono `WAVEFORMATEX` for mono microphones.
pub(crate) fn canonical_mono_wave_format() -> WAVEFORMATEX {
    let channels = 1_u16;
    let bits_per_sample = 32_u16;
    let block_align = channels * (bits_per_sample / 8);
    let sample_rate = audio_dsp::SAMPLE_RATE;
    WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_IEEE_FLOAT_TAG,
        nChannels: channels,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * u32::from(block_align),
        nBlockAlign: block_align,
        wBitsPerSample: bits_per_sample,
        cbSize: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::traits::{Consumer, Producer};

    #[test]
    fn ring_buffer_spsc_push_pop_and_overrun() {
        let (mut prod, mut cons) = create_audio_ring_buffer(4); // 8 f32 samples
        let input = [0.1_f32, 0.2, 0.3, 0.4, 0.5, 0.6];
        assert_eq!(prod.push_slice(&input), 6);

        let mut out = [0.0_f32; 8];
        let popped = cons.pop_slice(&mut out);
        assert_eq!(popped, 6);
        assert_eq!(&out[..6], &input);

        // Overrun drops cleanly without blocking or panicking.
        let oversized = [1.0_f32; 16];
        let pushed = prod.push_slice(&oversized);
        assert_eq!(pushed, 8);
    }
}
