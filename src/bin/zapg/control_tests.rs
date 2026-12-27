//! End-to-end controller checks for the GPUI routes. No display, registry,
//! shell registration, UAC, or user-supplied path is involved in these tests.
use super::*;
use std::fs;
struct Workspace(PathBuf);
impl Workspace {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("zap-gpui-check-{name}-{}", std::process::id()));
        fs::create_dir(&path).expect("must own a fresh directory");
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        assert_eq!(path.parent(), Some(self.0.as_path()));
        fs::write(&path, b"fixture").unwrap();
        path
    }
    fn app(&self) -> ZapApp {
        let mut app = ZapApp::new(Vec::new(), None, None);
        app.apply_settings(Settings {
            auto_close: false,
            journal: false,
            language: Language::Russian,
            ..Default::default()
        });
        app.test_settings_path = Some(self.0.join("settings.ini"));
        app
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        // Fixtures are flat. Do not recurse into an unexpected directory or link.
        if let Ok(entries) = fs::read_dir(&self.0) {
            for f in entries.flatten() {
                if f.file_type().is_ok_and(|kind| kind.is_file()) {
                    let _ = fs::remove_file(f.path());
                }
            }
        }
        let _ = fs::remove_dir(&self.0);
    }
}
fn await_review(app: &mut ZapApp) {
    let start = Instant::now();
    while app.checking_retry() || app.is_running() {
        assert!(start.elapsed() < Duration::from_secs(8));
        app.poll_events();
        thread::sleep(Duration::from_millis(4));
    }
}
fn await_completion(app: &mut ZapApp) {
    let t = Instant::now();
    while app.is_running() && t.elapsed() < Duration::from_secs(8) {
        app.poll_events();
        thread::sleep(Duration::from_millis(4));
    }
    assert!(
        app.finished.is_some() && !app.is_running(),
        "worker did not complete"
    );
}
fn imported(method: Method, eligible: &[PathBuf], skipped: &[PathBuf]) -> FailureReport {
    let mut ids = RetryIdentities::default();
    ids.capture(eligible);
    let failures = eligible
        .iter()
        .map(|p| (p.clone(), "File in use (os error 32)".to_owned()))
        .chain(
            skipped
                .iter()
                .map(|p| (p.clone(), "some entries inside directory failed".into())),
        )
        .collect();
    let mut r = FailureReport::new(method, 41, 0, failures).with_identities(ids);
    r.no_journal = true;
    r.threads = Some(2);
    r.impact = zap::parallelism::Impact::Low;
    let mut pipe = Vec::new();
    r.write_to(&mut pipe).unwrap();
    FailureReport::read_from(&pipe[..]).unwrap()
}
#[test]
fn worker_report_41_of_77_is_read_only_until_an_unchanged_subset_is_approved() {
    let w = Workspace::new("77-roots");
    let roots = (0..35)
        .map(|n| w.file(&format!("Сеанс-{n:02}.tmp")))
        .collect::<Vec<_>>();
    let folder = w.0.join("parent");
    std::fs::create_dir(&folder).unwrap();
    let keep = w.file("not-selected");
    let mut app = w.app();
    let r = imported(Method::Delete, &roots, std::slice::from_ref(&folder));
    assert_eq!(
        (r.total, r.succeeded, r.entries.len(), r.retry_candidates()),
        (77, 41, 36, 35)
    );
    let text = r.text(app.lang);
    assert!(text.contains("Сеанс-34.tmp"));
    app.receive_report(r);
    app.acknowledge_report();
    app.open_settings();
    app.add_dropped_paths(vec![keep.clone()]);
    app.start();
    assert!(
        app.screen == Screen::Main && app.items.is_empty() && !app.is_running() && !app.can_start()
    );
    assert!(app.review_report_failures());
    await_review(&mut app);
    assert!(app.report_locked() && app.items.len() == 35 && app.started_at.is_none());
    assert_eq!(app.parsed_threads(), Some(2));
    assert_eq!(app.impact, zap::parallelism::Impact::Low);
    assert!(app.no_journal && !app.recycle && !app.shred && !app.dry_run);
    app.add_dropped_paths(vec![keep.clone()]);
    assert_eq!(app.items.len(), 35);
    // A review may narrow the list, never expand it. Use one explicit root.
    while app.items.len() > 1 {
        app.remove_item(app.items.len() - 1);
    }
    assert!(roots.iter().all(|p| p.is_file()));
    app.start();
    await_completion(&mut app);
    assert_eq!(app.status_counts().done, 1);
    assert!(
        !roots[0].exists()
            && roots.iter().skip(1).all(|p| p.is_file())
            && keep.is_file()
            && folder.is_dir()
    );
    fs::remove_dir(folder).unwrap();
}
#[test]
fn all_33_uncertain_targets_remain_read_only() {
    let w = Workspace::new("33-roots");
    let mut app = w.app();
    let failures = (1..=33)
        .map(|n| {
            (
                w.file(&format!("test-{n}.tmp")),
                "File locked (os error 33)".into(),
            )
        })
        .collect();
    let report = FailureReport::new(Method::Delete, 0, 0, failures);
    assert_eq!(report.entries.len(), 33);
    app.receive_report(report);
    assert!(!app.review_report_failures() && app.report_status.is_some());
    app.start();
    assert!(
        !app.is_running()
            && app
                .failure_report
                .as_ref()
                .unwrap()
                .entries
                .iter()
                .all(|f| f.path.exists())
    );
    app.dismiss_report();
    assert!(app.items.is_empty() && app.failure_report.is_none());
}
#[test]
fn review_revalidates_replacement_and_method_change_before_launch() {
    let w = Workspace::new("revalidate");
    for (idx, method) in [Method::Delete, Method::Recycle, Method::Shred]
        .into_iter()
        .enumerate()
    {
        let path = w.file(&format!("test-{idx}"));
        let mut app = w.app();
        app.receive_report(imported(method, std::slice::from_ref(&path), &[]));
        assert!(app.review_report_failures());
        await_review(&mut app);
        assert_eq!(
            (app.recycle, app.shred),
            (method == Method::Recycle, method == Method::Shred)
        );
        app.recycle = false;
        app.shred = false;
        if method == Method::Delete {
            fs::rename(&path, w.0.join("old-object")).unwrap();
            fs::write(&path, b"new object, never selected").unwrap();
        }
        app.start();
        await_review(&mut app);
        assert!(
            app.failure_report.is_some()
                && !app.is_running()
                && app.report_status.is_some()
                && path.is_file()
        );
    }
}
#[test]
fn retry_skips_every_cancellation_spelling_and_unverifiable_file() {
    let w = Workspace::new("eligible");
    let mut app = w.app();
    for (i, err) in [
        "cancelled by user",
        "deletion cancelled",
        "shred cancelled",
        "failure: cancelled by user.txt",
    ]
    .into_iter()
    .enumerate()
    {
        app.items.push(DeleteItem {
            path: w.file(&format!("f{i}")),
            state: ItemState::Failed(err.to_string()),
            progress: None,
            started: false,
        });
    }
    app.finished = Some(Duration::from_millis(20));
    assert_eq!(app.failed_paths(), vec![w.0.join("f3")]);
    assert!(!app.retry_failed_in_place() && app.finished.is_some() && !app.is_running());
    app.observed_failures = Some(imported(Method::Delete, &app.failed_paths(), &[]));
    app.no_journal = true;
    assert!(app.retry_failed_in_place());
    await_review(&mut app);
    assert!(app.report_locked() && app.items.len() == 1 && app.items[0].path == w.0.join("f3"));
    assert!(!app.is_running() && app.started_at.is_none());
}
#[test]
fn missing_worker_callbacks_do_not_silently_close_partial_results() {
    let w = Workspace::new("missing");
    let mut app = w.app();
    app.settings.auto_close = true;
    app.add_dropped_paths(vec![w.file("a"), w.file("b")]);
    let (tx, rx) = mpsc::channel();
    app.receiver = Some(rx);
    tx.send(WorkerEvent::Done(0, Ok(()))).unwrap();
    tx.send(WorkerEvent::Finished(Duration::from_secs(1)))
        .unwrap();
    app.poll_events();
    let counts = app.status_counts();
    assert_eq!((counts.done, counts.failed), (1, 1));
    assert!(!should_auto_close(&app, &counts));
    assert!(!should_auto_close(
        &app,
        &StatusCounts {
            done: 1,
            pending: 1,
            ..Default::default()
        }
    ));
}
#[test]
fn preview_worker_dedup_preview_return_and_protected_gate() {
    let w = Workspace::new("preview");
    let path = w.file("name with spaces.txt");
    let mut app = w.app();
    app.add_dropped_paths(vec![path.clone(), path.clone()]);
    assert_eq!(app.items.len(), 1);
    app.has_dangerous_paths = true;
    assert!(!app.can_start());
    app.preview_locked = true;
    app.dry_run = true;
    assert!(app.can_start());
    app.start();
    await_completion(&mut app);
    assert_eq!(app.preview_total.files, 1);
    assert_eq!(app.preview_total.bytes, 7);
    app.review_preview();
    assert!(app.started_at.is_none() && app.preview_locked && app.dry_run);
    app.dry_run = false;
    assert!(!app.can_start() && path.is_file());
}
#[test]
fn settings_persist_in_private_profile_and_failed_save_keeps_the_queue() {
    use zap::settings::{MenuLayout, StatusPlacement};
    let w = Workspace::new("settings");
    let mut app = w.app();
    let path = w.file("selected");
    app.add_dropped_paths(vec![path.clone()]);
    app.open_settings();
    app.settings_draft.language = Language::English;
    app.settings_draft.default_mode = DefaultMode::Shred;
    app.settings_draft.menu.shift_only = true;
    app.settings_draft.menu.layout = MenuLayout::Flat;
    app.settings_draft.status.placement = StatusPlacement::Custom;
    app.settings_draft.status.x = 18;
    app.settings_draft.status.y = 34;
    app.save_settings_immediate(true);
    assert!(app.settings_status.as_ref().is_some_and(|s| !s.1));
    let loaded = Settings::parse(&fs::read_to_string(w.0.join("settings.ini")).unwrap());
    assert_eq!(loaded, app.settings);
    assert!(!app.shred && path.is_file());
    app.settings_draft.journal = true;
    app.test_settings_path = Some(path.join("impossible.ini"));
    app.save_settings_immediate(false);
    assert!(app.settings_status.as_ref().is_some_and(|s| s.1));
    assert!(!app.settings.journal && app.settings_draft.journal && path.is_file());
}

