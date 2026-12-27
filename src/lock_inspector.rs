//! Read-only inspection of processes holding locks on a file.
//!
//! On Windows this uses the Restart Manager API (`rstrtmgr.dll`), loaded
//! dynamically via `LoadLibraryW`/`GetProcAddress` so there is no link-time
//! dependency. This module is strictly read-only: it NEVER calls `RmShutdown`,
//! `TerminateProcess`, or any other process-modifying API.

use std::path::Path;

/// A process reported as holding an open handle to a target file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LockingProcess {
    /// Executable or service name (e.g. `notepad.exe`).
    pub name: String,
    /// Operating system process ID.
    pub pid: u32,
    /// Human-readable application name reported by Restart Manager (`strAppName`).
    pub app_name: String,
}

/// Return the processes currently locking `path`, if any can be determined.
///
/// Strictly read-only. On non-Windows platforms or on any OS error, returns an
/// empty `Vec`.
pub fn find_locking_processes(path: &Path) -> Vec<LockingProcess> {
    #[cfg(windows)]
    {
        windows_impl::find_locking_processes(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Vec::new()
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::LockingProcess;
    use std::collections::HashSet;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    const ERROR_SUCCESS: u32 = 0;
    const ERROR_MORE_DATA: u32 = 234;
    const CCH_RM_SESSION_KEY: usize = 32;
    const CCH_RM_MAX_APP_NAME: usize = 255;
    const CCH_RM_MAX_SVC_NAME: usize = 63;
    const MAX_LOCKING_PROCESSES: usize = 256;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct RmFileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct RmUniqueProcess {
        dw_process_id: u32,
        process_start_time: RmFileTime,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    #[allow(dead_code)]
    struct RmProcessInfo {
        process: RmUniqueProcess,
        str_app_name: [u16; CCH_RM_MAX_APP_NAME + 1],
        str_service_short_name: [u16; CCH_RM_MAX_SVC_NAME + 1],
        application_type: u32,
        app_status: u32,
        ts_session_id: u32,
        b_restartable: i32,
    }

    type RmStartSessionFn = unsafe extern "system" fn(
        p_session_handle: *mut u32,
        dw_session_flags: u32,
        str_session_key: *mut u16,
    ) -> u32;

    type RmRegisterResourcesFn = unsafe extern "system" fn(
        dw_session_handle: u32,
        n_files: u32,
        rgs_file_names: *const *const u16,
        n_applications: u32,
        rg_applications: *const c_void,
        n_services: u32,
        rgs_service_names: *const *const u16,
    ) -> u32;

    type RmGetListFn = unsafe extern "system" fn(
        dw_session_handle: u32,
        pn_proc_info_needed: *mut u32,
        pn_proc_info: *mut u32,
        rg_affected_apps: *mut RmProcessInfo,
        lpdw_reboot_reasons: *mut u32,
    ) -> u32;

    type RmEndSessionFn = unsafe extern "system" fn(dw_session_handle: u32) -> u32;

    extern "system" {
        fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
        fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *const c_void;
        fn FreeLibrary(hLibModule: *mut c_void) -> i32;
        fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: i32, dwProcessId: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            hProcess: *mut c_void,
            dwFlags: u32,
            lpExeName: *mut u16,
            lpdwSize: *mut u32,
        ) -> i32;
        fn CloseHandle(hObject: *mut c_void) -> i32;
    }

    struct DllGuard(*mut c_void);

    impl DllGuard {
        fn load(name_nul: &[u16]) -> Option<Self> {
            // SAFETY: `name_nul` is NUL-terminated UTF-16 and lives for the call.
            let module = unsafe { LoadLibraryW(name_nul.as_ptr()) };
            (!module.is_null()).then_some(Self(module))
        }

        fn proc(&self, name_nul: &[u8]) -> Option<*const c_void> {
            // SAFETY: `self.0` is a live HMODULE and `name_nul` is NUL-terminated ASCII.
            let sym = unsafe { GetProcAddress(self.0, name_nul.as_ptr()) };
            (!sym.is_null()).then_some(sym)
        }
    }

    impl Drop for DllGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was obtained from `LoadLibraryW` and is freed once.
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }

    struct RmSessionGuard {
        handle: u32,
        end_session: RmEndSessionFn,
    }

    impl Drop for RmSessionGuard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` was created by `RmStartSession` and `DllGuard`
            // outlives `RmSessionGuard` in the caller's stack frame.
            unsafe {
                (self.end_session)(self.handle);
            }
        }
    }

    struct ProcessHandleGuard(*mut c_void);

    impl Drop for ProcessHandleGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` was opened by `OpenProcess` and is closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub(super) fn wide_path_for_rm(path: &Path) -> Vec<u16> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        // Strip the verbatim prefix (`\\?\C:\...`) when present so Restart Manager
        // matches standard Win32 file handles.
        if wide.len() >= 6
            && wide[0] == b'\\' as u16
            && wide[1] == b'\\' as u16
            && wide[2] == b'?' as u16
            && wide[3] == b'\\' as u16
            && wide[5] == b':' as u16
        {
            wide.drain(..4);
        }
        wide.push(0);
        wide
    }

    fn wide_nul_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn process_image_basename(pid: u32) -> Option<String> {
        // SAFETY: `OpenProcess` with `PROCESS_QUERY_LIMITED_INFORMATION` is read-only.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            return None;
        }
        let _guard = ProcessHandleGuard(raw);
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: `raw` is a live process handle and `buf` has capacity `len`.
        let ok = unsafe { QueryFullProcessImageNameW(raw, 0, buf.as_mut_ptr(), &mut len) };
        if ok == 0 || len == 0 {
            return None;
        }
        let used = (len as usize).min(buf.len());
        let full = String::from_utf16_lossy(&buf[..used]);
        let name = full.rsplit(['\\', '/']).next().unwrap_or(&full);
        (!name.is_empty()).then(|| name.to_owned())
    }

    pub(super) fn find_locking_processes(path: &Path) -> Vec<LockingProcess> {
        const RSTRTMGR_DLL: &[u16] = &[
            b'r' as u16,
            b's' as u16,
            b't' as u16,
            b'r' as u16,
            b't' as u16,
            b'm' as u16,
            b'g' as u16,
            b'r' as u16,
            b'.' as u16,
            b'd' as u16,
            b'l' as u16,
            b'l' as u16,
            0,
        ];

        // `dll` must be declared before `session` so `RmEndSession` runs before `FreeLibrary`.
        let Some(dll) = DllGuard::load(RSTRTMGR_DLL) else {
            return Vec::new();
        };

        let (Some(start_sym), Some(register_sym), Some(get_list_sym), Some(end_sym)) = (
            dll.proc(b"RmStartSession\0"),
            dll.proc(b"RmRegisterResources\0"),
            dll.proc(b"RmGetList\0"),
            dll.proc(b"RmEndSession\0"),
        ) else {
            return Vec::new();
        };

        // SAFETY: function pointers were resolved by exact export name from `rstrtmgr.dll`.
        let rm_start_session: RmStartSessionFn = unsafe { std::mem::transmute(start_sym) };
        let rm_register_resources: RmRegisterResourcesFn =
            unsafe { std::mem::transmute(register_sym) };
        let rm_get_list: RmGetListFn = unsafe { std::mem::transmute(get_list_sym) };
        let rm_end_session: RmEndSessionFn = unsafe { std::mem::transmute(end_sym) };

        let mut session_handle: u32 = 0;
        let mut session_key = [0u16; CCH_RM_SESSION_KEY + 1];
        // SAFETY: valid out-pointers for `RmStartSession`.
        let status = unsafe { rm_start_session(&mut session_handle, 0, session_key.as_mut_ptr()) };
        if status != ERROR_SUCCESS {
            return Vec::new();
        }
        let session = RmSessionGuard {
            handle: session_handle,
            end_session: rm_end_session,
        };

        let wide_path = wide_path_for_rm(path);
        let file_ptr = wide_path.as_ptr();
        // SAFETY: `file_ptr` points to a NUL-terminated UTF-16 path alive for the call.
        let status = unsafe {
            rm_register_resources(
                session.handle,
                1,
                &file_ptr,
                0,
                std::ptr::null(),
                0,
                std::ptr::null(),
            )
        };
        if status != ERROR_SUCCESS {
            return Vec::new();
        }

        let mut proc_info_needed: u32 = 0;
        let mut proc_info_count: u32 = 0;
        let mut reboot_reasons: u32 = 0;
        // SAFETY: querying required buffer size with count = 0 and null array pointer.
        let mut status = unsafe {
            rm_get_list(
                session.handle,
                &mut proc_info_needed,
                &mut proc_info_count,
                std::ptr::null_mut(),
                &mut reboot_reasons,
            )
        };
        if status == ERROR_SUCCESS || proc_info_needed == 0 {
            return Vec::new();
        }
        if status != ERROR_MORE_DATA {
            return Vec::new();
        }

        let mut infos: Vec<RmProcessInfo> = Vec::new();
        for _ in 0..3 {
            let cap = (proc_info_needed as usize).min(MAX_LOCKING_PROCESSES);
            if cap == 0 {
                return Vec::new();
            }
            // SAFETY: all-zero `RmProcessInfo` is a valid C struct bit pattern.
            infos.resize(cap, unsafe { std::mem::zeroed() });
            proc_info_count = cap as u32;
            // SAFETY: `infos` has `proc_info_count` writable elements.
            status = unsafe {
                rm_get_list(
                    session.handle,
                    &mut proc_info_needed,
                    &mut proc_info_count,
                    infos.as_mut_ptr(),
                    &mut reboot_reasons,
                )
            };
            if status == ERROR_SUCCESS {
                break;
            }
            if status != ERROR_MORE_DATA {
                return Vec::new();
            }
        }
        if status != ERROR_SUCCESS {
            return Vec::new();
        }

        let count = (proc_info_count as usize).min(infos.len());
        let mut seen_pids = HashSet::with_capacity(count);
        let mut result = Vec::with_capacity(count);
        for info in &infos[..count] {
            let pid = info.process.dw_process_id;
            if !seen_pids.insert(pid) {
                continue;
            }
            let raw_app = wide_nul_to_string(&info.str_app_name);
            let raw_svc = wide_nul_to_string(&info.str_service_short_name);
            let name = process_image_basename(pid)
                .or_else(|| (!raw_svc.is_empty()).then_some(raw_svc))
                .unwrap_or_else(|| raw_app.clone());
            let app_name = if raw_app.is_empty() {
                name.clone()
            } else {
                raw_app
            };
            result.push(LockingProcess {
                name,
                pid,
                app_name,
            });
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn unlocked_temp_file_returns_empty() {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "zap-lock-inspector-{}-{id}.tmp",
            std::process::id()
        ));
        fs::write(&path, b"unlocked").unwrap();
        let lockers = find_locking_processes(&path);
        let _ = fs::remove_file(&path);
        assert!(lockers.is_empty());
    }

    #[test]
    fn nonexistent_path_returns_empty() {
        let path = std::env::temp_dir().join("zap-lock-inspector-does-not-exist-987654321.tmp");
        assert!(find_locking_processes(&path).is_empty());
    }

    #[test]
    fn locking_process_serde_roundtrip() {
        let proc = LockingProcess {
            name: "notepad.exe".to_owned(),
            pid: 4242,
            app_name: "Notepad".to_owned(),
        };
        let json = serde_json::to_string(&proc).unwrap();
        assert!(json.contains("\"name\":\"notepad.exe\""));
        assert!(json.contains("\"pid\":4242"));
        assert!(json.contains("\"app_name\":\"Notepad\""));
        let decoded: LockingProcess = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, proc);
    }

    #[cfg(windows)]
    #[test]
    fn wide_path_for_rm_strips_verbatim_drive_prefix() {
        let wide = windows_impl::wide_path_for_rm(Path::new(r"\\?\C:\Temp\demo.txt"));
        assert_eq!(wide.last(), Some(&0));
        let text = String::from_utf16_lossy(&wide[..wide.len() - 1]);
        assert_eq!(text, r"C:\Temp\demo.txt");
    }
}
