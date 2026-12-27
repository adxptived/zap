//! `zapg` — GUI confirmation dialog binary.
//!
//! Split into focused modules:
//! * [`app`] — application state, worker thread, batch-session logic
//! * GPUI as the single Windows UI. Non-Windows builds expose controller
//!   tests, not a second implementation of the program.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

mod app;
#[cfg(all(test, not(windows)))]
#[path = "gpui_ui/controls.rs"]
mod gpui_controls_test;
#[cfg(all(test, not(windows)))]
#[path = "gpui_ui/hud.rs"]
mod gpui_hud_tests;
#[cfg(windows)]
mod gpui_ui;
mod i18n;
mod retry_handoff;
mod taskbar;
#[cfg(windows)]
use app::ZapApp;
use app::{BatchReceiver, BatchSession};
use std::{fs::File, path::PathBuf, sync::mpsc, thread, time::Duration};
use zap::{batch, path_utils};

pub const MAX_THREADS: usize = zap::parallelism::MAX_WORKERS;

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("Zap requires the GPUI Windows build. Use zap --help for the command line.");
    std::process::ExitCode::FAILURE
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use zap::failure_report::{diagnostics, Notice};
    std::panic::set_hook(Box::new(|_| {
        diagnostics("zapg-panic", 0);
    }));
    // A failed graphics backend must not spawn another viewer recursively.
    let argv = batch::checked_arguments(std::env::args_os().skip(1));
    let headless = std::env::var_os("ZAP_HEADLESS").is_some();
    let fail = |event: &'static str| {
        diagnostics(event, 0);
        std::process::ExitCode::FAILURE
    };
    let routed = argv.and_then(|args| ipc_route(&args).map(|route| (args, route)));
    // The worker sends resolved settings. Skip roaming AppData for the HUD.
    let settings = if matches!(routed, Ok((_, Some(Ipc::Status)))) {
        zap::settings::Settings::default()
    } else {
        zap::settings::Settings::load()
    };
    let language = settings.language.resolve();
    let ru = language == zap::settings::Language::Russian;
    let problem = |message: &str, hint: &str| Notice {
        title: if ru {
            "Zap: операция не запущена"
        } else {
            "Zap: operation not started"
        }
        .to_owned(),
        message: message.to_owned(),
        hint: hint.to_owned(),
    };
    let invalid = || {
        problem(
            if ru {
                "Некорректные параметры или недоступный список целей."
            } else {
                "Invalid parameters or an unreadable selection."
            },
            if ru {
                "Проверьте параметры и выберите объекты заново. Лимит списка: 65 536 путей и 32 МиБ."
            } else {
                "Check options and select the items again. List limit: 65,536 paths and 32 MiB."
            },
        )
    };
    let show = |notice: Notice, ack: bool| {
        if headless {
            fail("notice_unavailable")
        } else if gpui_ui::notice::launch(notice, language, ack) {
            std::process::ExitCode::SUCCESS
        } else {
            fail("gui_unavailable")
        }
    };
    let Ok((argv, route)) = routed else {
        let _ = show(invalid(), false);
        return fail("gui_invalid");
    };
    match route {
        Some(_) if headless => return fail("viewer_unavailable"),
        Some(Ipc::Status) => {
            return if gpui_ui::hud::launch().is_ok() {
                std::process::ExitCode::SUCCESS
            } else {
                fail("hud_failed")
            }
        }
        Some(Ipc::Notice) => {
            return match Notice::read_from(std::io::stdin().lock()) {
                Ok(n) => show(n, true),
                Err(_) => fail("notice_invalid"),
            }
        }
        Some(Ipc::Report | Ipc::Elevated) => {
            let elevated = route == Some(Ipc::Elevated);
            let Ok(report) = (if elevated {
                retry_handoff::decode(argv[0].to_str().unwrap_or_default())
            } else {
                zap::failure_report::FailureReport::read_from(std::io::stdin().lock())
            }) else {
                return fail("report_invalid");
            };
            let mut app = ZapApp::new(Vec::new(), None, None);
            app.apply_settings(settings);
            app.receive_report(report);
            if elevated {
                app.report_ack_pending = false;
            }
            return if gpui_ui::run(app) {
                std::process::ExitCode::SUCCESS
            } else {
                fail("gui_unavailable")
            };
        }
        None => {}
    }
    let args = parse_args_from(argv);
    if args.invalid {
        let _ = show(invalid(), false);
        return fail("gui_invalid");
    }
    if args.register_menu || args.unregister_menu {
        let result = if args.register_menu {
            zap::context_menu::MenuTargets::beside_current_exe()
                .and_then(|targets| zap::context_menu::apply(&settings, &targets))
        } else {
            zap::context_menu::unregister()
        };
        if result.is_err() {
            // A window here would leave a silent setup waiting forever.
            if args.quiet {
                return fail("startup_failed");
            }
            let _ = show(
                problem(
                    if ru {
                        "Не удалось изменить меню Проводника."
                    } else {
                        "Could not change the Explorer menu."
                    },
                    if ru {
                        "Проверьте установку Zap и повторите в настройках."
                    } else {
                        "Check the installation and try again in Settings."
                    },
                ),
                false,
            );
            return fail("startup_failed");
        }
        return std::process::ExitCode::SUCCESS;
    }
    if headless {
        return fail("viewer_unavailable");
    }
    match prepare_app(args, settings) {
        Ok(Some(app)) => {
            if gpui_ui::run(app) {
                std::process::ExitCode::SUCCESS
            } else {
                fail("gui_unavailable")
            }
        }
        Ok(None) => std::process::ExitCode::SUCCESS,
        Err(_) => {
            let _ = show(Notice::selection_error(language), false);
            fail("selection_rejected")
        }
    }
}