#[test]
fn elevated_report_is_inert_and_stale_review_cannot_repopulate_queue() {
    let w = Workspace::new("elevated");
    let path = w.file("имя with spaces");
    let report = imported(Method::Shred, std::slice::from_ref(&path), &[]);
    let arg = crate::retry_handoff::encode(&report).unwrap();
    let decoded = crate::retry_handoff::decode(&arg).unwrap();
    assert_eq!(decoded, report);
    assert!(crate::retry_handoff::decode(&(arg + "00")).is_err());
    let mut app = w.app();
    app.receive_report(decoded);
    app.start();
    assert!(!app.is_running() && app.items.is_empty());
    assert!(app.review_report_failures());
    app.dismiss_report();
    app.poll_events();
    assert!(!app.checking_retry() && app.items.is_empty() && path.is_file());
}

#[test]
fn overlap_rejection_keeps_preview_editable_and_manifest_intact() {
    let w = Workspace::new("overlap");
    let file = w.file("target");
    let list = w.0.join("manifest");
    let paths = vec![w.0.clone(), file.clone()];
    batch::write_paths_file(&list, &paths).unwrap();
    let mut app = w.app();
    app.manifest = Some((list.clone(), paths.clone()));
    app.dry_run = true;
    app.add_dropped_paths(paths);
    app.start();
    assert!(!app.is_running() && app.report_status.is_some() && app.selection_error.is_none());
    app.remove_item(0);
    app.start();
    await_completion(&mut app);
    assert!(list.exists() && file.is_file());
}

