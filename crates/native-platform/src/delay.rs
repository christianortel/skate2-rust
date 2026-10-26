//! Real current-thread Windows alertable waits; no guest APC queue is invented.
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertableWaitOutcome {
    /// The actual SleepEx return: zero for elapsed timeout, 0xC0 for host APC.
    pub native_result: u32,
    pub native_calls: u32,
}

/// Invoke the real alertable API at least once, even if lease reacquisition or
/// scheduling already consumed the interval. Short timeout slices bound cancel
/// latency; only a genuine elapsed deadline or delivered host APC completes.
pub fn wait_current_alertable_until(
    deadline: Instant,
    cancelled: &AtomicBool,
) -> io::Result<AlertableWaitOutcome> {
    #[cfg(windows)]
    {
        let mut calls = 0_u32;
        loop {
            if cancelled.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "alertable wait cancelled",
                ));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let milliseconds = if remaining.is_zero() { 0 } else { 1 };
            // SAFETY: SleepEx has no pointer arguments and operates exclusively
            // on this executing native thread. TRUE enables actual OS APCs.
            let result = unsafe { SleepEx(milliseconds, 1) };
            calls = calls
                .checked_add(1)
                .ok_or_else(|| io::Error::other("native wait count overflow"))?;
            if cancelled.load(Ordering::Acquire) {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "alertable wait cancelled",
                ));
            }
            match result {
                0xc0 => {
                    return Ok(AlertableWaitOutcome {
                        native_result: result,
                        native_calls: calls,
                    });
                }
                0 if Instant::now() >= deadline => {
                    return Ok(AlertableWaitOutcome {
                        native_result: result,
                        native_calls: calls,
                    });
                }
                0 => {}
                value => {
                    return Err(io::Error::other(format!(
                        "unsupported native SleepEx result {value:#x}"
                    )));
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (deadline, cancelled);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows alertable delay unavailable",
        ))
    }
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SleepEx(milliseconds: u32, alertable: i32) -> u32;
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;
    static APC_WITNESS: AtomicUsize = AtomicUsize::new(0);
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentThread() -> *mut core::ffi::c_void;
        fn QueueUserAPC(
            callback: unsafe extern "system" fn(usize),
            thread: *mut core::ffi::c_void,
            data: usize,
        ) -> u32;
    }
    unsafe extern "system" fn apc(data: usize) {
        APC_WITNESS.store(data, Ordering::Release);
    }
    #[test]
    fn actual_timeout_and_real_current_thread_apc_have_distinct_outcomes() {
        let cancel = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_millis(1);
        let timeout = wait_current_alertable_until(deadline, &cancel).unwrap();
        assert_eq!(timeout.native_result, 0);
        assert!(timeout.native_calls >= 1);
        assert!(Instant::now() >= deadline);
        // This controlled test queues a REAL host APC to this exact native
        // thread. It is distinct from any unsupported original game APC queue.
        assert_ne!(unsafe { QueueUserAPC(apc, GetCurrentThread(), 0x51a7) }, 0);
        let delivered =
            wait_current_alertable_until(Instant::now() + Duration::from_millis(1), &cancel)
                .unwrap();
        assert_eq!(delivered.native_result, 0xc0);
        assert_eq!(APC_WITNESS.load(Ordering::Acquire), 0x51a7);
        cancel.store(true, Ordering::Release);
        assert_eq!(
            wait_current_alertable_until(Instant::now(), &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }
}
