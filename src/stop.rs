//! Global graceful-stop and pause signals.
//! Stop is set by Ctrl+C handlers or the GUI Stop button; pause by the GUI
//! Pause button. Both are checked by deletion loops: stop bails out early
//! without panicking rayon scopes, pause blocks workers until resumed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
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

/// Request a graceful stop programmatically (used by the GUI Stop button).
pub fn request_stop() {
    let (lock, signal) = &*PAUSE_SIGNAL;
    let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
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

/// Clear stop and pause flags before starting a new run (GUI runs are
/// in-process, so a previous cancellation/pause must not poison the next run).
pub fn reset() {
    STOP_REQUESTED.store(false, Ordering::SeqCst);
    PAUSE_REQUESTED.store(false, Ordering::SeqCst);
    PAUSE_SIGNAL.1.notify_all();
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

    use super::TEST_FLAG_SERIAL as SERIAL;

    #[test]
    fn wait_if_paused_returns_immediately_when_not_paused() {
        let _guard = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        reset();
        let start = std::time::Instant::now();
        wait_if_paused();
        assert!(start.elapsed().as_millis() < 40);
    }

    #[test]
    fn stop_wins_over_pause() {
        let _guard = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        reset();
        request_pause();
        request_stop();
        let start = std::time::Instant::now();
        wait_if_paused();
        assert!(
            start.elapsed().as_millis() < 200,
            "stop must break the pause wait"
        );
        reset();
    }

    #[test]
    fn resume_unblocks_paused_wait() {
        let _guard = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        reset();
        request_pause();
        let waiter = std::thread::spawn(wait_if_paused);
        std::thread::sleep(std::time::Duration::from_millis(120));
        assert!(
            !waiter.is_finished(),
            "worker must stay blocked while paused"
        );
        request_resume();
        waiter.join().unwrap();
        reset();
    }
}
