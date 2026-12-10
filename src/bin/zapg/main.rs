//! `zapg` — GUI confirmation dialog binary.
//!
//! Split into focused modules:
//! * [`app`] — application state, worker thread, batch-session logic
//! * GPUI or legacy rendering adapter

#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
#[cfg(all(windows, feature = "gpui"))]
mod gpui_ui;
mod i18n;
mod taskbar;
#[cfg(not(all(windows, feature = "gpui")))]
mod ui;

use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc;
#[cfg(not(all(windows, feature = "gpui")))]
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[cfg(not(all(windows, feature = "gpui")))]
use eframe::egui;
use zap::{batch, path_utils};

use app::{BatchReceiver, BatchSession, ZapApp};

pub const APP_NAME: &str = "Zap";
pub const MAX_THREADS: usize = zap::parallelism::MAX_WORKERS;
pub const WINDOW_WIDTH: f32 = 460.0;
/// Initial height; the UI then fits the window to its content.
pub const WINDOW_HEIGHT_NORMAL: f32 = 280.0;
pub const WINDOW_HEIGHT_MIN: f32 = 160.0;
pub const WINDOW_HEIGHT_MAX: f32 = 760.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args();

    // Installer / uninstaller hooks: no window, exit code reports success.
    #[cfg(windows)]
    if args.register_menu || args.unregister_menu {
        let result = if args.register_menu {
            zap::context_menu::MenuTargets::beside_current_exe().and_then(|targets| {
                zap::context_menu::apply(&zap::settings::Settings::load(), &targets)
            })
        } else {
            zap::context_menu::unregister()
        };
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    let settings = zap::settings::Settings::load();

    // In batch mode: non-coordinators must exit silently without opening
    // a window. Only the process that wins the lock shows the GUI. The
    // coordinator writes its own paths immediately, then collects the
    // rest from siblings asynchronously so the window appears instantly.
    #[cfg(windows)]
    let com_paths = if args.com_server == Some(zap::shell_verb::VerbKind::Dialog) {
        let paths = zap::shell_verb::serve_once(
            zap::shell_verb::VerbKind::Dialog,
            Duration::from_secs(60),
        )?;
        if paths.is_empty() {
            return Ok(());
        }
        allow_foreground();
        Some(paths)
    } else {
        None
    };
    #[cfg(not(windows))]
    let com_paths: Option<Vec<PathBuf>> = None;

    let (paths, batch_session, batch_rx) = if let Some(paths) = com_paths {
        (paths, None, None)
    } else if args.batch {
        let config = format!(
            "recycle={} shred={} no_journal={} threads={:?} impact={:?}",
            args.recycle, args.shred, args.no_journal, args.threads, args.impact
        );
        match try_become_coordinator(&batch::batch_scope("zapg", &config), &args.paths) {
            CoordinatorOutcome::NotCoordinator => return Ok(()),
            CoordinatorOutcome::Coordinator {
                paths,
                batch_session,
                batch_rx,
            } => (paths, batch_session, Some(batch_rx)),
        }
    } else {
        (args.paths, None, None)
    };

    let mut app = if let Some(rx) = batch_rx {
        ZapApp::new_collecting(paths, args.threads, batch_session, rx)
    } else {
        ZapApp::new(paths, args.threads, None)
    };
    app.apply_settings(settings);
    // Explicit command-line flags override the saved defaults.
    if args.recycle {
        app.recycle = true;
        app.shred = false;
    }
    if args.shred && !args.recycle {
        app.shred = true;
        app.recycle = false;
    }
    if args.no_journal {
        app.no_journal = true;
    }
    if let Some(threads) = args.threads {
        app.threads_enabled = true;
        app.threads_text = threads.to_string();
    }
    if let Some(impact) = args.impact {
        app.impact = impact;
    }
    if args.settings {
        app.open_settings();
    }
    launch_ui(app)
}

#[cfg(all(windows, feature = "gpui"))]
fn launch_ui(app: ZapApp) -> Result<(), Box<dyn std::error::Error>> {
    gpui_ui::run(app);
    Ok(())
}

