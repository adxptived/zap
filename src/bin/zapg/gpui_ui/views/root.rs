use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, svg, ClipboardItem, Context, ExternalPaths, FocusHandle, Focusable,
    ScrollHandle, Window,
};
use zap::{parallelism, settings::Language, stop};

use crate::app::{should_auto_close, Screen, ZapApp};
use crate::gpui_ui::actions::*;
use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::controls::report_rows::ReportRows;
use crate::gpui_ui::controls::{full_path_display, Mode, Review};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::window::render_titlebar;
use crate::i18n::pick;
use zap::failure_report::Reason;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FolderPurpose {
    Map,
    Tree,
    Projects,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExtraScreen {
    Journal,
    Sweep,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AppScreen {
    WorkerReport,
    Idle,
    Queue,
    Processing,
    Done,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenSelect {
    Failure,
    Language,
    DefaultMode,
    Placement,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckState {
    Idle,
    Checking,
    UpToDate { current: String, latest: String },
    Available { latest: String, url: String },
    Failed(String),
}

fn parse_semver(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn extract_release_tag_from_headers(headers: &str) -> Option<(String, String)> {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("location") {
            continue;
        }
        let url = value.trim();
        if let Some((_, tag)) = url.rsplit_once("/tag/") {
            let tag = tag.trim().trim_end_matches('/');
            if !tag.is_empty() {
                return Some((tag.to_owned(), url.to_owned()));
            }
        }
    }
    None
}

fn fetch_latest_github_release() -> UpdateCheckState {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let current = env!("CARGO_PKG_VERSION").to_owned();
    // Use GitHub's web redirect (/releases/latest -> /releases/tag/vX.Y.Z)
    // instead of api.github.com so VPN/shared IPs never hit the 60/hr API rate limit.
    let output = std::process::Command::new("curl.exe")
        .args([
            "-sSI",
            "--max-time",
            "6",
            "-H",
            "User-Agent: Zap-Updater",
            "https://github.com/adxptived/zap/releases/latest",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let Ok(out) = output else {
        return UpdateCheckState::Failed("curl unavailable".to_owned());
    };
    if !out.status.success() {
        return UpdateCheckState::Failed(format!("HTTP error ({})", out.status));
    }
    let Ok(headers) = std::str::from_utf8(&out.stdout) else {
        return UpdateCheckState::Failed("invalid UTF-8".to_owned());
    };
    let Some((tag, url)) = extract_release_tag_from_headers(headers) else {
        // No published release yet or no redirect target: treat as up to date.
        if headers.contains(" 200 ") || headers.contains(" 404 ") {
            return UpdateCheckState::UpToDate {
                latest: current.clone(),
                current,
            };
        }
        return UpdateCheckState::Failed("missing redirect".to_owned());
    };
    let latest = tag.trim().trim_start_matches(['v', 'V']).to_owned();
    match (parse_semver(&current), parse_semver(&latest)) {
        (Some(cur), Some(lat)) if lat > cur => UpdateCheckState::Available { latest, url },
        _ => UpdateCheckState::UpToDate { current, latest },
    }
}

pub struct ZapRootView {
    pub app: ZapApp,
    pub(super) manual: super::manual::Manual,
    pub focus: FocusHandle,
    visible_review: Option<Review>,
    pub(super) report_rows: ReportRows<Reason>,
    pub(super) report_scroll: gpui::UniformListScrollHandle,
    pub selected_index: Option<usize>,
    pub notice: Option<String>,
    pub choose_mode: bool,
    pub path_detail: Option<String>,
    pub path_copied: bool,
    path_copyable: bool,
    pub open_select: Option<OpenSelect>,
    pub close_prompt: bool,
    pub close_after_stop: bool,
    pub action_error: Option<String>,
    addition_rejected: bool,
    pub settings_tab: usize,
    pub advanced_settings: bool,
    pub settings_scroll: ScrollHandle,
    pub result_scroll: ScrollHandle,
    pub error_page: usize,
    retained_failure: Option<Instant>,
    pub path_scroll: ScrollHandle,
    pub review_scroll: ScrollHandle,
    pub sheet_scroll: ScrollHandle,
    pub settings_retry_menu: Option<bool>,
    pub queue_scroll: gpui::UniformListScrollHandle,
    pub last_poll_notify: Instant,
    pub extra_screen: Option<ExtraScreen>,
    pub filters_expanded: bool,
    pub timings_expanded: bool,
    pub(super) history: super::journal_view::History,
    pub(super) storage: super::storage_view::Storage,
    pub journal_scroll: ScrollHandle,
    pub journal_expanded: std::collections::HashSet<usize>,
    pub sweep_scroll: ScrollHandle,
    pub update_state: UpdateCheckState,
    update_rx: Option<std::sync::mpsc::Receiver<UpdateCheckState>>,
}

impl ZapRootView {
    pub fn new(mut app: ZapApp, window: &mut Window, cx: &mut Context<Self>) -> Self {
        app.taskbar =
            crate::taskbar::window_handle(window).and_then(crate::taskbar::TaskbarProgress::new);
        cx.set_global(Theme::resolve(app.settings.theme, window.appearance()));
        let focus = cx.focus_handle();
        focus.focus(window);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |this, cx| {
                if !this.app.is_running() {
                    return true;
                }
                if !this.close_after_stop {
                    this.focus.focus(window);
                    this.close_prompt = true;
                }
                cx.notify();
                false
            })
            .unwrap_or(true)
        });

        cx.spawn_in(window, async |view, cx| loop {
            let active = view
                .update(cx, |this, _| {
                    this.app.is_running()
                        || this.app.total_size_calculating
                        || this.app.batch_collecting.is_some()
                        || this.app.batch_session.is_some()
                        || this.app.path_inspection_busy
                        || this.app.filter_preview_busy
                        || this.app.lock_watch_active
                        || this.app.sweep_busy
                        || matches!(this.update_state, UpdateCheckState::Checking)
                })
                .unwrap_or(false);
            let delay = if active {
                Duration::from_millis(40)
            } else {
                Duration::from_millis(250)
            };
            cx.background_executor().timer(delay).await;
            if !view
                .update_in(cx, |this: &mut Self, window, cx| this.poll(window, cx))
                .unwrap_or(false)
            {
                break;
            }
        })
        .detach();

        let selected_index = if app.items.is_empty() { None } else { Some(0) };

        // Index once; moving focus or hovering a row never scans the entire report.
        let report_rows = Self::index_report(&app);
        let initial_extra = app.sweep_busy.then_some(ExtraScreen::Sweep);
        Self {
            manual: super::manual::Manual::new(cx.focus_handle()),
            report_rows,
            report_scroll: gpui::UniformListScrollHandle::new(),
            app,
            focus,
            selected_index,
            visible_review: None,
            notice: None,
            choose_mode: false,
            path_detail: None,
            path_copied: false,
            path_copyable: true,
            open_select: None,
            close_prompt: false,
            close_after_stop: false,
            action_error: None,
            addition_rejected: false,
            settings_tab: 0,
            advanced_settings: false,
            settings_scroll: ScrollHandle::new(),
            result_scroll: ScrollHandle::new(),
            error_page: 0,
            retained_failure: None,
            path_scroll: ScrollHandle::new(),
            review_scroll: ScrollHandle::new(),
            sheet_scroll: ScrollHandle::new(),
            settings_retry_menu: None,
            queue_scroll: gpui::UniformListScrollHandle::new(),
            last_poll_notify: Instant::now(),
            extra_screen: initial_extra,
            filters_expanded: false,
            timings_expanded: false,
            history: Default::default(),
            storage: super::storage_view::Storage::new(initial_extra.is_some()),
            journal_scroll: ScrollHandle::new(),
            journal_expanded: std::collections::HashSet::new(),
            sweep_scroll: ScrollHandle::new(),
            update_state: UpdateCheckState::Idle,
            update_rx: None,
        }
    }

    fn index_report(app: &ZapApp) -> ReportRows<Reason> {
        match app.failure_report.as_ref() {
            Some(report) => ReportRows::new(
                report.entries.iter().map(|e| e.reason()).collect(),
                report.groups(),
                report.retry_candidates(),
            ),
            None => ReportRows::new(Vec::new(), Vec::new(), 0),
        }
    }
    fn start_from_queue(&mut self) {
        self.error_page = 0;
        self.retained_failure = None;
        self.result_scroll = ScrollHandle::new();
        self.app.start();
        if !self.app.is_running()
            && !self.app.selection_changed
            && self.app.failure_report.is_none()
        {
            self.action_error = self.app.report_status.clone();
        }
        // Revalidation can replace a retry queue with a fresh report.
        if self.app.failure_report.is_some() {
            self.report_rows = Self::index_report(&self.app);
            self.report_scroll = gpui::UniformListScrollHandle::new();
            self.visible_review = None;
            self.selected_index = None;
            self.path_detail = None;
            self.open_select = None;
        }
    }

    pub fn current_screen(&self) -> AppScreen {
        if self.app.failure_report.is_some() {
            return AppScreen::WorkerReport;
        }
        if self.app.screen == Screen::Settings {
            return AppScreen::Settings;
        }
        if self.app.is_running() {
            return AppScreen::Processing;
        }
        if self.app.finished.is_some() {
            return AppScreen::Done;
        }
        if self.app.batch_collecting.is_some() || !self.app.items.is_empty() {
            return AppScreen::Queue;
        }
        AppScreen::Idle
    }

    pub fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
        pick(self.app.lang, en, ru)
    }

    pub(super) fn size_label(&self, bytes: u64) -> String {
        let unit = zap::size::format_size(bytes);
        if self.app.lang != Language::Russian {
            return unit;
        }
        let Some((n, suffix)) = unit.split_once(' ') else {
            return unit;
        };
        let ru = match suffix {
            "TB" => "ТБ",
            "GB" => "ГБ",
            "MB" => "МБ",
            "KB" => "КБ",
            "B" => "Б",
            _ => return unit,
        };
        format!("{} {ru}", n.replace('.', ","))
    }

    /// Inspect a borrowed slice *before* cloning any external drops. The batch
    /// validator applies the same pre-deduplication bounds as the launcher.
    pub(super) fn fits_queue(&self, paths: &[std::path::PathBuf]) -> bool {
        zap::batch::validate_combined_refs(
            self.app.items.iter().map(|item| item.path.as_path()),
            paths,
        )
        .is_ok()
    }

    pub(super) fn selection_blocked(&self) -> bool {
        self.addition_rejected || self.app.selection_error.is_some()
    }

    fn refuse_addition(&mut self) {
        self.addition_rejected = true;
        self.app.danger_confirmed = false;
        self.visible_review = None;
        self.notice = None;
        self.action_error = None;
    }

    fn reset_selection_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A failed Explorer batch may contain only some of the requested
        // targets: it cannot be retained. An atomic picker/drop rejection,
        // however, has left a previously reviewed selection intact.
        if self.app.selection_error.is_some() {
            self.app.clear_items();
            self.selected_index = None;
            self.queue_scroll = gpui::UniformListScrollHandle::new();
            self.review_scroll = ScrollHandle::new();
        }
        self.addition_rejected = false;
        self.action_error = None;
        self.notice = None;
        self.focus.focus(window);
        cx.notify();
    }

    pub fn can_start(&self) -> bool {
        if self.selection_blocked() {
            return false;
        }
        crate::gpui_ui::controls::can_commit(
            self.mode(),
            self.app.selection_changed,
            self.app.can_start(),
        )
    }

    fn review(&self) -> Review {
        Review {
            mode: self.mode(),
            roots: self.app.items.len(),
            generation: self
                .app
                .size_generation
                .load(std::sync::atomic::Ordering::Acquire),
            confirmed: self.app.danger_confirmed,
        }
    }

    pub(super) fn verify_queue_click(&self) -> bool {
        self.visible_review == Some(self.review())
            && self.current_screen() == AppScreen::Queue
            && !self.manual.open
            && !self.choose_mode
            && self.path_detail.is_none()
            && self.app.batch_collecting.is_none()
            && !self.selection_blocked()
    }

    pub(super) fn activate_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() != AppScreen::Queue
            || self.manual.open
            || self.choose_mode
            || self.path_detail.is_some()
        {
            return;
        }
        if self.review().accepts(self.visible_review, self.can_start()) {
            self.focus.focus(window);
            self.notice = None;
            self.action_error = None;
            self.start_from_queue();
        } else if self.visible_review != Some(self.review()) {
            self.app.danger_confirmed = false;
            self.action_error = Some(
                self.tr(
                    "Selection or mode changed. Review before starting.",
                    "Изменился список или режим. Проверьте их перед запуском.",
                )
                .to_owned(),
            );
        }
        cx.notify();
    }
    pub fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(rx) = &self.update_rx {
            if let Ok(state) = rx.try_recv() {
                self.update_state = state;
                self.update_rx = None;
                cx.notify();
            }
        }
        let was_active = self.app.is_running()
            || self.app.total_size_calculating
            || self.app.batch_collecting.is_some()
            || self.app.batch_session.is_some()
            || self.app.path_inspection_busy
            || self.app.filter_preview_busy
            || self.app.lock_watch_active
            || self.app.sweep_busy;
        let pending = (
            self.app.items.len(),
            self.app.total_size_calculating,
            self.app.batch_collecting.is_some(),
            self.app.selection_error.is_some(),
            self.app.path_inspection_busy,
            self.app.filter_preview_busy,
            self.app.lock_watch_active,
            self.app.lock_watch_unlocked.len(),
            self.app.sweep_busy,
        );
        let checking = self.app.checking_retry();
        let running = self.app.is_running();
        self.app.poll_events();
        if checking && !self.app.checking_retry() {
            if self.app.finished.is_some() {
                self.notice = None;
                self.action_error = self.app.report_status.clone();
            } else if !self.app.items.is_empty() {
                self.visible_review = None;
                self.selected_index = Some(0);
                self.action_error = None;
            }
            cx.notify();
        }
        if running && self.app.failure_report.is_some() {
            self.report_rows = Self::index_report(&self.app);
            self.report_scroll = gpui::UniformListScrollHandle::new();
            self.visible_review = None;
            self.selected_index = None;
            self.path_detail = None;
            self.open_select = None;
            cx.notify();
        }
        self.app.poll_batch_collection();
        let displayed_count = self.app.items.len();
        self.app.poll_batch_session();
        if !pending.3 && self.app.selection_error.is_some() {
            self.visible_review = None;
            self.choose_mode = false;
            self.path_detail = None;
            if self.manual.open {
                self.close_manual(window, cx);
            }
            self.focus.focus(window);
        }
        if displayed_count > 0 && self.app.items.len() > displayed_count {
            self.app.selection_changed = true;
            self.app.danger_confirmed = false;
        }
        if self.app.total_size_calculating && self.app.total_size.lock().is_ok_and(|s| s.is_some())
        {
            self.app.total_size_calculating = false;
        }
        if self
            .selected_index
            .is_none_or(|i| i >= self.app.items.len())
            && !self.app.items.is_empty()
        {
            self.selected_index = Some(0);
        }
        if self.close_after_stop && !self.app.is_running() {
            window.remove_window();
            return false;
        }
        if self.close_prompt && !self.app.is_running() {
            self.close_prompt = false;
            self.focus.focus(window);
            cx.notify();
        }
        // A pending queue has no progress/taskbar counts to aggregate. Polling
        // size estimates or Explorer arrivals must not traverse all items.
        if !self.app.is_running() && self.app.finished.is_none() {
            if pending
                != (
                    self.app.items.len(),
                    self.app.total_size_calculating,
                    self.app.batch_collecting.is_some(),
                    self.app.selection_error.is_some(),
                    self.app.path_inspection_busy,
                    self.app.filter_preview_busy,
                    self.app.lock_watch_active,
                    self.app.lock_watch_unlocked.len(),
                    self.app.sweep_busy,
                )
            {
                cx.notify();
            }
            return true;
        }
        // No O(n) scan or redraw on idle and retained result screens.
        if !was_active
            && (self.app.finished_at == self.retained_failure
                || !self.app.settings.auto_close
                || self.app.dry_run
                || self.app.screen == Screen::Settings)
        {
            return true;
        }
        let counts = self.app.status_counts();
        if !self.app.is_running() && (counts.failed > 0 || counts.pending > 0 || counts.running > 0)
        {
            self.retained_failure = self.app.finished_at;
        }
        if should_auto_close(&self.app, &counts)
            && self
                .app
                .finished_at
                .is_some_and(|at| at.elapsed() >= Duration::from_millis(900))
        {
            window.remove_window();
            return false;
        }
        let now_active = self.app.is_running()
            || self.app.total_size_calculating
            || self.app.batch_collecting.is_some()
            || self.app.batch_session.is_some()
            || self.app.path_inspection_busy
            || self.app.filter_preview_busy
            || self.app.lock_watch_active
            || self.app.sweep_busy;
        #[cfg(windows)]
        if was_active || now_active {
            if self.app.is_running() {
                let total = self.app.items.len().max(1);
                let progress = self
                    .app
                    .progress_fraction()
                    .unwrap_or(counts.done as f32 / total as f32);
                self.app.update_taskbar(progress, &counts);
            } else {
                // A user stop is not a failed deletion on the Windows taskbar.
                let mut shown = counts;
                if shown.failed > 0 {
                    shown.failed=self.app.items.iter().filter(|i|matches!(&i.state,
                        crate::app::ItemState::Failed(error) if !crate::gpui_ui::controls::outcome::cancelled(error))).count();
                }
                self.app.update_taskbar(0., &shown);
            }
        }
        let showing_scan = self.storage.running.is_some()
            && !self.storage.projects
            && self.extra_screen == Some(ExtraScreen::Sweep);
        if (was_active || now_active || showing_scan)
            && self.last_poll_notify.elapsed() >= Duration::from_millis(33)
        {
            self.last_poll_notify = Instant::now();
            cx.notify();
        }
        true
    }

    pub fn mode(&self) -> Mode {
        Mode::from_flags(self.app.dry_run, self.app.recycle, self.app.shred)
    }

    fn mode_label(&self, mode: Mode) -> &'static str {
        match mode {
            Mode::Preview => self.tr("Preview", "Проверка"),
            Mode::Recycle => self.tr("Recycle Bin", "В корзину"),
            Mode::Delete => self.tr("Permanent delete", "Удалить навсегда"),
            Mode::Shred => self.tr("Overwrite & delete", "Затереть навсегда"),
        }
    }

    pub fn mode_control(&self, _: &Theme, cx: &mut Context<Self>) -> Button {
        let mode = self.mode_label(self.mode());
        Button::new(
            "choose-mode",
            if self.app.report_locked() {
                mode.to_owned()
            } else if self.app.preview_locked {
                self.tr("Preview locked", "Только проверка").to_owned()
            } else {
                format!("{mode}   ▾")
            },
        )
        .icon(if self.app.dry_run {
            "icons/eye.svg"
        } else if self.app.recycle {
            "icons/folder.svg"
        } else if self.app.shred {
            "icons/flame.svg"
        } else {
            "icons/trash.svg"
        })
        .compact(true)
        .disabled(self.app.preview_locked || self.app.report_locked() || self.app.is_running())
        .on_click(cx.listener(|this, _, window, cx| {
            this.focus.focus(window);
            this.sheet_scroll = ScrollHandle::new();
            this.choose_mode = true;
            cx.notify();
        }))
    }

    pub fn open_journal(&mut self, cx: &mut Context<Self>) {
        if self.app.is_running() || self.app.batch_collecting.is_some() {
            return;
        }
        self.open_select = None;
        self.journal_scroll = ScrollHandle::new();
        self.extra_screen = Some(ExtraScreen::Journal);
        self.reload_history(false, cx);
        cx.notify();
    }

    pub fn start_update_check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateCheckState::Checking) {
            return;
        }
        self.update_state = UpdateCheckState::Checking;
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let _ = std::thread::Builder::new()
            .name("zap-update-check".into())
            .spawn(move || {
                let _ = tx.send(fetch_latest_github_release());
            });
        cx.notify();
    }

    pub fn open_sweep(&mut self, cx: &mut Context<Self>) {
        if self.app.is_running() || self.app.batch_collecting.is_some() {
            return;
        }
        self.open_select = None;
        self.sweep_scroll = ScrollHandle::new();
        self.extra_screen = Some(ExtraScreen::Sweep);
        if self.storage.shortcuts_stale() {
            self.load_shortcuts(cx);
        }
        if self.app.sweep_busy {
            self.storage.projects = true;
        }
        cx.notify();
    }

    pub fn close_extra_screen(&mut self, cx: &mut Context<Self>) {
        self.extra_screen = None;
        cx.notify();
    }

    pub fn pick_sweep_folder(
        &mut self,
        purpose: FolderPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.app.sweep_busy || self.app.is_running() {
            return;
        }
        self.focus.focus(window);
        let hwnd = crate::taskbar::window_handle(window).unwrap_or(0);
        let task = cx.background_executor().spawn(async move {
            let handle = std::thread::Builder::new()
                .name("zap-sweep-picker".into())
                .spawn(move || native_picker::open_file_dialog(hwnd, true))
                .map_err(|err| err.to_string())?;
            handle
                .join()
                .map_err(|_| "folder picker thread panicked".to_owned())?
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(Some(paths)) => {
                        if let Some(dir) = paths.into_iter().next() {
                            match purpose {
                                FolderPurpose::Map => this.inspect_directory(dir, cx),
                                FolderPurpose::Tree => this.scan_tree(vec![dir], cx),
                                FolderPurpose::Projects => this.app.start_sweep_scan(dir),
                            }
                        }
                    }
                    Ok(None) => return,
                    Err(error) => this.action_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn pick_protected_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.app.is_running() {
            return;
        }
        self.focus.focus(window);
        let hwnd = crate::taskbar::window_handle(window).unwrap_or(0);
        let task = cx.background_executor().spawn(async move {
            let handle = std::thread::Builder::new()
                .name("zap-protected-picker".into())
                .spawn(move || native_picker::open_file_dialog(hwnd, true))
                .map_err(|err| err.to_string())?;
            handle
                .join()
                .map_err(|_| "folder picker thread panicked".to_owned())?
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(Some(paths)) => {
                        let mut changed = false;
                        for path in paths {
                            let pattern = path.to_string_lossy().into_owned();
                            if pattern.is_empty() {
                                continue;
                            }
                            let exists = this
                                .app
                                .settings_draft
                                .custom_protected
                                .iter()
                                .any(|entry| entry.pattern.eq_ignore_ascii_case(&pattern));
                            if !exists {
                                this.app.settings_draft.custom_protected.push(
                                    zap::settings::CustomProtectedEntry {
                                        pattern,
                                        block: false,
                                    },
                                );
                                changed = true;
                            }
                        }
                        if changed {
                            this.save_setting(false);
                        }
                    }
                    Ok(None) => return,
                    Err(error) => this.action_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn show_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selection_blocked()
            && !self.app.is_running()
            && !self.app.report_locked()
            && self.app.failure_report.is_none()
            && !self.manual.open
            && !self.choose_mode
            && self.path_detail.is_none()
            && !self.close_prompt
            && !self.close_after_stop
        {
            self.extra_screen = None;
            if self.app.screen != Screen::Settings {
                self.focus.focus(window);
                self.open_select = None;
                self.settings_tab = 0;
                self.settings_scroll = ScrollHandle::new();
                self.settings_retry_menu = None;
                self.app.open_settings();
            }
            cx.notify();
        }
    }

    pub fn nav_to_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        self.open_select = None;
        self.extra_screen = None;
        self.app.screen = Screen::Main;
        cx.notify();
    }

    pub fn nav_to_sweep(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        self.open_select = None;
        self.app.screen = Screen::Main;
        self.open_sweep(cx);
    }

    pub fn nav_to_journal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        self.open_select = None;
        self.app.screen = Screen::Main;
        self.open_journal(cx);
    }

    fn render_navigation(
        &self,
        sidebar: bool,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let collecting = self.app.batch_collecting.is_some();
        let active_idx = if self.extra_screen == Some(ExtraScreen::Sweep) {
            1
        } else if self.extra_screen == Some(ExtraScreen::Journal) {
            2
        } else if self.app.screen == Screen::Settings {
            3
        } else {
            0
        };
        let queue_count = self.app.items.len();
        let home_label: gpui::SharedString = if queue_count > 0 {
            format!("{} ({queue_count})", self.tr("Queue", "Очередь")).into()
        } else {
            self.tr("Files", "Файлы").into()
        };

        let nav_item = |id: &'static str,
                        icon: &'static str,
                        label: gpui::SharedString,
                        active: bool,
                        disabled: bool| {
            let hover_bg = theme.bg_hover;
            div()
                .id(id)
                .when(sidebar, |el| el.w_full().h(px(42.)).px_3())
                .when(!sidebar, |el| el.flex_1().h(px(34.)).justify_center())
                .rounded(px(8.))
                .border_1()
                .border_color(if active {
                    theme.border_strong
                } else {
                    gpui::transparent_black()
                })
                .bg(if active {
                    theme.bg_active
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .items_center()
                .gap(px(if sidebar { 11. } else { 6. }))
                .text_size(px(if sidebar { 14. } else { 12.5 }))
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })
                .when(!disabled, |el| {
                    el.cursor_pointer()
                        .hover(move |s| if active { s } else { s.bg(hover_bg) })
                })
                .when(disabled, |el| el.opacity(0.45))
                .child(gpui::svg().path(icon).size(px(17.)).text_color(if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                }))
                .child(div().min_w_0().truncate().child(label))
        };

        div()
            .flex_none()
            .flex()
            .when(sidebar, |el| {
                el.flex_col()
                    .w(px(178.))
                    .p_3()
                    .gap_1()
                    .border_r_1()
                    .border_color(theme.border_subtle)
            })
            .when(!sidebar, |el| el.w_full().px_4().pb_2().gap_1())
            .child(
                nav_item(
                    "nav-home",
                    "icons/folder.svg",
                    home_label,
                    active_idx == 0,
                    false,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.nav_to_home(window, cx);
                })),
            )
            .child(
                nav_item(
                    "nav-sweep",
                    "icons/broom.svg",
                    crate::i18n::nav_sweep(self.app.lang).into(),
                    active_idx == 1,
                    collecting,
                )
                .when(!collecting, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.nav_to_sweep(window, cx);
                    }))
                }),
            )
            .child(
                nav_item(
                    "nav-journal",
                    "icons/history.svg",
                    crate::i18n::nav_journal(self.app.lang).into(),
                    active_idx == 2,
                    collecting,
                )
                .when(!collecting, |el| {
                    el.on_click(cx.listener(|this, _, window, cx| {
                        this.nav_to_journal(window, cx);
                    }))
                }),
            )
            .when(sidebar, |el| el.child(div().flex_1()))
            .child(
                nav_item(
                    "nav-settings",
                    "icons/settings.svg",
                    self.tr("Settings", "Настройки").into(),
                    active_idx == 3,
                    false,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.show_settings(window, cx);
                })),
            )
            .into_any_element()
    }

    fn on_details(&mut self, _: &Details, window: &mut Window, cx: &mut Context<Self>) {
        if self.app.failure_report.is_some() {
            self.open_report_entry(window, cx);
        } else {
            self.show_path(window, cx);
        }
    }

    fn on_report_prev(&mut self, _: &ReportPrev, window: &mut Window, cx: &mut Context<Self>) {
        self.change_report_group(-1, window, cx);
    }
    fn on_report_next(&mut self, _: &ReportNext, window: &mut Window, cx: &mut Context<Self>) {
        self.change_report_group(1, window, cx);
    }
    fn on_report_copy(&mut self, _: &ReportCopy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_report_selection(cx);
    }
    fn on_report_open(&mut self, _: &ReportOpen, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.is_focused(window) && self.open_select.is_none() {
            self.open_report_entry(window, cx);
        }
    }

    pub fn show_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() != AppScreen::Queue {
            return;
        }
        if let Some(path) = self.selected_index.and_then(|i| self.app.items.get(i)) {
            self.path_scroll = ScrollHandle::new();
            self.path_copyable = path.path.to_str().is_some();
            self.path_detail = Some(path.path.display().to_string());
            self.path_copied = false;
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn turn_page(&mut self, down: bool, cx: &mut Context<Self>) {
        let cleanup_scroll;
        let handle = if self.manual.open || self.path_detail.is_some() {
            &self.path_scroll
        } else if self.choose_mode {
            &self.sheet_scroll
        } else if self.close_prompt || self.close_after_stop {
            return;
        } else if let Some(extra) = self.extra_screen {
            match extra {
                ExtraScreen::Journal => &self.journal_scroll,
                ExtraScreen::Sweep => {
                    cleanup_scroll = self.storage.scroll_handle(&self.sweep_scroll);
                    &cleanup_scroll
                }
            }
        } else {
            match self.current_screen() {
                AppScreen::Settings => &self.settings_scroll,
                AppScreen::Done | AppScreen::Processing | AppScreen::WorkerReport => {
                    &self.result_scroll
                }
                AppScreen::Queue => &self.review_scroll,
                AppScreen::Idle => return,
            }
        };
        let mut offset = handle.offset();
        let step = (handle.bounds().size.height - px(40.)).max(px(20.));
        offset.y = if down {
            (offset.y - step).max(-handle.max_offset().height)
        } else {
            (offset.y + step).min(px(0.))
        };
        handle.set_offset(offset);
        self.open_select = None;
        cx.notify();
    }
    fn on_page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.turn_page(false, cx);
    }
    fn on_page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.turn_page(true, cx);
    }
    fn on_tab_next(&mut self, _: &TabNext, window: &mut Window, _: &mut Context<Self>) {
        window.focus_next();
    }

    fn on_tab_prev(&mut self, _: &TabPrev, window: &mut Window, _: &mut Context<Self>) {
        window.focus_prev();
    }

    pub fn pick_paths(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_blocked()
            || self.manual.open
            || self.app.report_locked()
            || self.app.failure_report.is_some()
            || self.app.is_running()
            || self.app.batch_collecting.is_some()
        {
            return;
        }
        self.focus.focus(window);
        let hwnd = crate::taskbar::window_handle(window).unwrap_or(0);
        let task = cx.background_executor().spawn(async move {
            let handle = std::thread::Builder::new()
                .name("zap-file-picker".into())
                .spawn(move || native_picker::open_file_dialog(hwnd, folders))
                .map_err(|err| err.to_string())?;
            handle
                .join()
                .map_err(|_| "file picker thread panicked".to_owned())?
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if !matches!(this.current_screen(), AppScreen::Idle | AppScreen::Queue)
                    || this.app.report_locked()
                    || this.selection_blocked()
                    || this.manual.open
                    || this.choose_mode
                    || this.path_detail.is_some()
                    || this.app.batch_collecting.is_some()
                {
                    return;
                }
                match result {
                    Ok(Some(paths)) if !this.fits_queue(&paths) => this.refuse_addition(),
                    Ok(Some(paths)) => {
                        this.app.add_dropped_paths(paths);
                        if this.selected_index.is_none() && !this.app.items.is_empty() {
                            this.selected_index = Some(0);
                        }
                        this.action_error = None;
                    }
                    Ok(None) => return,
                    Err(error) => this.action_error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn save_setting(&mut self, update_menu: bool) {
        let update_menu = update_menu || self.settings_retry_menu == Some(true);
        self.app.save_settings_immediate(update_menu);
        self.settings_retry_menu = self
            .app
            .settings_status
            .as_ref()
            .and_then(|(_, error)| error.then_some(update_menu));
    }

    pub fn adjust_settings_threads(&mut self, delta: isize) {
        let n = parallelism::worker_count_for(
            self.app.settings_draft.threads,
            self.app.settings_draft.impact,
        )
        .saturating_add_signed(delta)
        .clamp(1, parallelism::MAX_WORKERS);
        self.app.settings_draft.threads = Some(n);
        self.save_setting(false);
    }

    pub fn toggle_language(&mut self, idx: usize) {
        self.app.settings_draft.language = match idx {
            0 => Language::Auto,
            1 => Language::English,
            _ => Language::Russian,
        };
        self.open_select = None;
        self.save_setting(true);
    }

    pub fn toggle_default_mode(&mut self, idx: usize) {
        use zap::settings::DefaultMode;
        self.app.settings_draft.default_mode = match idx {
            1 => DefaultMode::Recycle,
            2 => DefaultMode::Shred,
            _ => DefaultMode::Delete,
        };
        self.open_select = None;
        self.save_setting(false);
    }

    fn close_or_prompt(&mut self, window: &mut Window) {
        if !self.app.is_running() {
            window.remove_window();
        } else if !self.close_after_stop {
            self.close_prompt = true;
        }
    }

    fn on_manual_path(&mut self, _: &ManualPath, window: &mut Window, cx: &mut Context<Self>) {
        self.open_manual(false, window, cx);
    }
    fn on_paste_path(&mut self, _: &PastePath, window: &mut Window, cx: &mut Context<Self>) {
        self.open_manual(true, window, cx);
    }
    fn on_pick_files(&mut self, _: &PickFiles, window: &mut Window, cx: &mut Context<Self>) {
        if !self.app.is_running() {
            self.pick_paths(false, window, cx);
        }
    }

    fn on_pick_folders(&mut self, _: &PickFolders, window: &mut Window, cx: &mut Context<Self>) {
        if !self.app.is_running() {
            self.pick_paths(true, window, cx);
        }
    }

    fn on_cycle_mode(&mut self, _: &CycleMode, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.current_screen(), AppScreen::Queue | AppScreen::Idle)
            && !self.manual.open
            && !self.app.preview_locked
            && !self.app.report_locked()
        {
            self.sheet_scroll = ScrollHandle::new();
            self.choose_mode = true;
            self.focus.focus(window);
            cx.notify();
        }
    }

    fn on_safe_start(&mut self, _: &SafeStart, window: &mut Window, cx: &mut Context<Self>) {
        // Enter belongs to the tab-focused control, not to the queue under it.
        if !self.app.report_locked() && self.review().enter_shortcut(self.focus.is_focused(window))
        {
            self.activate_review(window, cx);
        }
    }

    fn on_preview(&mut self, _: &Preview, window: &mut Window, cx: &mut Context<Self>) {
        self.on_preview_click(window, cx);
    }

    pub fn on_preview_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::Queue
            && !self.manual.open
            && !self.selection_blocked()
            && !self.app.report_locked()
            && !self.app.is_running()
            && self.app.batch_collecting.is_none()
        {
            self.app.dry_run = true;
            self.app.danger_confirmed = false;
            if self.can_start() {
                self.focus.focus(window);
                self.start_from_queue();
            }
            cx.notify();
        }
    }

    fn on_start_deletion(
        &mut self,
        _: &StartDeletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_review(window, cx);
    }

    pub fn remove_queue_item(&mut self, index: usize) {
        if !self.verify_queue_click() || index >= self.app.items.len() {
            return;
        }
        self.app.remove_item(index);
        if self.app.items.is_empty() {
            self.app.selection_changed = false;
            self.notice = None;
            self.action_error = None;
        }
        self.selected_index = crate::gpui_ui::controls::selected_after_removal(
            self.app.items.len(),
            self.selected_index,
            index,
        );
    }

    fn on_remove_selected(
        &mut self,
        _: &RemoveSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.selected_index {
            self.focus.focus(window);
            self.remove_queue_item(index);
            cx.notify();
        }
    }

    fn on_select_prev(&mut self, _: &SelectPrev, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::WorkerReport {
            self.step_report(-1, window, cx);
            return;
        }
        if self.current_screen() == AppScreen::Queue && !self.app.items.is_empty() {
            self.selected_index = Some(match self.selected_index {
                Some(i) if i > 0 => i - 1,
                _ => 0,
            });
            if let Some(ix) = self.selected_index {
                self.queue_scroll
                    .scroll_to_item(ix, gpui::ScrollStrategy::Center);
            }
            cx.notify();
        }
    }

    fn on_select_next(&mut self, _: &SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::WorkerReport {
            self.step_report(1, window, cx);
            return;
        }
        if self.current_screen() == AppScreen::Queue && !self.app.items.is_empty() {
            let max = self.app.items.len() - 1;
            self.selected_index = Some(match self.selected_index {
                Some(i) if i < max => i + 1,
                Some(_) => max,
                None => 0,
            });
            if let Some(ix) = self.selected_index {
                self.queue_scroll
                    .scroll_to_item(ix, gpui::ScrollStrategy::Center);
            }
            cx.notify();
        }
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(window, cx);
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.is_focused(window) && self.app.is_running() && !stop::is_stop_requested() {
            self.app.toggle_pause();
            cx.notify();
        }
    }

    fn on_escape_back(&mut self, _: &EscapeBack, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window);
        if self.selection_blocked()
            && matches!(self.current_screen(), AppScreen::Idle | AppScreen::Queue)
        {
            self.reset_selection_issue(window, cx);
            return;
        }
        if self.manual.open {
            self.close_manual(window, cx);
            return;
        }
        if self.path_detail.take().is_some()
            || std::mem::take(&mut self.choose_mode)
            || self.extra_screen.take().is_some()
        {
            cx.notify();
            return;
        }
        if self.app.is_running() && !self.close_prompt {
            stop::request_stop();
        } else if self.open_select.is_some() {
            self.open_select = None;
        } else if self.close_prompt {
            self.close_prompt = false;
        } else {
            match self.current_screen() {
                AppScreen::WorkerReport => self.close_report(window),
                AppScreen::Settings => {
                    self.app.screen = Screen::Main;
                }
                AppScreen::Processing => {
                    stop::request_stop();
                }
                AppScreen::Queue => {
                    self.action_error = None;
                    self.notice = None;
                }
                AppScreen::Done => {
                    self.app.clear_items();
                    self.selected_index = None;
                    self.notice = None;
                    #[cfg(windows)]
                    self.app.update_taskbar(0.0, &self.app.status_counts());
                }
                AppScreen::Idle => {
                    self.close_or_prompt(window);
                }
            }
        }
        cx.notify();
    }
}

