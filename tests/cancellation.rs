//! Exercise the real process-wide cancellation and pause flags in a separate
//! test executable. Locking only the tests that set the flags was not enough:
//! concurrently executing ordinary filesystem tests could still observe them.
use std::fs::{self, File};
use std::path::PathBuf;
use zap::delete::delete_file_roots_bulk;
use zap::stop::{
    request_pause, request_resume, request_stop, reset, wait_if_paused, TEST_FLAG_SERIAL as SERIAL,
};

fn create_test_dir() -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("zap-cancellation-{:032x}", rand::random::<u128>()));
    fs::create_dir(&dir).unwrap();
    dir
}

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
#[test]
fn test_delete_file_roots_bulk_marks_skipped_paths_cancelled_on_stop() {
    // A stop request must not let skipped paths look like successes:
    // the GUI and the operation journal treat "no error" as deleted.
    let temp = create_test_dir();
    let files: Vec<PathBuf> = (0..64)
        .map(|i| {
            let path = temp.join(format!("file-{i}.txt"));
            File::create(&path).unwrap();
            path
        })
        .collect();

    // Serialize with all other tests that touch the global stop flag.
    let _guard = zap::stop::TEST_FLAG_SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    zap::stop::request_stop();
    let summary = delete_file_roots_bulk(&files, false, false, None);
    zap::stop::reset();

    // Every path must be accounted for: deleted + errors == total.
    assert_eq!(
        summary.deleted as usize + summary.errors.len(),
        files.len(),
        "no path may silently disappear from the summary"
    );
    for (_, err) in &summary.errors {
        assert_eq!(err, "cancelled by user");
    }
    // Paths reported as errors must still exist on disk.
    for (path, _) in &summary.errors {
        assert!(path.exists(), "cancelled path {path:?} was deleted");
    }
    let _ = fs::remove_dir_all(&temp);
}

#[cfg(windows)]
#[test]
fn test_recycle_honours_stop_request() {
    let _guard = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let dir = create_test_dir();
    let file = dir.join("keep.txt");
    fs::write(&file, b"x").unwrap();

    zap::stop::request_stop();
    let result = zap::recycle::recycle_paths(std::slice::from_ref(&file), None);
    zap::stop::reset();

    let failures = result.unwrap();
    assert!(file.exists(), "nothing may be recycled after a stop");
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].1.kind(), std::io::ErrorKind::Interrupted);
    let _ = fs::remove_dir_all(&dir);
}