#[cfg(not(all(windows, feature = "gpui")))]
fn launch_ui(app: ZapApp) -> Result<(), Box<dyn std::error::Error>> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT_NORMAL])
        .with_min_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT_MIN])
        .with_max_inner_size([WINDOW_WIDTH, WINDOW_HEIGHT_MAX])
        .with_resizable(false)
        .with_maximize_button(false);

    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    if let Some(position) = initial_window_position() {
        viewport = viewport.with_position(position);
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_theme(egui::ThemePreference::System);
            ui::configure_style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}

enum CoordinatorOutcome {
    NotCoordinator,
    Coordinator {
        paths: Vec<PathBuf>,
        batch_session: Option<BatchSession>,
        batch_rx: BatchReceiver,
    },
}

/// Fast path for non-coordinators: write own paths, try lock. If we lose
/// the lock race, exit immediately without opening any window. The winner
/// spawns a background thread to collect the rest.
fn try_become_coordinator(scope: &str, own_paths: &[PathBuf]) -> CoordinatorOutcome {
    let paths_dir = batch::batch_paths_dir(scope);
    let lock_file = batch::batch_lock_file(scope);

    batch::cleanup_stale_batch(&paths_dir, &lock_file);

    // Write own paths now — siblings need them even if we win the lock.
    if batch::write_batch_paths(&paths_dir, own_paths).is_err() {
        return CoordinatorOutcome::Coordinator {
            paths: own_paths.to_vec(),
            batch_session: None,
            batch_rx: {
                let (tx, rx) = mpsc::channel();
                let _ = tx.send(Some((own_paths.to_vec(), None)));
                rx
            },
        };
    }

    // Fast lock race — this is the only sync delay (~0ms).
    let mut lock: File = match batch::try_acquire_lock(&lock_file) {
        Ok(l) => l,
        Err(_) => return CoordinatorOutcome::NotCoordinator,
    };

    // We won the lock — spawn the slow batch collection in background
    // so the window opens instantly.
    let (tx, rx) = mpsc::channel();
    let paths_dir_clone = paths_dir.clone();
    let lock_file_clone = lock_file.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        batch::touch_lock(&mut lock);
        batch::wait_for_batch_quiet(
            &paths_dir_clone,
            batch::BATCH_QUIET_POLLS,
            batch::BATCH_MAX_POLLS,
        );
        let mut collected = batch::read_batch_paths(&paths_dir_clone);
        path_utils::dedup_paths(&mut collected);
        let session = BatchSession {
            paths_dir: paths_dir_clone,
            lock_file: lock_file_clone,
            lock: Some(lock),
            last_path_count: collected.len(),
            released: false,
        };
        let _ = tx.send(Some((collected, Some(session))));
    });

    CoordinatorOutcome::Coordinator {
        paths: own_paths.to_vec(),
        batch_session: None,
        batch_rx: rx,
    }
}

#[derive(Default)]
struct GuiArgs {
    batch: bool,
    recycle: bool,
    shred: bool,
    no_journal: bool,
    settings: bool,
    register_menu: bool,
    unregister_menu: bool,
    #[cfg(windows)]
    com_server: Option<zap::shell_verb::VerbKind>,
    threads: Option<usize>,
    impact: Option<zap::parallelism::Impact>,
    paths: Vec<PathBuf>,
}

fn parse_args() -> GuiArgs {
    parse_args_from(std::env::args_os().skip(1))
}