impl ZapRootView {
    pub(super) fn dialog_card(
        &self,
        theme: &Theme,
        title: &'static str,
        body: gpui::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .child(
                div()
                    .w_full()
                    .max_w(px(450.))
                    .max_h(gpui::relative(1.))
                    .id("sheet-scroll")
                    .track_scroll(&self.sheet_scroll)
                    .overflow_y_scroll()
                    .rounded(px(16.))
                    .bg(theme.bg_surface)
                    .p_5()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(24.))
                            .line_height(px(30.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(body)
                    .child(
                        Button::new("close-overlay", self.tr("Close  ·  Esc", "Закрыть  ·  Esc"))
                            .compact(true)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.choose_mode = false;
                                this.path_detail = None;
                                this.focus.focus(window);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for ZapRootView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ZapRootView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::resolve(self.app.settings.theme, window.appearance());
        if cx.global::<Theme>().bg_base != theme.bg_base {
            cx.set_global(theme.clone());
        }
        let screen = self.current_screen();
        if screen == AppScreen::WorkerReport {
            self.app.acknowledge_report();
        }
        let blocked =
            self.selection_blocked() && matches!(screen, AppScreen::Idle | AppScreen::Queue);
        let overlay = blocked
            || self.manual.open
            || self.close_after_stop
            || self.close_prompt
            || self.choose_mode
            || self.path_detail.is_some();
        self.visible_review =
            (!overlay && self.extra_screen.is_none() && screen == AppScreen::Queue)
                .then(|| self.review());
        let key_ctx = if self.manual.open {
            "ZapPath"
        } else if screen == AppScreen::WorkerReport && self.path_detail.is_some() {
            "ZapReportDetail"
        } else if overlay {
            "ZapOverlay"
        } else {
            match screen {
                AppScreen::WorkerReport => "ZapReport",
                AppScreen::Idle => "ZapMain",
                AppScreen::Queue => "ZapQueue",
                AppScreen::Processing => "ZapProcessing",
                AppScreen::Done => "ZapDone",
                AppScreen::Settings => "ZapSettings",
            }
        };

        let content = if blocked {
            let partial = self.app.selection_error.is_some();
            let caption = if partial {
                self.tr("Selection unavailable", "Список не получен")
            } else {
                self.tr("Nothing was added", "Ничего не добавлено")
            };
            let message = self.app.selection_error.clone().unwrap_or_else(|| self.tr(
                "Choose fewer or shorter paths (up to 4,096 paths and 8 MiB in total). Check for invalid names. Your queue has not changed.",
                "Проверьте имена и длину путей. Лимит очереди: 65 536 путей, до 32 МиБ суммарно. Прежний список не изменён."
            ).to_owned());
            div()
                .id("blocked-selection")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p_5()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(450.))
                        .rounded(theme.radius_lg)
                        .bg(theme.bg_surface)
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(26.))
                                .font_weight(gpui::FontWeight::BOLD)
                                .child(caption),
                        )
                        .child(
                            div()
                                .min_h(px(if partial { 48. } else { 72. }))
                                .line_height(px(22.))
                                .text_size(px(14.))
                                .text_color(theme.text_secondary)
                                .child(message),
                        )
                        .when(partial, |el| {
                            el.child(div().text_size(px(13.)).text_color(theme.danger).child(
                                self.tr(
                                    "Resetting this list will not delete any files.",
                                    "При сбросе списка файлы не удаляются.",
                                ),
                            ))
                        })
                        .child(
                            Button::new(
                                "selection-reset",
                                if partial {
                                    self.tr("Discard list  ·  Esc", "Сбросить список  ·  Esc")
                                } else {
                                    self.tr("Return  ·  Esc", "Вернуться  ·  Esc")
                                },
                            )
                            .variant(ButtonVariant::Primary)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.reset_selection_issue(window, cx);
                                },
                            )),
                        ),
                )
                .into_any_element()
        } else if self.close_after_stop {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(theme.text_secondary)
                .child(self.tr("Stopping…", "Останавливаем…"))
                .into_any_element()
        } else if self.close_prompt {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_4()
                .p_6()
                .child(
                    svg()
                        .path("icons/alert-triangle.svg")
                        .size(px(28.))
                        .text_color(theme.danger),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(if self.app.dry_run {
                            self.tr("The preview is still running", "Проверка ещё выполняется")
                        } else {
                            self.tr(
                                "Stop now? Completed changes will remain.",
                                "Остановить? Уже выполненные действия сохранятся.",
                            )
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .max_w(px(440.))
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("prompt-return", self.tr("Return", "Вернуться"))
                                .equal()
                                .variant(ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.focus.focus(window);
                                    this.close_prompt = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(
                                "prompt-stop",
                                self.tr("Stop and close", "Остановить и закрыть"),
                            )
                            .equal()
                            .variant(ButtonVariant::Primary)
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.focus.focus(window);
                                    this.close_prompt = false;
                                    this.close_after_stop = true;
                                    stop::request_stop();
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .into_any_element()
        } else if self.manual.open {
            self.render_manual(&theme, cx)
        } else if self.choose_mode {
            let current = self.mode();
            self.dialog_card(&theme, self.tr("Choose a mode", "Выберите режим"),
                div().flex().flex_col().gap_2()
                    .children(Mode::ALL.into_iter().map(|mode| {
                        div().rounded(px(13.)).bg(if mode == current { theme.bg_active } else { theme.bg_hover })
                            .flex().flex_col().gap_1().p_2()
                            .child(Button::new(("mode-option", mode as usize),
                                format!("{}{}", if mode == current { "✓  " } else { "" }, self.mode_label(mode)))
                                .variant(ButtonVariant::Ghost).compact(true)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(flags) = mode.choose(this.app.is_running(), this.app.preview_locked || this.app.report_locked()) {
                                        (this.app.dry_run, this.app.recycle, this.app.shred) = flags;
                                        this.app.danger_confirmed = false;
                                    }
                                    this.choose_mode = false;
                                    this.focus.focus(window);
                                    cx.notify();
                                })))
                            .child(div().px_3().text_size(px(12.)).text_color(theme.text_secondary)
                                .child(match mode {
                                    Mode::Preview => self.tr("Count items without deleting anything.", "Посчитать объекты, ничего не удаляя."),
                                    Mode::Recycle => self.tr("Move items to the Windows Recycle Bin.", "Переместить объекты в корзину Windows."),
                                    Mode::Delete => self.tr("Delete items without using the Recycle Bin.", "Удалить объекты, минуя корзину."),
                                    Mode::Shred => self.tr("Overwrite and delete; secure SSD erasure is not guaranteed.", "Перезаписать и удалить; на SSD стирание не гарантируется."),
                                }))
                    })).into_any_element(), cx)
        } else if screen == AppScreen::WorkerReport && self.path_detail.is_some() {
            self.render_report_detail(&theme, cx)
        } else if let Some(path) = self.path_detail.clone() {
            self.dialog_card(
                &theme,
                self.tr("Full path", "Полный путь"),
                div()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .gap_3()
                    .child(
                        div()
                            .id("path-scroll")
                            .track_scroll(&self.path_scroll)
                            .max_h(px(230.))
                            .overflow_y_scroll()
                            .rounded(px(14.))
                            .bg(theme.bg_active)
                            .p_3()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(13.))
                            .child(full_path_display(&path)),
                    )
                    .child(
                        Button::new(
                            "copy-full-path",
                            if !self.path_copyable {
                                self.tr(
                                    "Cannot copy this path losslessly",
                                    "Нельзя скопировать без потерь",
                                )
                            } else if self.path_copied {
                                self.tr("✓ Path copied", "✓ Путь скопирован")
                            } else {
                                self.tr("Copy full path", "Скопировать полный путь")
                            },
                        )
                        .variant(ButtonVariant::Primary)
                        .disabled(!self.path_copyable)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                            this.path_copied = true;
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
                cx,
            )
        } else if let Some(extra) = self.extra_screen {
            match extra {
                ExtraScreen::Journal => self.render_journal(&theme, cx).into_any_element(),
                ExtraScreen::Sweep => self.render_cleanup(&theme, cx),
            }
        } else {
            match screen {
                AppScreen::WorkerReport => self.render_worker_report(&theme, cx),
                AppScreen::Idle => self.render_main(&theme, cx),
                AppScreen::Queue => self.render_queue(&theme, cx),
                AppScreen::Processing | AppScreen::Done => self.render_progress(&theme, cx),
                AppScreen::Settings => self.render_settings(&theme, cx),
            }
        };

        let sidebar = window.viewport_size().width >= px(740.);
        let show_nav = !overlay
            && !self.app.is_running()
            && !self.app.report_locked()
            && matches!(
                screen,
                AppScreen::Idle | AppScreen::Queue | AppScreen::Settings
            );
        div()
            .id("zap-root")
            .key_context("ZapRoot")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg_base)
            .text_color(theme.text_primary)
            .font_family(theme.font_sans.clone())
            .border_1()
            .border_color(theme.border_subtle)
            .on_action(cx.listener(Self::on_manual_path))
            .on_action(cx.listener(Self::on_paste_path))
            .on_action(cx.listener(Self::on_pick_files))
            .on_action(cx.listener(Self::on_pick_folders))
            .on_action(cx.listener(Self::on_cycle_mode))
            .on_action(cx.listener(Self::on_start_deletion))
            .on_action(cx.listener(Self::on_safe_start))
            .on_action(cx.listener(Self::on_preview))
            .on_action(cx.listener(Self::on_remove_selected))
            .on_action(cx.listener(Self::on_select_prev))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_details))
            .on_action(cx.listener(Self::on_report_prev))
            .on_action(cx.listener(Self::on_report_next))
            .on_action(cx.listener(Self::on_report_copy))
            .on_action(cx.listener(Self::on_report_open))
            .on_action(cx.listener(Self::on_page_up))
            .on_action(cx.listener(Self::on_page_down))
            .on_action(cx.listener(Self::on_tab_next))
            .on_action(cx.listener(Self::on_tab_prev))
            .on_action(cx.listener(Self::on_escape_back))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if matches!(this.current_screen(), AppScreen::Idle | AppScreen::Queue)
                    && this.extra_screen.is_none()
                    && !this.app.report_locked()
                    && !this.selection_blocked()
                    && this.app.batch_collecting.is_none()
                    && !this.close_prompt
                    && !this.close_after_stop
                    && !this.manual.open
                    && !this.choose_mode
                    && this.path_detail.is_none()
                {
                    this.focus.focus(window);
                    if !this.fits_queue(paths.paths()) {
                        this.refuse_addition();
                        cx.notify();
                        return;
                    }
                    this.action_error = None;
                    this.notice = None;
                    this.app.add_dropped_paths(paths.paths().to_vec());
                    if this.selected_index.is_none() && !this.app.items.is_empty() {
                        this.selected_index = Some(0);
                    }
                    cx.notify();
                }
            }))
            .child(render_titlebar(&theme))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(!sidebar, |el| el.flex_col())
                    .when(show_nav, |el| {
                        el.child(self.render_navigation(sidebar, &theme, cx))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .when(!overlay && self.notice.is_some(), |el| {
                                el.child(
                                    div()
                                        .mx_4()
                                        .mt_2()
                                        .px_3()
                                        .py_2()
                                        .rounded(px(14.))
                                        .bg(theme.bg_surface)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_size(px(12.))
                                                .text_color(theme.success)
                                                .child(self.notice.clone().unwrap_or_default()),
                                        )
                                        .child(
                                            Button::new(
                                                "dismiss-notice",
                                                self.tr("Dismiss", "Закрыть"),
                                            )
                                            .compact(true)
                                            .variant(ButtonVariant::Ghost)
                                            .on_click(
                                                cx.listener(|this, _, window, cx| {
                                                    this.notice = None;
                                                    this.focus.focus(window);
                                                    cx.notify();
                                                }),
                                            ),
                                        ),
                                )
                            })
                            .when(!overlay && self.action_error.is_some(), |el| {
                                let message = self.action_error.clone().unwrap_or_default();
                                el.child(
                                    div()
                                        .id("action-error-banner")
                                        .mx_3()
                                        .mt_2()
                                        .p_2()
                                        .rounded(theme.radius_sm)
                                        .bg(theme.danger.opacity(0.12))
                                        .border_1()
                                        .border_color(theme.danger.opacity(0.35))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_2()
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .id("action-error-scroll")
                                                .max_h(px(64.))
                                                .overflow_y_scroll()
                                                .text_size(px(12.))
                                                .text_color(theme.danger)
                                                .child(full_path_display(&message)),
                                        )
                                        .child(
                                            Button::new(
                                                "dismiss-action-error",
                                                self.tr("Dismiss", "Закрыть"),
                                            )
                                            .variant(ButtonVariant::Ghost)
                                            .compact(true)
                                            .on_click(
                                                cx.listener(|this, _, window, cx| {
                                                    this.focus.focus(window);
                                                    this.action_error = None;
                                                    cx.notify();
                                                }),
                                            ),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .id("zap-body")
                                    .track_focus(&self.focus)
                                    .key_context(key_ctx)
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .flex_col()
                                    .child(content),
                            ),
                    ),
            )
    }
}

