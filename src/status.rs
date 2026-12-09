//! Shared, low-overhead operation status snapshots.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusMode {
    Delete,
    Recycle,
    Shred,
    Preview,
}

#[derive(Clone, Debug)]
pub struct StatusSnapshot {
    pub mode: StatusMode,
    pub processed: u64,
    pub total: Option<u64>,
    pub succeeded: u64,
    pub failed: u64,
    pub skipped: u64,
    pub not_started: u64,
    pub message: String,
    pub finished: bool,
    pub finished_at: Option<Instant>,
    pub started: Instant,
}
impl StatusSnapshot {
    pub fn new(mode: StatusMode, total: Option<u64>) -> Self {
        Self {
            mode,
            processed: 0,
            total,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            not_started: 0,
            message: String::new(),
            finished: false,
            finished_at: None,
            started: Instant::now(),
        }
    }
    pub fn fraction(&self) -> Option<f32> {
        self.total
            .filter(|n| *n > 0)
            .map(|n| (self.processed as f32 / n as f32).clamp(0.0, 1.0))
    }
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}
#[derive(Clone)]
pub struct StatusStore(Arc<Mutex<StatusSnapshot>>);

/// Calculate a window origin inside a monitor work area. Coordinates are
/// logical offsets for Custom placement; callers convert to physical pixels
/// using the current monitor DPI.
#[allow(clippy::too_many_arguments)]
pub fn placement_origin(
    placement: crate::settings::StatusPlacement,
    work_left: i32,
    work_top: i32,
    work_right: i32,
    work_bottom: i32,
    width: i32,
    height: i32,
    x: i32,
    y: i32,
    dpi: u32,
) -> (i32, i32) {
    let scale = dpi.max(96) as f32 / 96.0;
    let margin = (16.0 * scale).round() as i32;
    let w = (width as f32 * scale).round() as i32;
    let h = (height as f32 * scale).round() as i32;
    let (mut left, mut top) = match placement {
        crate::settings::StatusPlacement::TopLeft => (work_left + margin, work_top + margin),
        crate::settings::StatusPlacement::TopRight => (work_right - w - margin, work_top + margin),
        crate::settings::StatusPlacement::BottomLeft => {
            (work_left + margin, work_bottom - h - margin)
        }
        crate::settings::StatusPlacement::BottomRight => {
            (work_right - w - margin, work_bottom - h - margin)
        }
        crate::settings::StatusPlacement::Custom => (
            work_left + (x as f32 * scale) as i32,
            work_top + (y as f32 * scale) as i32,
        ),
        crate::settings::StatusPlacement::BottomCenter => (
            work_left + (work_right - work_left - w) / 2,
            work_bottom - h - margin,
        ),
    };
    left = left.clamp(work_left, (work_right - w).max(work_left));
    top = top.clamp(work_top, (work_bottom - h).max(work_top));
    (left, top)
}
impl StatusStore {
    pub fn new(mode: StatusMode, total: Option<u64>) -> Self {
        Self(Arc::new(Mutex::new(StatusSnapshot::new(mode, total))))
    }
    pub fn snapshot(&self) -> StatusSnapshot {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn finish(&self) {
        self.update(|s| {
            s.finished = true;
            s.finished_at = Some(Instant::now());
        });
    }
    pub fn update(&self, f: impl FnOnce(&mut StatusSnapshot)) {
        f(&mut self.0.lock().unwrap_or_else(|p| p.into_inner()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::StatusPlacement;
    #[test]
    fn placement_is_clamped_and_dpi_scaled() {
        assert_eq!(
            placement_origin(
                StatusPlacement::BottomCenter,
                0,
                0,
                1920,
                1080,
                360,
                120,
                0,
                0,
                96
            ),
            (780, 944)
        );
        assert_eq!(
            placement_origin(
                StatusPlacement::Custom,
                0,
                0,
                1000,
                800,
                360,
                120,
                900,
                900,
                192
            ),
            (280, 560)
        );
    }
    #[test]
    fn store_finish_records_terminal_time() {
        let store = StatusStore::new(StatusMode::Delete, Some(2));
        store.finish();
        assert!(store.snapshot().finished_at.is_some());
    }
}

#[cfg(windows)]
pub mod native {
    #![allow(clashing_extern_declarations)]
    use super::StatusStore;
    use crate::settings::{Language, Settings};
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::thread;
    use std::time::Duration;
    type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;
    type Lparam = isize;
    type Wparam = usize;
    type Lresult = isize;
    const WM_DESTROY: u32 = 2;
    const WM_COMMAND: u32 = 0x111;
    const WM_MOUSEACTIVATE: u32 = 0x21;
    const MA_NOACTIVATE: isize = 3;
    const WM_TIMER: u32 = 0x113;
    const WM_PAINT: u32 = 0x000f;
    const WM_CLOSE: u32 = 0x10;
    const BN_CLICKED: u16 = 0;
    const IDC_STOP: isize = 1001;
    const PBM_SETRANGE32: u32 = 0x0401;
    const PBM_SETPOS: u32 = 0x0402;
    const WS_POPUP: u32 = 0x80000000;
    const WS_CAPTION: u32 = 0x00c00000;
    const WS_SYSMENU: u32 = 0x00080000;
    const WS_VISIBLE: u32 = 0x10000000;
    const WS_CHILD: u32 = 0x40000000;
    const BS_PUSHBUTTON: u32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SM_CXSCREEN: i32 = 0;
    const SM_CYSCREEN: i32 = 1;
    #[repr(C)]
    struct InitCommonControlsEx {
        size: u32,
        classes: u32,
    }
    #[repr(C)]
    struct WndClass {
        style: u32,
        proc: Option<unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult>,
        cls: u32,
        wnd: u32,
        inst: Hinstance,
        icon: Hwnd,
        cursor: Hwnd,
        bg: Hwnd,
        menu: *const u16,
        name: *const u16,
    }
    #[repr(C)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    struct PaintStruct {
        hdc: Hwnd,
        erase: i32,
        rect: Rect,
        restore: i32,
        inc_update: i32,
        reserved: [u8; 32],
    }
    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: Wparam,
        lparam: Lparam,
        time: u32,
        x: i32,
        y: i32,
    }
    static STORE: OnceLock<StatusStore> = OnceLock::new();
    static LANGUAGE: OnceLock<Language> = OnceLock::new();
    static PROGRESS_HWND: OnceLock<usize> = OnceLock::new();
    static CLASS: &[u16] = &[90, 97, 112, 83, 116, 97, 116, 117, 115, 0];
    static BUTTON_CLASS: &[u16] = &[66, 85, 84, 84, 79, 78, 0];
    static PROGRESS_CLASS: &[u16] = &[
        109, 115, 99, 116, 108, 115, 95, 112, 114, 111, 103, 114, 101, 115, 115, 51, 50, 0,
    ];
    static TITLE_EN: &[u16] = &[90, 97, 112, 0];
    static TITLE_RU: &[u16] = &[90, 97, 112, 32, 45, 32, 209, 130, 176, 242, 243, 241, 0];
    static BUTTON_EN: &[u16] = &[83, 116, 111, 112, 0];
    static BUTTON_RU: &[u16] = &[
        208, 161, 209, 130, 208, 190, 208, 176, 209, 130, 209, 140, 0,
    ];
    #[link(name = "comctl32")]
    extern "system" {
        fn InitCommonControlsEx(init: *const InitCommonControlsEx) -> i32;
    }
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn RegisterClassW(class: *const WndClass) -> u16;
        fn GetSystemMetrics(index: i32) -> i32;
        fn CreateWindowExW(
            ex: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: Hwnd,
            inst: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn UpdateWindow(hwnd: Hwnd) -> i32;
        fn SetTimer(hwnd: Hwnd, id: usize, ms: u32, proc: *mut c_void) -> usize;
        fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
        #[link_name = "GetMessageW"]
        fn get_message_status(msg: *mut c_void, hwnd: Hwnd, min: u32, max: u32) -> i32;
        #[link_name = "TranslateMessage"]
        fn translate_message_status(msg: *const c_void) -> i32;
        #[link_name = "DispatchMessageW"]
        fn dispatch_message_status(msg: *const c_void) -> Lresult;
        fn PostQuitMessage(code: i32);
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: Wparam, l: Lparam) -> Lresult;
        fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> Hwnd;
        fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
        fn DrawTextW(hdc: Hwnd, text: *const u16, count: i32, rect: *mut Rect, format: u32) -> i32;
        fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn SendMessageW(hwnd: Hwnd, msg: u32, w: Wparam, l: Lparam) -> Lresult;
    }
    unsafe extern "system" fn proc(hwnd: Hwnd, msg: u32, w: Wparam, l: Lparam) -> Lresult {
        match msg {
            WM_PAINT => {
                let mut ps = PaintStruct {
                    hdc: std::ptr::null_mut(),
                    erase: 0,
                    rect: Rect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    restore: 0,
                    inc_update: 0,
                    reserved: [0; 32],
                };
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Some(store) = STORE.get() {
                    let s = store.snapshot();
                    if let Some(&progress) = PROGRESS_HWND.get() {
                        let hwnd_progress = progress as Hwnd;
                        if let Some(total) = s.total {
                            SendMessageW(hwnd_progress, PBM_SETRANGE32, 0, total as Lparam);
                            SendMessageW(hwnd_progress, PBM_SETPOS, s.processed as Wparam, 0);
                        }
                    }
                    let ru = LANGUAGE.get().is_some_and(|l| *l == Language::Russian);
                    let total = s.total.map_or("?".to_owned(), |n| n.to_string());
                    let bar = s
                        .fraction()
                        .map(|f| {
                            let filled = (f * 24.0).round() as usize;
                            format!(
                                "[{}{}]",
                                "#".repeat(filled.min(24)),
                                "-".repeat(24usize.saturating_sub(filled))
                            )
                        })
                        .unwrap_or_else(|| "[------------------------]".to_owned());
                    let text = if ru {
                        format!(
                            "{} / {}   успешно {}  ошибки {}\\n{}\\n{}",
                            s.processed, total, s.succeeded, s.failed, bar, s.message
                        )
                    } else {
                        format!(
                            "{} / {}   ok {}  errors {}\\n{}\\n{}",
                            s.processed, total, s.succeeded, s.failed, bar, s.message
                        )
                    };
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let mut rect = Rect {
                        left: 16,
                        top: 12,
                        right: 340,
                        bottom: 62,
                    };
                    DrawTextW(hdc, wide.as_ptr(), wide.len() as i32, &mut rect, 0x0000);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            WM_COMMAND
                if (w & 0xffff) == IDC_STOP as usize
                    && ((w >> 16) & 0xffff) == BN_CLICKED as usize =>
            {
                crate::stop::request_stop();
                0
            }
            WM_TIMER => {
                InvalidateRect(hwnd, std::ptr::null(), 1);
                if STORE.get().is_some_and(|s| {
                    s.snapshot()
                        .finished_at
                        .is_some_and(|at| at.elapsed() > Duration::from_secs(3))
                }) {
                    KillTimer(hwnd, 1);
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_CLOSE => {
                ShowWindow(hwnd, 0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }
    pub fn spawn(store: StatusStore, settings: &Settings) -> thread::JoinHandle<()> {
        let _ = STORE.set(store);
        let _ = LANGUAGE.set(settings.language.resolve());
        thread::spawn(|| unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let controls = InitCommonControlsEx {
                size: std::mem::size_of::<InitCommonControlsEx>() as u32,
                classes: 0x0000_0020,
            };
            InitCommonControlsEx(&controls);
            let wc = WndClass {
                style: 0,
                proc: Some(proc),
                cls: 0,
                wnd: 0,
                inst,
                icon: std::ptr::null_mut(),
                cursor: std::ptr::null_mut(),
                bg: std::ptr::null_mut(),
                menu: std::ptr::null(),
                name: CLASS.as_ptr(),
            };
            RegisterClassW(&wc);
            let screen_w = GetSystemMetrics(SM_CXSCREEN);
            let screen_h = GetSystemMetrics(SM_CYSCREEN);
            let window_w = 360;
            let window_h = 120;
            let origin_x = ((screen_w - window_w) / 2).max(0);
            let origin_y = (screen_h - window_h - 48).max(0);
            let hwnd = CreateWindowExW(
                0x08000080,
                CLASS.as_ptr(),
                if LANGUAGE.get().is_some_and(|l| *l == Language::Russian) {
                    TITLE_RU.as_ptr()
                } else {
                    TITLE_EN.as_ptr()
                },
                WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
                origin_x,
                origin_y,
                window_w,
                window_h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                inst,
                std::ptr::null_mut(),
            );
            let progress = CreateWindowExW(
                0,
                PROGRESS_CLASS.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE,
                16,
                68,
                208,
                12,
                hwnd,
                std::ptr::null_mut(),
                inst,
                std::ptr::null_mut(),
            );
            let _ = PROGRESS_HWND.set(progress as usize);
            let _button = CreateWindowExW(
                0,
                BUTTON_CLASS.as_ptr(),
                if LANGUAGE.get().is_some_and(|l| *l == Language::Russian) {
                    BUTTON_RU.as_ptr()
                } else {
                    BUTTON_EN.as_ptr()
                },
                WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON,
                240,
                62,
                90,
                28,
                hwnd,
                IDC_STOP as Hwnd,
                inst,
                std::ptr::null_mut(),
            );
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
            SetTimer(hwnd, 1, 100, std::ptr::null_mut());
            let mut m = Msg {
                hwnd: std::ptr::null_mut(),
                message: 0,
                wparam: 0,
                lparam: 0,
                time: 0,
                x: 0,
                y: 0,
            };
            while get_message_status(
                &mut m as *mut Msg as *mut c_void,
                std::ptr::null_mut(),
                0,
                0,
            ) > 0
            {
                translate_message_status(&m as *const Msg as *const c_void);
                dispatch_message_status(&m as *const Msg as *const c_void);
            }
        })
    }
}