fn parse_args_from(args: impl IntoIterator<Item = std::ffi::OsString>) -> GuiArgs {
    let mut parsed = GuiArgs::default();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--batch") => parsed.batch = true,
            Some("--recycle") => parsed.recycle = true,
            Some("--shred") => parsed.shred = true,
            Some("--no-journal") => parsed.no_journal = true,
            Some("--paths-file") => {
                if let Some(value) = args.next() {
                    if let Ok(loaded) = batch::read_paths_file(std::path::Path::new(&value)) {
                        parsed.paths.extend(loaded);
                    }
                }
            }
            Some("--consume-paths-file") => {
                if let Some(value) = args.next() {
                    if let Ok(loaded) =
                        batch::read_and_remove_paths_file(std::path::Path::new(&value))
                    {
                        parsed.paths.extend(loaded);
                    }
                }
            }
            Some("--settings") => parsed.settings = true,
            Some("--register-menu") => parsed.register_menu = true,
            Some("--unregister-menu") => parsed.unregister_menu = true,
            #[cfg(windows)]
            Some(zap::shell_verb::COM_SERVER_FLAG) => {
                parsed.com_server = args
                    .next()
                    .and_then(|v| v.to_str().and_then(zap::shell_verb::VerbKind::from_arg));
            }
            Some(s)
                if s.eq_ignore_ascii_case("-Embedding") || s.eq_ignore_ascii_case("/Embedding") =>
            {
                continue;
            }
            Some("--impact") => {
                parsed.impact = args
                    .next()
                    .and_then(|v| v.to_str().and_then(zap::parallelism::Impact::parse));
            }
            Some("--threads") | Some("-j") => {
                if let Some(value) = args.next() {
                    parsed.threads = value
                        .to_str()
                        .and_then(|v| v.parse::<usize>().ok())
                        .filter(|v| (1..=MAX_THREADS).contains(v));
                }
            }
            _ => {
                // Never treat an unrecognized flag as a path to delete —
                // a typo in the context-menu registration must not turn
                // into a deletion target shown in the dialog.
                if arg
                    .to_str()
                    .is_some_and(|s| s.len() > 1 && s.starts_with('-'))
                {
                    continue;
                }
                parsed.paths.push(PathBuf::from(arg));
            }
        }
    }
    path_utils::dedup_paths(&mut parsed.paths);
    parsed
}

#[cfg(windows)]
fn allow_foreground() {
    #[link(name = "user32")]
    extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    }
    const ASFW_ANY: u32 = u32::MAX;
    // SAFETY: allows our newly created window to take foreground after COM activation.
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}

#[cfg(all(windows, not(feature = "gpui")))]
fn initial_window_position() -> Option<egui::Pos2> {
    use std::ffi::c_void;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[allow(non_snake_case)]
    struct MonitorInfo {
        cbSize: u32,
        rcMonitor: Rect,
        rcWork: Rect,
        dwFlags: u32,
    }

    type HMonitor = *mut c_void;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;

    extern "system" {
        fn GetCursorPos(lpPoint: *mut Point) -> i32;
        fn MonitorFromPoint(pt: Point, dwFlags: u32) -> HMonitor;
        fn GetMonitorInfoW(hMonitor: HMonitor, lpmi: *mut MonitorInfo) -> i32;
    }

    let mut cursor = Point { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return None;
    }
    let monitor = unsafe { MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }

    let mut info = MonitorInfo {
        cbSize: std::mem::size_of::<MonitorInfo>() as u32,
        rcMonitor: Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }

    let work = info.rcWork;
    let x = work.left + ((work.right - work.left) - WINDOW_WIDTH as i32) / 2;
    let y = work.top + ((work.bottom - work.top) - WINDOW_HEIGHT_NORMAL as i32) / 2;
    Some(egui::pos2(x.max(work.left) as f32, y.max(work.top) as f32))
}

#[cfg(not(windows))]
fn initial_window_position() -> Option<egui::Pos2> {
    None
}

#[cfg(not(all(windows, feature = "gpui")))]
fn load_app_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../../../assets/branding/zap.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (w, h) = (img.width(), img.height());
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn parse_args_supports_no_journal_without_treating_it_as_a_path() {
        let args = parse_args_from([
            OsString::from("--no-journal"),
            OsString::from("--recycle"),
            OsString::from("target.txt"),
        ]);

        assert!(args.no_journal);
        assert!(args.recycle);
        assert_eq!(args.paths, vec![PathBuf::from("target.txt")]);
    }

    #[test]
    fn parse_args_supports_consume_paths_file() {
        let dir = std::env::temp_dir().join(format!("zapg-cli-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths_file = dir.join("dialog.paths");
        let sample = vec![
            PathBuf::from(r"C:\tmp\first.txt"),
            PathBuf::from(r"C:\tmp\second.txt"),
            PathBuf::from(r"C:\tmp\first.txt"),
        ];
        batch::write_paths_file(&paths_file, &sample).unwrap();

        let args = parse_args_from([
            OsString::from("--consume-paths-file"),
            paths_file.as_os_str().to_os_string(),
        ]);

        assert_eq!(
            args.paths,
            vec![
                PathBuf::from(r"C:\tmp\first.txt"),
                PathBuf::from(r"C:\tmp\second.txt"),
            ]
        );
        assert!(!paths_file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
