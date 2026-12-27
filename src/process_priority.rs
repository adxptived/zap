//! Best-effort scheduling policy for dedicated low-impact workers.

use crate::parallelism::Impact;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerSource {
    Ac,
    Battery,
    Unknown,
}

#[cfg(windows)]
pub fn system_power_source() -> PowerSource {
    #[repr(C)]
    #[derive(Default)]
    #[allow(dead_code)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemPowerStatus(lp_system_power_status: *mut SystemPowerStatus) -> i32;
    }

    let mut status = SystemPowerStatus::default();
    // SAFETY: `status` is a valid, properly aligned `SYSTEM_POWER_STATUS` buffer.
    let ok = unsafe { GetSystemPowerStatus(&mut status) };
    if ok == 0 {
        return PowerSource::Unknown;
    }
    match status.ac_line_status {
        0 => PowerSource::Battery,
        1 => PowerSource::Ac,
        _ => PowerSource::Unknown,
    }
}

#[cfg(not(windows))]
pub fn system_power_source() -> PowerSource {
    PowerSource::Unknown
}

pub fn is_on_battery() -> bool {
    system_power_source() == PowerSource::Battery
}

pub fn apply(impact: Impact) {
    match impact {
        Impact::Low => lower_current_thread(),
        Impact::Balanced => {
            #[cfg(windows)]
            lower_current_thread();
        }
        Impact::Fast => {}
    }
}

#[cfg(windows)]
pub fn apply_process(impact: Impact) {
    const IDLE_PRIORITY_CLASS: u32 = 0x0000_0040;
    const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
    const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetPriorityClass(process: *mut std::ffi::c_void, priority_class: u32) -> i32;
    }

    let class = match impact {
        Impact::Low => IDLE_PRIORITY_CLASS,
        Impact::Balanced => BELOW_NORMAL_PRIORITY_CLASS,
        Impact::Fast => NORMAL_PRIORITY_CLASS,
    };
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `class`
    // is one of the documented Win32 priority class constants.
    unsafe {
        SetPriorityClass(GetCurrentProcess(), class);
    }
}

#[cfg(not(windows))]
pub fn apply_process(_impact: Impact) {}

#[cfg(windows)]
pub fn available_memory_percent() -> Option<u32> {
    #[repr(C)]
    #[allow(dead_code)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(lp_buffer: *mut MemoryStatusEx) -> i32;
    }

    let mut mem = MemoryStatusEx {
        dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
        dw_memory_load: 0,
        ull_total_phys: 0,
        ull_avail_phys: 0,
        ull_total_page_file: 0,
        ull_avail_page_file: 0,
        ull_total_virtual: 0,
        ull_avail_virtual: 0,
        ull_avail_extended_virtual: 0,
    };
    // SAFETY: `mem` is properly initialized with `dw_length` set to its size.
    if unsafe { GlobalMemoryStatusEx(&mut mem) } == 0 {
        return None;
    }
    Some(100u32.saturating_sub(mem.dw_memory_load))
}

#[cfg(not(windows))]
pub fn available_memory_percent() -> Option<u32> {
    None
}

pub fn cap_workers_for_memory_percent(workers: usize, avail_pct: Option<u32>) -> usize {
    if avail_pct.is_some_and(|p| p <= 10) {
        workers.clamp(1, 2)
    } else {
        workers.max(1)
    }
}

pub fn cap_workers_for_memory(workers: usize) -> usize {
    cap_workers_for_memory_percent(workers, available_memory_percent())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_workers_for_memory_percent_caps_under_pressure() {
        assert_eq!(cap_workers_for_memory_percent(8, Some(0)), 2);
        assert_eq!(cap_workers_for_memory_percent(8, Some(5)), 2);
        assert_eq!(cap_workers_for_memory_percent(8, Some(10)), 2);
        assert_eq!(cap_workers_for_memory_percent(1, Some(5)), 1);
        assert_eq!(cap_workers_for_memory_percent(0, Some(5)), 1);
    }

    #[test]
    fn cap_workers_for_memory_percent_preserves_when_headroom_exists() {
        assert_eq!(cap_workers_for_memory_percent(8, Some(11)), 8);
        assert_eq!(cap_workers_for_memory_percent(4, Some(50)), 4);
        assert_eq!(cap_workers_for_memory_percent(8, None), 8);
        assert_eq!(cap_workers_for_memory_percent(0, None), 1);
    }

    #[test]
    fn available_memory_percent_matches_platform() {
        let pct = available_memory_percent();
        #[cfg(windows)]
        {
            let value = pct.expect("GlobalMemoryStatusEx should succeed on Windows");
            assert!(value <= 100, "unexpected available memory percent: {value}");
        }
        #[cfg(not(windows))]
        {
            assert_eq!(pct, None);
        }
    }
}
