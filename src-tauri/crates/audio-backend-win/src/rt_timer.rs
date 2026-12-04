//! Windows high-resolution waitable timer and real-time thread priority elevation.

use std::time::Duration;

use windows::Win32::Foundation::WAIT_OBJECT_0;
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, GetCurrentThread, SetThreadPriority, SetWaitableTimer,
    WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, THREAD_PRIORITY_TIME_CRITICAL,
    TIMER_ALL_ACCESS,
};
use windows_core::PCWSTR;

use crate::OwnedHandle;

/// Elevates the calling OS thread to Windows real-time audio priority (`THREAD_PRIORITY_TIME_CRITICAL`).
pub fn elevate_current_thread_rt() {
    // SAFETY: Raising thread priority on the current thread has no preconditions and is safe to call repeatedly.
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
}

/// High-resolution sub-millisecond sleep timer backed by Windows `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`.
///
/// Falls back transparently to `std::thread::sleep` if the OS timer cannot be created or armed.
pub struct HighResTimer {
    handle: Option<OwnedHandle>,
}

impl HighResTimer {
    /// Creates an unnamed high-resolution waitable timer handle once (outside RT loops).
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: `CreateWaitableTimerExW` with null security attributes and null name creates a private unnamed timer.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                PCWSTR::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()
        .map(OwnedHandle);

        Self { handle }
    }

    /// Sleeps for `duration` without heap allocations or OS 15.6 ms timer quantization.
    pub fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }

        let Some(ref owned) = self.handle else {
            std::thread::sleep(duration);
            return;
        };

        // Negative relative due time in 100-nanosecond intervals (clamped >= 1 interval).
        let ticks_100ns = (duration.as_nanos() / 100)
            .max(1)
            .min(i64::MAX as u128) as i64;
        let due_time = -ticks_100ns;

        // SAFETY: `owned.0` is a valid waitable timer handle and `due_time` points to a valid stack `i64`.
        let armed = unsafe { SetWaitableTimer(owned.0, &due_time, 0, None, None, false) }.is_ok();
        if !armed {
            std::thread::sleep(duration);
            return;
        }

        let timeout_ms = (duration.as_millis().min(u128::from(u32::MAX - 50)) as u32)
            .saturating_add(50)
            .max(50);

        // SAFETY: `owned.0` is a valid signaled-on-expire handle; bounded timeout prevents hangs.
        let wait = unsafe { WaitForSingleObject(owned.0, timeout_ms) };
        if wait != WAIT_OBJECT_0 {
            std::thread::yield_now();
        }
    }
}

impl Default for HighResTimer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn high_res_timer_sleeps_accurately_for_10ms() {
        let timer = HighResTimer::new();
        assert!(
            timer.handle.is_some(),
            "CREATE_WAITABLE_TIMER_HIGH_RESOLUTION should succeed on Windows 10/11"
        );

        // Warm up once before measuring scheduling latency.
        timer.sleep(Duration::from_millis(2));

        let start = Instant::now();
        timer.sleep(Duration::from_millis(10));
        let elapsed = start.elapsed();

        assert!(
            elapsed >= Duration::from_millis(8) && elapsed <= Duration::from_millis(30),
            "expected ~10 ms sleep, observed {elapsed:?}"
        );
    }
}