#[test]
fn menu_failure_restores_saved_settings_and_retains_retry_draft() {
    let w = Workspace::new("rollback");
    let mut app = w.app();
    let before = app.settings.clone();
    app.open_settings();
    app.settings_draft.menu.shift_only = !before.menu.shift_only;
    let path = w.0.join("settings.ini");
    app.settings_draft.save_to(&path).unwrap();
    app.finish_settings_save(
        app.settings_draft.clone(),
        Err(io::Error::other("simulated menu error")),
    );
    assert!(app
        .settings_status
        .as_ref()
        .is_some_and(|(_, error)| *error));
    assert_eq!(before, Settings::parse(&fs::read_to_string(path).unwrap()));
    assert_eq!(before, app.settings);
    assert_ne!(before, app.settings_draft);
}
#[test]
fn changed_manifest_blocks_confirmed_operation() {
    let w = Workspace::new("changed-manifest");
    let file = w.file("target");
    let other = w.file("other");
    let list = w.0.join("manifest");
    batch::write_paths_file(&list, std::slice::from_ref(&other)).unwrap();
    let mut app = w.app();
    app.add_dropped_paths(vec![file.clone()]);
    app.manifest = Some((list.clone(), vec![file.clone()]));
    app.start();
    assert!(!app.is_running() && app.selection_error.is_some());
    assert!(file.is_file() && other.is_file() && list.exists());
}

#[test]
fn missing_drive_or_unreachable_path_surfaces_failure_not_done() {
    let w = Workspace::new("unreachable");
    let mut targets = vec![w.0.join("missing-parent").join("target.txt")];
    #[cfg(windows)]
    if let Some(letter) = ('D'..='Z')
        .rev()
        .find(|l| !std::path::Path::new(&format!("{l}:\\")).exists())
    {
        targets.push(PathBuf::from(format!("{letter}:\\zap-missing\\target.txt")));
    }

    for target in targets {
        let mut app = w.app();
        app.settings.auto_close = true;
        app.add_dropped_paths(vec![target]);
        app.start();
        await_completion(&mut app);

        let counts = app.status_counts();
        assert_eq!(
            (counts.done, counts.failed),
            (0, 1),
            "unreachable path must fail rather than report Done"
        );
        assert!(matches!(app.items[0].state, ItemState::Failed(_)));
        assert!(app.observed_failures.is_some());
        assert!(!should_auto_close(&app, &counts));
    }
}