/// Native Windows `IFileOpenDialog` wrapper with `FOS_NODEREFERENCELINKS` so
/// selecting a `.lnk` shortcut returns the shortcut file itself rather than
/// dereferencing it to its target.
mod native_picker {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr;

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    /// CLSID_FileOpenDialog {DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}
    const CLSID_FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4DDE,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };

    /// IID_IFileOpenDialog {D57C7288-D4AD-4768-BE02-9D969532D960}
    const IID_IFILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xD57C_7288,
        data2: 0xD4AD,
        data3: 0x4768,
        data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
    };

    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;
    const HRESULT_ERROR_CANCELLED: i32 = 0x8007_04C7_u32 as i32;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

    pub(super) const FOS_PICKFOLDERS: u32 = 0x0000_0020;
    pub(super) const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
    pub(super) const FOS_ALLOWMULTISELECT: u32 = 0x0000_0200;
    pub(super) const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
    pub(super) const FOS_FILEMUSTEXIST: u32 = 0x0000_1000;
    pub(super) const FOS_NODEREFERENCELINKS: u32 = 0x0010_0000;

    pub(super) fn file_dialog_options(existing: u32, folders: bool) -> u32 {
        let mut options = existing
            | FOS_FORCEFILESYSTEM
            | FOS_ALLOWMULTISELECT
            | FOS_PATHMUSTEXIST
            | FOS_FILEMUSTEXIST
            | FOS_NODEREFERENCELINKS;
        if folders {
            options |= FOS_PICKFOLDERS;
        }
        options
    }

    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct IFileOpenDialogVtbl {
        QueryInterface: usize,
        AddRef: usize,
        Release: unsafe extern "system" fn(*mut IFileOpenDialog) -> u32,
        Show: unsafe extern "system" fn(*mut IFileOpenDialog, *mut c_void) -> i32,
        SetFileTypes: usize,
        SetFileTypeIndex: usize,
        GetFileTypeIndex: usize,
        Advise: usize,
        Unadvise: usize,
        SetOptions: unsafe extern "system" fn(*mut IFileOpenDialog, u32) -> i32,
        GetOptions: unsafe extern "system" fn(*mut IFileOpenDialog, *mut u32) -> i32,
        SetDefaultFolder: usize,
        SetFolder: usize,
        GetFolder: usize,
        GetCurrentSelection: usize,
        SetFileName: usize,
        GetFileName: usize,
        SetTitle: usize,
        SetOkButtonLabel: usize,
        SetFileNameLabel: usize,
        GetResult: usize,
        AddPlace: usize,
        SetDefaultExtension: usize,
        Close: usize,
        SetClientGuid: usize,
        ClearClientData: usize,
        SetFilter: usize,
        GetResults:
            unsafe extern "system" fn(*mut IFileOpenDialog, *mut *mut IShellItemArray) -> i32,
        GetSelectedItems: usize,
    }

    #[repr(C)]
    struct IFileOpenDialog {
        vtbl: *const IFileOpenDialogVtbl,
    }

    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct IShellItemArrayVtbl {
        QueryInterface: usize,
        AddRef: usize,
        Release: unsafe extern "system" fn(*mut IShellItemArray) -> u32,
        BindToHandler: usize,
        GetPropertyStore: usize,
        GetPropertyDescriptionList: usize,
        GetAttributes: usize,
        GetCount: unsafe extern "system" fn(*mut IShellItemArray, *mut u32) -> i32,
        GetItemAt:
            unsafe extern "system" fn(*mut IShellItemArray, u32, *mut *mut IShellItem) -> i32,
        EnumItems: usize,
    }

    #[repr(C)]
    struct IShellItemArray {
        vtbl: *const IShellItemArrayVtbl,
    }

    #[repr(C)]
    #[allow(non_snake_case, dead_code)]
    struct IShellItemVtbl {
        QueryInterface: usize,
        AddRef: usize,
        Release: unsafe extern "system" fn(*mut IShellItem) -> u32,
        BindToHandler: usize,
        GetParent: usize,
        GetDisplayName: unsafe extern "system" fn(*mut IShellItem, u32, *mut *mut u16) -> i32,
        GetAttributes: usize,
        Compare: usize,
    }

    #[repr(C)]
    struct IShellItem {
        vtbl: *const IShellItemVtbl,
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            clsid: *const Guid,
            outer: *mut c_void,
            cls_context: u32,
            iid: *const Guid,
            out: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    struct ComInit {
        must_uninitialize: bool,
    }

    impl ComInit {
        fn new() -> Result<Self, String> {
            let hr = unsafe {
                CoInitializeEx(
                    ptr::null_mut(),
                    COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
                )
            };
            let must_uninitialize = match hr {
                0 | 1 => true,
                RPC_E_CHANGED_MODE => false,
                _ => return Err(format!("CoInitializeEx failed: {hr:#010x}")),
            };
            Ok(Self { must_uninitialize })
        }
    }

    impl Drop for ComInit {
        fn drop(&mut self) {
            if self.must_uninitialize {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct DialogGuard(*mut IFileOpenDialog);
    impl Drop for DialogGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ((*(*self.0).vtbl).Release)(self.0) };
            }
        }
    }

    struct ArrayGuard(*mut IShellItemArray);
    impl Drop for ArrayGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ((*(*self.0).vtbl).Release)(self.0) };
            }
        }
    }

    struct ItemGuard(*mut IShellItem);
    impl Drop for ItemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { ((*(*self.0).vtbl).Release)(self.0) };
            }
        }
    }

    struct WidePtrGuard(*mut u16);
    impl Drop for WidePtrGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(self.0.cast()) };
            }
        }
    }

    pub(super) fn open_file_dialog(
        hwnd: usize,
        folders: bool,
    ) -> Result<Option<Vec<PathBuf>>, String> {
        let _com = ComInit::new()?;

        let mut raw_dialog: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_FILE_OPEN_DIALOG,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IFILE_OPEN_DIALOG,
                &mut raw_dialog,
            )
        };
        if hr < 0 || raw_dialog.is_null() {
            return Err(format!("Failed to open file dialog ({hr:#010x})"));
        }
        let dialog = DialogGuard(raw_dialog.cast::<IFileOpenDialog>());

        let mut existing = 0u32;
        let hr = unsafe { ((*(*dialog.0).vtbl).GetOptions)(dialog.0, &mut existing) };
        if hr < 0 {
            return Err(format!("Failed to read file dialog options ({hr:#010x})"));
        }
        let options = file_dialog_options(existing, folders);
        let hr = unsafe { ((*(*dialog.0).vtbl).SetOptions)(dialog.0, options) };
        if hr < 0 {
            return Err(format!("Failed to configure file dialog ({hr:#010x})"));
        }

        let hr = unsafe { ((*(*dialog.0).vtbl).Show)(dialog.0, hwnd as *mut c_void) };
        if hr == HRESULT_ERROR_CANCELLED {
            return Ok(None);
        }
        if hr < 0 {
            return Err(format!("File dialog failed ({hr:#010x})"));
        }

        let mut raw_results: *mut IShellItemArray = ptr::null_mut();
        let hr = unsafe { ((*(*dialog.0).vtbl).GetResults)(dialog.0, &mut raw_results) };
        if hr < 0 || raw_results.is_null() {
            return Err(format!("Failed to read selected items ({hr:#010x})"));
        }
        let results = ArrayGuard(raw_results);

        let mut count = 0u32;
        let hr = unsafe { ((*(*results.0).vtbl).GetCount)(results.0, &mut count) };
        if hr < 0 {
            return Err(format!("Failed to count selected items ({hr:#010x})"));
        }

        let mut paths = Vec::with_capacity(count as usize);
        for index in 0..count {
            let mut raw_item: *mut IShellItem = ptr::null_mut();
            let hr = unsafe { ((*(*results.0).vtbl).GetItemAt)(results.0, index, &mut raw_item) };
            if hr < 0 || raw_item.is_null() {
                return Err(format!("Failed to read selected item {index} ({hr:#010x})"));
            }
            let item = ItemGuard(raw_item);

            let mut wide_ptr: *mut u16 = ptr::null_mut();
            let hr = unsafe {
                ((*(*item.0).vtbl).GetDisplayName)(item.0, SIGDN_FILESYSPATH, &mut wide_ptr)
            };
            if hr < 0 || wide_ptr.is_null() {
                return Err(format!("Failed to read path for item {index} ({hr:#010x})"));
            }
            let wide_guard = WidePtrGuard(wide_ptr);
            let path = unsafe {
                let mut len = 0usize;
                while *wide_guard.0.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(wide_guard.0, len);
                PathBuf::from(OsString::from_wide(slice))
            };
            paths.push(path);
        }

        Ok((!paths.is_empty()).then_some(paths))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn file_picker_options_include_fos_nodereferencelinks() {
            let file_opts = file_dialog_options(0, false);
            assert_ne!(file_opts & FOS_NODEREFERENCELINKS, 0);
            assert_ne!(file_opts & FOS_FORCEFILESYSTEM, 0);
            assert_ne!(file_opts & FOS_ALLOWMULTISELECT, 0);
            assert_ne!(file_opts & FOS_PATHMUSTEXIST, 0);
            assert_ne!(file_opts & FOS_FILEMUSTEXIST, 0);
            assert_eq!(file_opts & FOS_PICKFOLDERS, 0);

            let folder_opts = file_dialog_options(0x0000_0008, true);
            assert_ne!(folder_opts & FOS_NODEREFERENCELINKS, 0);
            assert_ne!(folder_opts & FOS_PICKFOLDERS, 0);
            assert_ne!(folder_opts & 0x0000_0008, 0);
        }
    }
}
