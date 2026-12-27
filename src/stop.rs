//! Global graceful-stop and pause signals.
//! Stop is set by Ctrl+C handlers or the GUI Stop button; pause by the GUI
//! Pause button. Both are checked by deletion loops: stop bails out early
//! without panicking rayon scopes, pause blocks workers until resumed.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static STOP_PRESS_COUNT: AtomicUsize = AtomicUsize::new(0);
static PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);
static PAUSE_SIGNAL: LazyLock<(Mutex<()>, Condvar)> =
    LazyLock::new(|| (Mutex::new(()), Condvar::new()));

pub fn install_handler() {
    let _ = ctrlc::set_handler(request_stop);
}

#[inline]
pub fn is_stop_requested() -> bool {
    STOP_REQUESTED.load(Ordering::Relaxed)
}

#[inline]
pub fn stop_request_count() -> usize {
    STOP_PRESS_COUNT.load(Ordering::SeqCst)
}

/// Request a graceful stop programmatically (used by the GUI Stop button).
pub fn request_stop() {
    let (lock, signal) = &*PAUSE_SIGNAL;
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    STOP_PRESS_COUNT.fetch_add(1, Ordering::SeqCst);
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    signal.notify_all();
}

/// Pause all deletion loops at their next checkpoint (GUI Pause button).
pub fn request_pause() {
    let (lock, _) = &*PAUSE_SIGNAL;
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    PAUSE_REQUESTED.store(true, Ordering::SeqCst);
}

/// Resume previously paused deletion loops (GUI Resume button).
pub fn request_resume() {
    let (lock, signal) = &*PAUSE_SIGNAL;
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    PAUSE_REQUESTED.store(false, Ordering::SeqCst);
    signal.notify_all();
}

#[inline]
pub fn is_paused() -> bool {
    PAUSE_REQUESTED.load(Ordering::Relaxed)
}

/// Checkpoint for worker loops: returns immediately when not paused
/// (a single atomic load), otherwise blocks until resumed. Stop always
/// wins over pause so a paused run can still be cancelled.
#[inline]
pub fn wait_if_paused() {
    if !is_paused() || is_stop_requested() {
        return;
    }
    let (lock, signal) = &*PAUSE_SIGNAL;
    let mut guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    while is_paused() && !is_stop_requested() {
        guard = signal
            .wait(guard)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }
}

/// Unlike an unconditional sleep, a graceful stop wakes the retrying worker.
/// Reuse the same mutex as request_stop so a notification cannot be missed.
#[cfg(windows)]
pub(crate) fn wait_for_lock_delay(delay: std::time::Duration) {
    let (lock, signal) = &*PAUSE_SIGNAL;
    let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    drop(
        signal
            .wait_timeout_while(guard, delay, |_| !is_stop_requested())
            .unwrap_or_else(|p| p.into_inner()),
    );
}

/// Clear stop and pause flags before starting a new run (GUI runs are
/// in-process, so a previous cancellation/pause must not poison the next run).
pub fn reset() {
    // Wake under the same mutex as wait_if_paused: otherwise reset can
    // notify between its last flag check and entering the condition wait.
    let (lock, signal) = &*PAUSE_SIGNAL;
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    STOP_PRESS_COUNT.store(0, Ordering::SeqCst);
    PAUSE_REQUESTED.store(false, Ordering::SeqCst);
    signal.notify_all();
}

/// Crate-wide serialization for tests that mutate the process-global
/// stop/pause flags. Every such test (in any module) must hold this lock —
/// the default parallel test runner would otherwise let one test's flag
/// changes cancel another test's deletions mid-run.
#[allow(dead_code)]
pub static TEST_FLAG_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    struct ResetGuard;
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            reset();
        }
    }

    #[test]
    fn stop_request_count_increments_and_resets() {
        let _serial = TEST_FLAG_SERIAL
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reset();
        let _guard = ResetGuard;

        assert_eq!(stop_request_count(), 0);
        assert!(!is_stop_requested());

        request_stop();
        assert_eq!(stop_request_count(), 1);
        assert!(is_stop_requested());

        request_stop();
        assert_eq!(stop_request_count(), 2);
        assert!(is_stop_requested());

        reset();
        assert_eq!(stop_request_count(), 0);
        assert!(!is_stop_requested());
    }
}
