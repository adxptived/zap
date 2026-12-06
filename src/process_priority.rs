//! Best-effort scheduling policy for dedicated low-impact workers.

use crate::parallelism::Impact;

pub fn apply(impact: Impact) {
    if impact == Impact::Low {
        lower_current_thread();
    }
}

#[cfg(windows)]
fn lower_current_thread() {
    extern "system" {
        fn GetCurrentThread() -> *mut std::ffi::c_void;
        fn SetThreadPriority(thread: *mut std::ffi::c_void, priority: i32) -> i32;
    }
    // SAFETY: GetCurrentThread returns a valid pseudo handle; -1 is below normal.
    unsafe {
        SetThreadPriority(GetCurrentThread(), -1);
    }
}

#[cfg(target_os = "linux")]
fn lower_current_thread() {
    extern "C" {
        fn nice(increment: std::ffi::c_int) -> std::ffi::c_int;
    }
    // SAFETY: On Linux the nice value is per-thread. Only Low opts in.
    unsafe {
        nice(5);
    }
}

#[cfg(target_os = "macos")]
fn lower_current_thread() {
    extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, relative_priority: i32) -> i32;
    }
    // SAFETY: 0x09 is QOS_CLASS_BACKGROUND; this affects only this thread.
    unsafe {
        pthread_set_qos_class_self_np(0x09, 0);
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn lower_current_thread() {}