#[cfg(windows)]
fn prepare_app(
    args: GuiArgs,
    settings: zap::settings::Settings,
) -> Result<Option<ZapApp>, Box<dyn std::error::Error>> {
    // In batch mode: non-coordinators must exit silently without opening
    // a window. Only the process that wins the lock shows the GUI. The
    // coordinator writes its own paths immediately, then collects the
    // rest from siblings asynchronously so the window appears instantly.
    let com_paths = if args.com_server == Some(zap::shell_verb::VerbKind::Dialog) {
        let paths = zap::shell_verb::serve_once(
            zap::shell_verb::VerbKind::Dialog,
            Duration::from_secs(60),
        )?;
        if paths.is_empty() {
            return Err("Explorer sent no selection".into());
        }
        batch::validate_input(&paths)?;
        allow_foreground();
        Some(paths)
    } else {
        None
    };

    let (paths, batch_session, batch_rx) = if let Some(paths) = com_paths {
        (paths, None, None)
    } else if args.batch {
        let config = format!(
            "preview={} delete={} recycle={} shred={} contents_only={} no_journal={} threads={:?} impact={:?}",
            args.dry_run,
            args.delete,
            args.recycle,
            args.shred,
            args.contents_only,
            args.no_journal,
            args.threads,
            args.impact
        );
        match try_become_coordinator(&batch::batch_scope("zapg", &config), &args.paths) {
            CoordinatorOutcome::NotCoordinator => return Ok(None),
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
    app.manifest = args.manifest;
    app.dry_run = args.dry_run;
    app.preview_locked = args.dry_run;
    // Explicit command-line flags override the saved defaults.
    if args.delete {
        app.recycle = false;
        app.shred = false;
    }
    if args.recycle {
        app.recycle = true;
        app.shred = false;
    }
    if args.shred && !args.recycle {
        app.shred = true;
        app.recycle = false;
    }
    if args.contents_only {
        app.contents_only = true;
        if app.recycle {
            app.recycle = false;
        }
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
    if args.sweep {
        let root = app
            .items
            .first()
            .map(|item| item.path.clone())
            .and_then(|p| std::path::absolute(&p).ok().or(Some(p)))
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
        app.clear_items();
        app.start_sweep_scan(root);
    } else if args.settings {
        app.open_settings();
    }
    Ok(Some(app))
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

    // Write own paths now — siblings need them even if we win the lock.
    let rejected = || {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(None);
        CoordinatorOutcome::Coordinator {
            paths: Vec::new(),
            batch_session: None,
            batch_rx: rx,
        }
    };
    let Ok(own_paths) = own_paths
        .iter()
        .map(std::path::absolute)
        .collect::<std::io::Result<Vec<_>>>()
    else {
        return rejected();
    };
    let mut lock: File = match batch::publish_group(&paths_dir, &lock_file, &own_paths) {
        Ok(Some(lock)) => lock,
        Ok(None) => return CoordinatorOutcome::NotCoordinator,
        Err(_) => return rejected(),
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
        let Ok(mut collected) = batch::try_read_batch_paths(&paths_dir_clone) else {
            let _ = batch::try_release_and_collect(&paths_dir_clone, &lock_file_clone, Some(lock));
            let _ = tx.send(None);
            return;
        };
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
        paths: own_paths,
        batch_session: None,
        batch_rx: rx,
    }
}

#[derive(Default)]
struct GuiArgs {
    invalid: bool,
    batch: bool,
    manifest: Option<(PathBuf, Vec<PathBuf>)>,
    dry_run: bool,
    recycle: bool,
    delete: bool,
    shred: bool,
    contents_only: bool,
    sweep: bool,
    no_journal: bool,
    settings: bool,
    register_menu: bool,
    unregister_menu: bool,
    /// Registration from setup: report failure by exit code only.
    quiet: bool,
    #[cfg(windows)]
    com_server: Option<zap::shell_verb::VerbKind>,
    threads: Option<usize>,
    impact: Option<zap::parallelism::Impact>,
    paths: Vec<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ipc {
    Notice,
    Report,
    Elevated,
    Status,
}
/// IPC modes take exactly one argument, before registration or any handoff.
fn ipc_route(argv: &[std::ffi::OsString]) -> std::io::Result<Option<Ipc>> {
    for a in argv.iter().take_while(|s| *s != "--") {
        let route = match a.to_str() {
            Some("--notice") => Ipc::Notice,
            Some("--failure-report") => Ipc::Report,
            Some(s) if s.starts_with(retry_handoff::PREFIX) => Ipc::Elevated,
            Some("--status-window") => Ipc::Status,
            _ => continue,
        };
        if argv.len() != 1 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "an IPC mode must be used alone",
            ));
        }
        return Ok(Some(route));
    }
    Ok(None)
}

fn parse_args_from(args: impl IntoIterator<Item = std::ffi::OsString>) -> GuiArgs {
    let mut parsed = GuiArgs::default();
    let mut handoff = None;
    let Ok(args) = batch::checked_arguments(args) else {
        parsed.invalid = true;
        return parsed;
    };
    let count = args.len();
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") => {
                #[cfg(windows)]
                {
                    parsed.invalid |= parsed.com_server.is_some();
                }
                parsed.paths.extend(args.map(PathBuf::from));
                break;
            }
            Some("--batch") => parsed.batch = true,
            Some("--dry-run") => parsed.dry_run = true,
            Some("--recycle") => parsed.recycle = true,
            Some("--delete") => parsed.delete = true,
            Some("--shred") => parsed.shred = true,
            Some("--contents-only") => parsed.contents_only = true,
            Some("--sweep") => parsed.sweep = true,
            Some("--no-journal") => parsed.no_journal = true,
            Some("--paths-file" | "--consume-paths-file") => {
                let consume = arg == "--consume-paths-file";
                let Some(path) = args.next() else {
                    parsed.invalid = true;
                    break;
                };
                if path.is_empty() || handoff.is_some() {
                    parsed.invalid = true;
                    break;
                }
                handoff = Some((PathBuf::from(path), consume));
            }
            Some("--settings") => parsed.settings = true,
            Some("--register-menu") => parsed.register_menu = true,
            Some("--unregister-menu") => parsed.unregister_menu = true,
            Some("--quiet") => parsed.quiet = true,
            #[cfg(windows)]
            Some(zap::shell_verb::COM_SERVER_FLAG) => {
                parsed.invalid |= parsed.com_server.is_some();
                parsed.com_server = args
                    .next()
                    .and_then(|v| v.to_str().and_then(zap::shell_verb::VerbKind::from_arg));
                parsed.invalid |= parsed.com_server != Some(zap::shell_verb::VerbKind::Dialog);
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
                parsed.invalid |= parsed.impact.is_none();
            }
            Some("--threads") | Some("-j") => {
                parsed.threads = None;
                if let Some(value) = args.next() {
                    parsed.threads = value
                        .to_str()
                        .and_then(|v| v.parse::<usize>().ok())
                        .filter(|v| (1..=MAX_THREADS).contains(v));
                }
                parsed.invalid |= parsed.threads.is_none();
            }
            _ => {
                // Never treat an unrecognized flag as a path to delete —
                // a typo in the context-menu registration must not turn
                // into a deletion target shown in the dialog.
                if arg
                    .to_str()
                    .is_some_and(|s| s.len() > 1 && s.starts_with('-'))
                {
                    parsed.invalid = true;
                    continue;
                }
                parsed.paths.push(PathBuf::from(arg));
            }
        }
    }
    parsed.invalid |= (parsed.recycle && parsed.shred)
        || (parsed.delete && (parsed.recycle || parsed.shred))
        || (parsed.contents_only && parsed.recycle);
    let registration = parsed.register_menu || parsed.unregister_menu;
    parsed.invalid |= registration && count != 1 + usize::from(parsed.quiet);
    parsed.invalid |= parsed.quiet && !registration;
    #[cfg(windows)]
    {
        parsed.invalid |= parsed.com_server.is_some()
            && (!parsed.paths.is_empty()
                || handoff.is_some()
                || parsed.batch
                || parsed.settings
                || parsed.dry_run
                || parsed.delete
                || parsed.shred
                || parsed.recycle
                || parsed.contents_only
                || parsed.no_journal
                || parsed.threads.is_some()
                || parsed.impact.is_some());
    }
    parsed.invalid |= batch::validate_input(&parsed.paths).is_err();
    if !parsed.invalid {
        if let Some((path, consume)) = handoff {
            match batch::read_paths_file(&path) {
                Ok(files)
                    if !files.is_empty()
                        && batch::validate_combined(&parsed.paths, &files).is_ok() =>
                {
                    if consume && !parsed.dry_run {
                        parsed.manifest = Some((path, files.clone()));
                    }
                    parsed.paths.extend(files);
                }
                _ => parsed.invalid = true,
            }
        }
    }
    if parsed.invalid {
        parsed.paths.clear();
    } else {
        path_utils::dedup_paths(&mut parsed.paths);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn worker_report_is_exclusive_and_respects_literal_names() {
        assert_eq!(
            ipc_route(&["--failure-report".into()]).unwrap(),
            Some(Ipc::Report)
        );
        for conflicting in [
            "--register-menu",
            "--dry-run",
            "--consume-paths-file",
            "target.txt",
        ] {
            assert!(ipc_route(&[conflicting.into(), "--failure-report".into()]).is_err());
        }
        let literals = ["--", "--failure-report", "--register-menu"].map(OsString::from);
        assert_eq!(ipc_route(&literals).unwrap(), None);
        let parsed = parse_args_from(literals);
        assert!(!parsed.register_menu);
        assert_eq!(parsed.paths.len(), 2);
    }
    #[test]
    fn gui_parser_accepts_exact_budget_and_rejects_overflow_without_consuming() {
        let dir = std::env::temp_dir().join(format!("zap-gui-budget-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let list = dir.join("owned.paths");
        let roots: Vec<_> = (0..batch::MAX_INPUT_PATHS)
            .map(|i| PathBuf::from(format!("item-{i}")))
            .collect();
        batch::write_paths_file(&list, &roots).unwrap();
        for repeated in [true, false] {
            let parsed = parse_args_from([
                OsString::from("--consume-paths-file"),
                list.clone().into_os_string(),
                OsString::from(if repeated { "item-1" } else { "extra" }),
            ]);
            assert!(parsed.invalid && parsed.paths.is_empty() && list.exists());
        }
        let parsed = parse_args_from([
            OsString::from("--consume-paths-file"),
            list.clone().into_os_string(),
        ]);
        assert!(!parsed.invalid && list.exists() && parsed.manifest.is_some());
        let preview = parse_args_from([
            "--dry-run".into(),
            "--consume-paths-file".into(),
            list.clone().into_os_string(),
        ]);
        assert!(!preview.invalid && preview.manifest.is_none() && list.exists());
        std::fs::remove_file(&list).unwrap();
        assert_eq!(parsed.paths.len(), batch::MAX_INPUT_PATHS);
        std::fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn gui_parser_rejects_ambiguous_operands_before_consuming_a_list() {
        let dir = std::env::temp_dir().join(format!("zap-gui-parse-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let list = dir.join("owned.paths");
        batch::write_paths_file(&list, &[dir.join("sample")]).unwrap();
        for flags in [
            vec!["--register-menu"],
            vec!["--unregister-menu"],
            vec!["--threads", "65"],
            vec!["--unknown"],
            vec!["--recycle", "--shred"],
            vec!["--impact", "invalid"],
        ] {
            let parsed = parse_args_from(
                [
                    OsString::from("--consume-paths-file"),
                    list.clone().into_os_string(),
                ]
                .into_iter()
                .chain(flags.into_iter().map(OsString::from)),
            );
            assert!(parsed.invalid && parsed.paths.is_empty() && list.exists());
        }
        assert!(parse_args_from([OsString::from("--paths-file")]).invalid);
        assert!(parse_args_from([OsString::from("--threads")]).invalid);
        std::fs::remove_file(list).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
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
    fn preview_mode_is_not_silently_ignored() {
        let args = parse_args_from(["--dry-run", "--batch", "report.txt"].map(OsString::from));
        assert!(args.dry_run && args.batch);
        assert_eq!(args.paths, vec![PathBuf::from("report.txt")]);
    }

    #[test]
    fn parse_args_supports_consume_paths_file() {
        let dir = std::env::temp_dir().join(format!("zapg-cli-paths-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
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
        assert!(paths_file.exists() && args.manifest.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_args_supports_contents_only_and_rejects_recycle_conflict() {
        let ok = parse_args_from(["--contents-only", r"C:\tmp\folder"].map(OsString::from));
        assert!(!ok.invalid);
        assert!(ok.contents_only);
        assert_eq!(ok.paths, vec![PathBuf::from(r"C:\tmp\folder")]);

        let conflict =
            parse_args_from(["--contents-only", "--recycle", r"C:\tmp\folder"].map(OsString::from));
        assert!(conflict.invalid);
    }
}

#[cfg(all(test, windows))]
#[test]
fn com_dialog_never_accepts_operation_overrides() {
    use std::ffi::OsString;
    for flag in [
        "--dry-run",
        "--shred",
        "--recycle",
        "--delete",
        "--contents-only",
        "--no-journal",
        "--batch",
        "--settings",
    ] {
        let args = [zap::shell_verb::COM_SERVER_FLAG, "dialog", flag].map(OsString::from);
        assert!(parse_args_from(args).invalid);
    }
}
