//! Application state and background-worker logic for the zapg dialog.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender as Sender},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use zap::delete::DeleteOptions;
use zap::failure_report::{FailureReport, Method, RetryIdentities};
use zap::filter::FilterConfig;
use zap::journal::{self, JournalAction, PathOutcome};
use zap::settings::{DefaultMode, Language, Settings};
use zap::{batch, delete, path_utils, protect, size, stop};

use crate::MAX_THREADS;

pub type BatchCollectionResult = Option<(Vec<PathBuf>, Option<BatchSession>)>;
pub type BatchReceiver = Receiver<BatchCollectionResult>;

pub const PROGRESS_POLL_INTERVAL: Duration = Duration::from_millis(100);

pub struct BatchSession {
    pub paths_dir: PathBuf,
    pub lock_file: PathBuf,
    pub lock: Option<File>,
    pub last_path_count: usize,
    /// Set once the scope was handed over; `Drop` must not touch it then.
    pub released: bool,
}

impl BatchSession {
    /// Hand the scope over (see `batch::release_and_collect`) and return
    /// the paths that arrived in the meantime.
    pub fn release(mut self) -> io::Result<Vec<PathBuf>> {
        let rest =
            batch::try_release_and_collect(&self.paths_dir, &self.lock_file, self.lock.take());
        self.released = true;
        rest
    }
}

impl Drop for BatchSession {
    /// Dialog closed without running: free the scope and discard late
    /// arrivals instead of leaving them for an unrelated future session.
    fn drop(&mut self) {
        if !self.released {
            let _ =
                batch::try_release_and_collect(&self.paths_dir, &self.lock_file, self.lock.take());
        }
    }
}

#[derive(Clone)]
pub struct DeleteItem {
    pub path: PathBuf,
    pub state: ItemState,
    pub progress: Option<ProgressSnapshot>,
}

#[derive(Clone)]
pub enum ItemState {
    Pending,
    Running,
    Done,
    Failed(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgressSnapshot {
    pub position: u64,
    pub length: Option<u64>,
    pub message: String,
    /// Set for bulk file-root runs where `position`/`length` already track
    /// the *whole selection*, not a single item. The aggregate progress bar
    /// must use this fraction directly instead of weighting it per item.
    pub bulk: bool,
}

#[derive(Default)]
pub struct StatusCounts {
    pub pending: usize,
    pub running: usize,
    pub done: usize,
    pub failed: usize,
}

#[cfg(test)]
thread_local! {
    static DANGER_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn check_dangerous(path: &Path) -> bool {
    #[cfg(test)]
    DANGER_CHECKS.set(DANGER_CHECKS.get() + 1);
    protect::is_dangerous_target(path)
}

// Dropping the receiver also revokes the generation token. Stale work
// cannot publish to a later review, even for an identical selection.
struct RetryCheck {
    _generation: Arc<()>,
    result: Receiver<Vec<PathBuf>>,
    imported: bool,
}

fn verified_paths(mut report: FailureReport, cancelled: impl Fn() -> bool) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for entry in std::mem::take(&mut report.entries) {
        if cancelled() {
            return Vec::new();
        }
        if !entry.retry_candidate() || !seen.insert(entry.path.clone()) {
            continue;
        }
        report.entries.push(entry);
        paths.extend(report.retry_paths());
        report.entries.clear();
    }
    paths
}

fn cancelled(message: &str) -> bool {
    matches!(
        message.trim(),
        "cancelled by user" | "deletion cancelled" | "shred cancelled"
    )
}
pub enum WorkerEvent {
    RetryRejected,
    FailedSelection(FailureReport),
    Started(usize),
    BulkStarted(Vec<usize>),
    Progress(usize, ProgressSnapshot),
    Done(usize, Result<(), String>),
    BulkDone(Vec<(usize, Result<(), String>)>),
    /// Preview ("check only") result for one selected item.
    Previewed(size::TreeStats),
    Finished(Duration),
}

/// Per-root byte sizes computed by the background size thread. Used both for
/// the size badge (sum) and for byte-weighted progress/ETA: on mixed
/// selections (a few huge folders + many small files) weighting by bytes is
/// far more accurate than weighting every item equally.
///
/// The map and total are built once by the size thread so the per-frame
/// progress code does O(1) lookups instead of rebuilding an index and
/// re-summing thousands of entries on every repaint.
#[cfg_attr(windows, allow(dead_code))]
pub struct SizeSnapshot {
    pub by_path: std::collections::HashMap<PathBuf, size::TreeStats>,
    pub total: u64,
    /// Total entries (files, links, directories) across the selection.
    pub entries: u64,
}

pub type ItemSizes = Arc<Mutex<Option<SizeSnapshot>>>;

pub struct ZapApp {
    pub items: Vec<DeleteItem>,
    /// An Explorer worker's read-only result. This is deliberately separate
    /// from the mutable queue: opening a report cannot initiate an operation.
    pub failure_report: Option<FailureReport>,
    pub(crate) report_ack_pending: bool,
    pub manifest: Option<(PathBuf, Vec<PathBuf>)>,
    retry_check: Option<RetryCheck>,
    pub report_status: Option<String>,
    retry_report: Option<FailureReport>,
    observed_failures: Option<FailureReport>,
    pub threads_enabled: bool,
    pub threads_text: String,
    pub impact: zap::parallelism::Impact,
    pub dry_run: bool,
    /// Explicit --dry-run is a hard boundary, not a saved preference.
    pub preview_locked: bool,
    pub selection_changed: bool,
    /// Incomplete Explorer selections are never executable, even after a mode switch.
    pub(crate) selection_error: Option<String>,
    estimate_slot: Arc<Mutex<EstimateSlot>>,
    pub receiver: Option<Receiver<WorkerEvent>>,
    pub started_at: Option<Instant>,
    pub finished: Option<Duration>,
    /// Wall-clock moment the last run ended; drives the short success
    /// confirmation shown before the dialog closes itself.
    pub finished_at: Option<Instant>,
    pub total_size_calculating: bool,
    pub total_size: Arc<Mutex<Option<u64>>>,
    /// Generation guard prevents an obsolete background traversal from
    /// publishing results after the selection changed.
    pub size_generation: Arc<std::sync::atomic::AtomicU64>,
    /// Per-root sizes from the same background pass as `total_size`.
    pub item_sizes: ItemSizes,
    /// Time the current pause began (None while running normally).
    pub paused_at: Option<Instant>,
    /// Total time spent paused in this run — subtracted from elapsed so the
    /// ETA and the timer only count active work.
    pub paused_total: Duration,
    pub batch_session: Option<BatchSession>,
    /// What the last "check only" run found, summed over the selection.
    pub preview_total: size::TreeStats,
    pub last_batch_poll: Instant,
    pub has_dangerous_paths: bool,
    pub danger_confirmed: bool,
    pub recycle: bool,
    pub shred: bool,
    pub no_journal: bool,
    /// Bound to the main GPUI window, never to the draggable preview.
    #[cfg(windows)]
    pub taskbar: Option<crate::taskbar::TaskbarProgress>,

    /// Batch result receiver — window opens instantly, batch paths arrive
    /// asynchronously from the background collection thread.
    pub batch_collecting: Option<BatchReceiver>,
    /// Persisted settings as last saved.
    pub settings: Settings,
    /// Working copy edited on the settings screen.
    pub settings_draft: Settings,
    /// Test profile: use the real settings writer, but no registry, UAC or shell.
    #[cfg(test)]
    pub test_settings_path: Option<PathBuf>,
    /// Result of the last settings save: (message, is_error).
    pub settings_status: Option<(String, bool)>,
    pub screen: Screen,
    /// UI language, resolved from the settings (never `Auto`).
    pub lang: Language,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Main,
    Settings,
}

impl ZapApp {
    pub fn new(
        paths: Vec<PathBuf>,
        threads: Option<usize>,
        batch_session: Option<BatchSession>,
    ) -> Self {
        let mut paths = paths;
        let rejected = batch::validate_input(&paths).is_err();
        if rejected {
            paths.clear();
        }
        path_utils::dedup_paths(&mut paths);
        let has_dangerous = if paths.len() > 64 {
            let mut parent_cache: std::collections::HashMap<&Path, Option<PathBuf>> =
                std::collections::HashMap::new();
            paths.iter().any(|p| {
                if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
                    if std::fs::symlink_metadata(p)
                        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
                    {
                        let canon = parent_cache
                            .entry(parent)
                            .or_insert_with(|| protect::sanitize_path(parent).ok());
                        if let Some(ref cp) = canon {
                            return protect::is_protected_path(&cp.join(name));
                        }
                    }
                }
                check_dangerous(p)
            })
        } else {
            paths.iter().any(|p| check_dangerous(p))
        };

        let total_size = Arc::new(Mutex::new(None));
        let item_sizes: ItemSizes = Arc::new(Mutex::new(None));
        let size_generation = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let estimate_slot = Arc::new(Mutex::new(EstimateSlot::default()));
        let calculating = !paths.is_empty();
        if calculating {
            spawn_size_calculation(
                Arc::clone(&estimate_slot),
                Arc::clone(&total_size),
                Arc::clone(&item_sizes),
                Arc::clone(&size_generation),
                1,
                paths.clone(),
            );
        }

        Self {
            items: paths.into_iter().map(DeleteItem::pending).collect(),
            failure_report: None,
            report_ack_pending: false,
            manifest: None,
            retry_check: None,
            report_status: None,
            retry_report: None,
            observed_failures: None,
            threads_enabled: threads.is_some(),
            threads_text: threads
                .unwrap_or_else(|| {
                    zap::parallelism::worker_count_for(None, zap::parallelism::Impact::Balanced)
                })
                .to_string(),
            impact: zap::parallelism::Impact::Balanced,
            dry_run: false,
            preview_locked: false,
            selection_changed: false,
            selection_error: rejected.then(|| selection_problem(Language::English)),
            estimate_slot,
            recycle: false,
            shred: false,
            no_journal: false,
            #[cfg(windows)]
            taskbar: None,

            receiver: None,
            started_at: None,
            finished: None,
            finished_at: None,
            total_size_calculating: calculating,
            total_size,
            size_generation,
            item_sizes,
            paused_at: None,
            paused_total: Duration::ZERO,
            batch_session,
            preview_total: size::TreeStats::default(),
            last_batch_poll: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
            has_dangerous_paths: has_dangerous,
            danger_confirmed: false,
            batch_collecting: None,
            settings: Settings::default(),
            settings_draft: Settings::default(),
            #[cfg(test)]
            test_settings_path: None,
            settings_status: None,
            screen: Screen::Main,
            lang: Language::English,
        }
    }

    /// Adopt persisted settings: language, preselected mode and run options.
    /// Command-line flags applied afterwards still win.
    pub fn apply_settings(&mut self, settings: Settings) {
        self.lang = settings.language.resolve();
        if self.selection_error.is_some() {
            self.selection_error = Some(selection_problem(self.lang));
        }
        self.impact = settings.impact;
        if !self.is_running() && self.started_at.is_none() {
            self.recycle = settings.default_mode == DefaultMode::Recycle;
            self.shred = settings.default_mode == DefaultMode::Shred;
            self.no_journal = !settings.journal;
            self.threads_enabled = settings.threads.is_some();
            if let Some(threads) = settings.threads {
                self.threads_enabled = true;
                self.threads_text = threads.to_string();
            }
        }
        self.settings_draft = settings.clone();
        self.settings = settings;
    }

    pub fn receive_report(&mut self, report: FailureReport) {
        self.clear_items();
        self.failure_report = Some(report);
        self.report_ack_pending = true;
        self.screen = Screen::Main;
    }
    pub fn acknowledge_report(&mut self) {
        if self.failure_report.is_some() && std::mem::take(&mut self.report_ack_pending) {
            #[cfg(not(test))]
            zap::failure_report::acknowledge();
        }
    }
    pub fn report_locked(&self) -> bool {
        self.retry_report.is_some()
    }
    pub fn dismiss_report(&mut self) {
        self.failure_report = None;
        self.report_ack_pending = false;
        self.clear_items();
    }
    pub fn review_report_failures(&mut self) -> bool {
        if self.is_running() || !self.items.is_empty() {
            return false;
        }
        self.begin_retry_check(true)
    }
    pub fn checking_retry(&self) -> bool {
        self.retry_check.is_some()
    }
    fn begin_retry_check(&mut self, imported: bool) -> bool {
        if self.checking_retry() || self.preview_locked {
            return false;
        }
        let source = if imported {
            self.failure_report.as_ref()
        } else {
            self.retry_report
                .as_ref()
                .or(self.observed_failures.as_ref())
        };
        let Some(report) = source.filter(|r| r.retry_candidates() > 0).cloned() else {
            self.no_retry();
            return false;
        };
        let (tx, result) = mpsc::channel();
        let generation = Arc::new(());
        let token = Arc::downgrade(&generation);
        self.retry_check = Some(RetryCheck {
            _generation: generation,
            result,
            imported,
        });
        self.report_status =
            Some(crate::i18n::pick(self.lang, "Checking failed files…", "Проверка файлов…").into());
        let _ = thread::Builder::new()
            .name("zap-retry-review".into())
            .spawn(move || {
                let _ = tx.send(verified_paths(report, || token.strong_count() == 0));
            });
        true
    }
    fn no_retry(&mut self) {
        self.report_status = Some(
            crate::i18n::pick(
                self.lang,
                "Nothing can be retried safely. Check the paths and select the files again.",
                "Нет файлов для безопасного повтора. Проверьте пути и выберите файлы заново.",
            )
            .into(),
        );
    }
    fn poll_retry_check(&mut self) {
        let Some(check) = &self.retry_check else {
            return;
        };
        let paths = match check.result.try_recv() {
            Ok(paths) => paths,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(_) => Vec::new(),
        };
        let imported = check.imported;
        self.retry_check = None;
        if paths.is_empty() {
            self.no_retry();
            return;
        }
        if !imported {
            let eligible: std::collections::HashSet<_> = paths.into_iter().collect();
            let mut failed = self.failed_paths();
            failed.retain(|p| eligible.contains(p));
            self.install_failed(failed);
            return;
        }
        let Some(report) = self.failure_report.take() else {
            return;
        };
        let removed = report.entries.len().saturating_sub(paths.len());
        self.report_status = Some(format!(
            "{}: {}. {}: {}.",
            crate::i18n::pick(self.lang, "For review", "На проверку"),
            paths.len(),
            crate::i18n::pick(self.lang, "Excluded", "Исключено"),
            removed
        ));
        self.items = paths.into_iter().map(DeleteItem::pending).collect();
        self.danger_confirmed = false;
        self.has_dangerous_paths = false;
        self.dry_run = false;
        self.preview_locked = false;
        self.recycle = report.method == Method::Recycle;
        self.shred = report.method == Method::Shred;
        self.impact = report.impact;
        self.no_journal = report.no_journal;
        self.threads_enabled = report.threads.is_some();
        if let Some(n) = report.threads {
            self.threads_text = n.to_string();
        }
        self.retry_report = Some(report);
        self.recalculate_total_size();
    }
    // Never allow a worker report to expand the selection, change modes,
    // or silently pick a different object that replaced a failed path.
    fn revalidate_retry(&mut self) -> bool {
        let Some(report) = &self.retry_report else {
            return true;
        };

        if self.dry_run
            || self.recycle != (report.method == Method::Recycle)
            || self.shred != (report.method == Method::Shred)
            || self.no_journal != report.no_journal
            || self.impact != report.impact
            || self.parsed_threads() != report.threads
        {
            self.failure_report = self.retry_report.take();
            self.clear_items();
            self.report_status=Some(crate::i18n::pick(self.lang,
                "A target or option changed. Nothing was restarted. Review the remaining files.",
                "Цель или режим изменились. Повтор не запущен. Проверьте оставшиеся файлы.").into());
            return false;
        }
        true
    }
    pub fn open_settings(&mut self) {
        if self.checking_retry() || self.failure_report.is_some() || self.report_locked() {
            return;
        }
        self.settings_draft = self.settings.clone();
        self.settings_status = None;
        self.screen = Screen::Settings;
    }

    /// Persist the draft and re-register the Explorer menu to match it.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn save_settings(&mut self) {
        self.save_settings_immediate(
            self.settings.menu != self.settings_draft.menu
                || self.settings.language != self.settings_draft.language
                || self
                    .settings_status
                    .as_ref()
                    .is_some_and(|(_, error)| *error),
        );
    }

    /// Persist the draft immediately (used by auto-saving settings UI).
    /// Only re-registers Explorer menu keys when `update_menu` is true.
    pub fn save_settings_immediate(&mut self, update_menu: bool) {
        let draft = self.settings_draft.clone();
        let update_menu = update_menu
            || self.settings.menu != draft.menu
            || self.settings.language != draft.language;
        #[cfg(test)]
        let test_path = self.test_settings_path.as_deref();
        #[cfg(not(test))]
        let test_path: Option<&std::path::Path> = None;
        let save = test_path.map_or_else(|| draft.save(), |path| draft.save_to(path));
        if let Err(err) = save {
            self.settings_status = Some((err.to_string(), true));
            return;
        }
        #[cfg(windows)]
        let menu = if update_menu && test_path.is_none() {
            zap::context_menu::MenuTargets::beside_current_exe()
                .and_then(|targets| zap::context_menu::apply(&draft, &targets))
        } else {
            Ok(())
        };
        #[cfg(not(windows))]
        let menu: io::Result<()> = {
            let _ = update_menu;
            Ok(())
        };
        self.finish_settings_save(draft, menu);
    }
    fn finish_settings_save(&mut self, draft: Settings, menu: io::Result<()>) {
        let lang = draft.language.resolve();
        #[cfg(test)]
        let test_path = self.test_settings_path.as_deref();
        #[cfg(not(test))]
        let test_path: Option<&std::path::Path> = None;
        self.settings_status = Some(match menu {
            Ok(()) => (
                crate::i18n::pick(lang, "Settings saved.", "Настройки сохранены.").to_owned(),
                false,
            ),
            Err(err) => {
                let restore = test_path
                    .map_or_else(|| self.settings.save(), |path| self.settings.save_to(path));
                let message = match restore {
                    Ok(()) => err.to_string(),
                    Err(e) => format!(
                        "{err}; {}: {e}",
                        crate::i18n::pick(
                            self.lang,
                            "Settings restore failed",
                            "Ошибка восстановления настроек"
                        )
                    ),
                };
                self.settings_status = Some((message, true));
                return;
            }
        });
        self.apply_saved_settings(draft);
    }

    // Changing language or Explorer integration must never turn a queued
    // Recycle Bin operation into a permanent deletion (or lose CLI overrides).
    fn apply_saved_settings(&mut self, draft: Settings) {
        let mode = (self.recycle, self.shred);
        let old = self.settings.clone();
        let preserve_mode = !self.items.is_empty() || old.default_mode == draft.default_mode;
        let no_journal = self.no_journal;
        let impact = self.impact;
        let threads = (self.threads_enabled, self.threads_text.clone());
        self.apply_settings(draft);
        if preserve_mode {
            (self.recycle, self.shred) = mode;
        }
        if old.journal == self.settings.journal {
            self.no_journal = no_journal;
        }
        if old.impact == self.settings.impact {
            self.impact = impact;
        }
        if old.threads == self.settings.threads {
            (self.threads_enabled, self.threads_text) = threads;
        }
    }

    /// Exercise the four supported choices in the controller test.
    #[cfg(test)]
    pub fn cycle_mode(&mut self) {
        if self.is_running() || self.preview_locked || self.finished.is_some() {
            return;
        }
        self.danger_confirmed = false;
        (self.dry_run, self.recycle, self.shred) = if self.dry_run {
            (false, true, false)
        } else if self.recycle {
            (false, false, false)
        } else if self.shred {
            (true, false, false)
        } else {
            (false, false, true)
        };
    }

    /// Clear all queued/finished items when idle.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn clear_items(&mut self) {
        if self.is_running() {
            return;
        }
        self.size_generation.fetch_add(1, Ordering::AcqRel);
        self.total_size_calculating = false;
        self.retry_check = None;
        self.manifest = None;
        self.items.clear();
        self.observed_failures = None;
        if self.retry_report.take().is_some() {
            let defaults = self.settings.clone();
            self.started_at = None;
            self.apply_settings(defaults);
        }
        self.report_status = None;
        self.selection_error = None;
        self.selection_changed = false;
        self.batch_session = None;
        self.batch_collecting = None;
        self.finished = None;
        self.finished_at = None;
        self.started_at = None;
        self.has_dangerous_paths = false;
        self.danger_confirmed = false;
        self.preview_total = size::TreeStats::default();
        if let Ok(mut total) = self.total_size.lock() {
            *total = None;
        }
        if let Ok(mut sizes) = self.item_sizes.lock() {
            *sizes = None;
        }
    }

    /// Show the same targets for a fresh, explicit choice after a preview.
    pub fn review_preview(&mut self) {
        if !self.dry_run || self.is_running() || self.finished.is_none() {
            return;
        }
        self.reset_result();
        self.recalculate_total_size();
    }

    fn reset_result(&mut self) {
        self.finished = None;
        self.finished_at = None;
        self.started_at = None;
        self.preview_total = size::TreeStats::default();
        self.danger_confirmed = false;
        for item in &mut self.items {
            item.state = ItemState::Pending;
            item.progress = None;
        }
    }

    /// Stage only failed paths for review. Never restart a deletion from a result click.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn retry_failed_in_place(&mut self) -> bool {
        if self.is_running() || self.finished.is_none() {
            return false;
        }
        if !self.dry_run {
            return self.begin_retry_check(false);
        }
        self.install_failed(self.failed_paths())
    }
    fn install_failed(&mut self, failed: Vec<PathBuf>) -> bool {
        if failed.is_empty() {
            self.report_status=Some(crate::i18n::pick(self.lang,
              "No unchanged file can be retried. Check the paths and select the remaining files again.",
              "Для повтора нет неизменённых файлов. Проверьте пути и выберите оставшиеся файлы заново.").to_owned());
            return false;
        }
        if !self.dry_run && self.retry_report.is_none() {
            self.retry_report = self.observed_failures.take();
        }
        self.items = failed.into_iter().map(DeleteItem::pending).collect();
        self.reset_result();
        self.has_dangerous_paths =
            !self.report_locked() && self.items.iter().any(|item| check_dangerous(&item.path));
        self.selection_changed = false;
        self.report_status = Some(format!(
            "{}: {}",
            crate::i18n::pick(self.lang, "For review", "На проверку"),
            self.items.len()
        ));
        self.recalculate_total_size();
        true
    }

    /// Open the operation journal in the default text viewer. Reports in
    /// the settings status line when there is nothing to show yet.
    pub fn open_journal(&mut self, lang: Language) {
        #[cfg(test)]
        if self.test_settings_path.is_some() {
            self.settings_status = Some((
                crate::i18n::pick(lang, "The journal is empty so far.", "Журнал пока пуст.")
                    .to_owned(),
                false,
            ));
            return;
        }
        let path = journal::journal_path();
        if !path.exists() {
            self.settings_status = Some((
                crate::i18n::pick(lang, "The journal is empty so far.", "Журнал пока пуст.")
                    .to_owned(),
                false,
            ));
            return;
        }
        // `explorer <file>` opens it with the associated application.
        if let Err(err) = std::process::Command::new("explorer").arg(&path).spawn() {
            self.settings_status = Some((err.to_string(), true));
        }
    }

    /// Open Windows' own Recycle Bin so users can inspect, restore, or empty
    /// items without Zap ever bypassing the shell's recovery rules.
    #[cfg(windows)]
    pub fn open_recycle_bin(&mut self, lang: Language) {
        match zap::recycle::open_recycle_bin() {
            Ok(()) => {
                self.settings_status = Some((
                    crate::i18n::pick(
                        lang,
                        "Recycle Bin opened in Explorer.",
                        "Корзина открыта в Проводнике.",
                    )
                    .to_owned(),
                    false,
                ));
            }
            Err(err) => {
                self.settings_status = Some((
                    format!(
                        "{}: {err}",
                        crate::i18n::pick(
                            lang,
                            "Could not open the Recycle Bin",
                            "Не удалось открыть корзину",
                        )
                    ),
                    true,
                ));
            }
        }
    }

    /// Create app with batch results arriving asynchronously — window opens
    /// instantly while batch paths are still being collected.
    pub fn new_collecting(
        initial_paths: Vec<PathBuf>,
        threads: Option<usize>,
        batch_session: Option<BatchSession>,
        batch_rx: BatchReceiver,
    ) -> Self {
        let mut app = Self::new(initial_paths, threads, batch_session);
        app.batch_collecting = Some(batch_rx);
        app
    }

    /// Poll the batch background thread for results. Called every frame until
    /// the batch session is established or fails.
    pub fn poll_batch_collection(&mut self) {
        let batch_rx = match self.batch_collecting.take() {
            Some(rx) => rx,
            None => return,
        };
        match batch_rx.try_recv() {
            Ok(Some((mut paths, session))) => {
                // The leader's paths also appear in the first manifest. Verify
                // that packet as received, then charge only genuinely new rows
                // to the combined budget. A 4096-root packet is not 8192 roots.
                if batch::validate_input(&paths).is_err() {
                    self.reject_incomplete_selection();
                    return;
                }
                let shown: std::collections::HashSet<&Path> =
                    self.items.iter().map(|item| item.path.as_path()).collect();
                paths.retain(|path| !shown.contains(path.as_path()));
                drop(shown);
                // Merge instead of replacing: our own paths may have been
                // claimed by an older leader, and must stay visible anyway.
                // `add_paths` also re-arms the danger confirmation.
                self.add_paths(paths);
                if self.selection_error.is_none() {
                    self.batch_session = session;
                    self.recalculate_total_size();
                }
            }
            Ok(None) => {
                self.reject_incomplete_selection();
            }
            Err(mpsc::TryRecvError::Empty) => {
                // Not ready yet — put the receiver back
                self.batch_collecting = Some(batch_rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.reject_incomplete_selection();
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.receiver.is_some()
    }

    pub fn is_paused(&self) -> bool {
        self.is_running() && stop::is_paused()
    }

    /// Toggle pause/resume for the active run, tracking paused time so the
    /// elapsed timer and ETA only count active work.
    pub fn toggle_pause(&mut self) {
        if !self.is_running() {
            return;
        }
        if stop::is_paused() {
            stop::request_resume();
            if let Some(at) = self.paused_at.take() {
                self.paused_total += at.elapsed();
            }
        } else {
            stop::request_pause();
            self.paused_at = Some(Instant::now());
        }
    }

    /// Elapsed active time of the current/last run, excluding pauses.
    pub fn active_elapsed(&self) -> Option<Duration> {
        if let Some(done) = self.finished {
            return Some(done);
        }
        let raw = self.started_at?.elapsed();
        let paused = self.paused_total + self.paused_at.map(|at| at.elapsed()).unwrap_or_default();
        Some(raw.saturating_sub(paused))
    }

    pub fn thread_error(&self) -> Option<&'static str> {
        if !self.threads_enabled {
            return None;
        }
        match self.threads_text.parse::<usize>() {
            Ok(v) if (1..=MAX_THREADS).contains(&v) => None,
            _ => Some("Thread limit must be between 1 and 64."),
        }
    }

    pub fn parsed_threads(&self) -> Option<usize> {
        if self.thread_error().is_some() || !self.threads_enabled {
            None
        } else {
            self.threads_text.parse::<usize>().ok()
        }
    }

    pub fn can_start(&self) -> bool {
        self.failure_report.is_none()
            && self.selection_error.is_none()
            && !self.is_running()
            && self.finished.is_none()
            && self.batch_collecting.is_none()
            && !self.items.is_empty()
            && self.thread_error().is_none()
            && (!self.preview_locked || self.dry_run)
            && (cfg!(windows) || !self.recycle || self.dry_run)
            && (self.dry_run || !self.has_dangerous_paths || self.danger_confirmed)
    }

    pub fn start(&mut self) {
        if !self.can_start() || !self.revalidate_retry() {
            return;
        }
        let reviewed_count = self.items.len();
        self.finalize_batch_session();
        if self.selection_error.is_some() {
            return;
        }
        if self.items.len() != reviewed_count {
            // The user approved the visible selection, not late Explorer arrivals.
            self.selection_changed = true;
            return;
        }
        let roots: Vec<_> = self.items.iter().map(|item| item.path.clone()).collect();
        if path_utils::reject_overlapping_roots(&roots).is_err() {
            self.report_status = Some(
                crate::i18n::pick(
                    self.lang,
                    "Select a folder or its contents, not both. Remove overlapping items.",
                    "Выберите папку или её содержимое. Удалите пересекающиеся пути из списка.",
                )
                .into(),
            );
            return;
        }
        if !self.dry_run {
            if let Some((path, expected)) = self.manifest.take() {
                if batch::consume_manifest(&path, &expected).is_err() {
                    self.reject_incomplete_selection();
                    return;
                }
            }
        }
        self.selection_changed = false;
        // Clear any stop/pause request left over from a previous run.
        stop::reset();
        self.paused_at = None;
        self.paused_total = Duration::ZERO;
        // Cancel the optional size estimate before an explicit preview or
        // deletion competes with it for disk bandwidth.
        self.size_generation.fetch_add(1, Ordering::AcqRel);
        self.total_size_calculating = false;
        let indexed_paths: Vec<(usize, PathBuf)> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| (i, item.path.clone()))
            .collect();
        let threads = self.parsed_threads();
        let impact = self.impact;
        let dry_run = self.dry_run;
        let recycle = self.recycle;
        let shred = self.shred;
        let allow_dangerous = dry_run || self.danger_confirmed;
        let no_journal = self.no_journal;
        // Bound GUI backpressure. A full queue blocks lifecycle events but skips
        // replaceable progress, never a terminal result or failure report.
        let (sender, receiver) = mpsc::sync_channel(256);
        self.observed_failures = None;
        self.receiver = Some(receiver);
        self.started_at = Some(Instant::now());
        self.finished = None;
        self.finished_at = None;
        for item in &mut self.items {
            item.state = ItemState::Pending;
            item.progress = None;
        }
        self.preview_total = size::TreeStats::default();
        // A failed spawn drops the sender, taking the same safe route
        // as an unexpected worker disconnect instead of panicking the GUI.
        let retry = self.retry_report.clone();
        let _worker = thread::Builder::new()
            .name("zap-worker".into())
            .spawn(move || {
                zap::process_priority::apply(impact);
                // Partitioning, bulk and directory work share this single pool.
                // No hidden global Rayon pool on a high-core workstation and
                // no second pool for an explicit --threads override.
                let Ok(pool) = zap::parallelism::deletion_pool(threads, impact) else {
                    // Disconnect is reported as failure, never silent success.
                    return;
                };
                pool.install(move || {
                    let start = Instant::now();
                    // Capture identities on the worker, before the very first operation.
                    // Large trees and paths without identity remain read-only on error.
                    let mut ids = RetryIdentities::default();
                    if !dry_run && indexed_paths.len() <= 4096 {
                        for (_, path) in &indexed_paths {
                            if stop::is_stop_requested() {
                                break;
                            }
                            ids.capture(std::slice::from_ref(path));
                        }
                    }
                    let mut retry_entries = std::collections::HashMap::new();
                    let mut retry = retry;
                    if let Some(report) = retry.as_mut() {
                        let eligible: std::collections::HashSet<_> =
                            verified_paths(report.clone(), stop::is_stop_requested)
                                .into_iter()
                                .map(PathBuf::into_os_string)
                                .collect();
                        if indexed_paths
                            .iter()
                            .any(|(_, p)| !eligible.contains(p.as_os_str()))
                        {
                            let _ = sender.send(WorkerEvent::RetryRejected);
                            return;
                        }
                        for entry in std::mem::take(&mut report.entries) {
                            if entry.retry_candidate() {
                                retry_entries.entry(entry.path.clone()).or_insert(entry);
                            }
                        }
                    }
                    let mut outcomes: Vec<PathOutcome> = Vec::with_capacity(indexed_paths.len());
                    let handled_bulk = if retry.is_none()
                        && !dry_run
                        && !recycle
                        && indexed_paths.len() >= 2
                    {
                        run_mixed_bulk_gui(&indexed_paths, impact, shred, allow_dangerous, &sender)
                    } else {
                        None
                    };

                    if let Some(bulk_outcomes) = handled_bulk {
                        outcomes = bulk_outcomes;
                    } else {
                        for (idx, path) in indexed_paths {
                            // Stop button: skip everything not yet started. The item
                            // currently being deleted aborts via the same flag inside
                            // delete_path.
                            if stop::is_stop_requested() {
                                let _ = sender.send(WorkerEvent::Done(
                                    idx,
                                    Err("cancelled by user".to_owned()),
                                ));
                                outcomes.push((path, Some("cancelled by user".to_owned())));
                                continue;
                            }
                            let _ = sender.send(WorkerEvent::Started(idx));
                            // The queue check is all-or-nothing, but earlier operations may
                            // have taken time. Recheck the individual identity at dispatch too.
                            let changed = retry.as_mut().is_some_and(|report| {
                                report.entries.clear();
                                report.entries.extend(retry_entries.remove(&path));
                                report.retry_paths().is_empty()
                            });
                            let result = if changed {
                                Err(io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "Retry target changed",
                                ))
                            } else if dry_run {
                                // Same validation as the real run; nothing changes.
                                delete::preview_path(
                                    &path,
                                    &FilterConfig::default(),
                                    allow_dangerous,
                                )
                                .map(|stats| {
                                    let _ = sender.send(WorkerEvent::Previewed(stats));
                                })
                            } else {
                                run_delete_path(
                                    idx,
                                    &path,
                                    None,
                                    impact,
                                    recycle,
                                    shred,
                                    allow_dangerous,
                                    &sender,
                                )
                            };
                            let result = normalize_worker_result(result, dry_run);
                            outcomes.push((path, result.as_ref().err().cloned()));
                            let _ = sender.send(WorkerEvent::Done(idx, result));
                        }
                    }
                    // Record the run in the operation journal (audit trail). A dry
                    // run changes nothing on disk, so it is not journaled.
                    if !dry_run && !no_journal && !journal::is_disabled_by_env() {
                        let action = if recycle {
                            JournalAction::Recycle
                        } else if shred {
                            JournalAction::Shred
                        } else {
                            JournalAction::Delete
                        };
                        let _ = if outcomes.len() >= 64 {
                            journal::record_compact(action, &outcomes)
                        } else {
                            journal::record(action, &outcomes)
                        };
                    }
                    if !dry_run
                        && outcomes
                            .iter()
                            .any(|(_, err)| err.as_deref().is_some_and(|e| !cancelled(e)))
                    {
                        let done = outcomes.iter().filter(|(_, e)| e.is_none()).count() as u64;
                        let skipped = outcomes
                            .iter()
                            .filter(|(_, e)| e.as_deref().is_some_and(cancelled))
                            .count() as u64;
                        let errors = outcomes.into_iter().filter_map(|(path, error)| {
                            error.filter(|e| !cancelled(e)).map(|e| (path, e))
                        });
                        let mut report = FailureReport::from_failures(
                            if recycle {
                                Method::Recycle
                            } else if shred {
                                Method::Shred
                            } else {
                                Method::Delete
                            },
                            done,
                            skipped,
                            errors,
                        )
                        .with_identities(ids);
                        report.no_journal = no_journal;
                        report.impact = impact;
                        report.threads = threads;
                        let _ = sender.send(WorkerEvent::FailedSelection(report));
                    }
                    let _ = sender.send(WorkerEvent::Finished(start.elapsed()));
                });
            });
    }

    pub fn poll_events(&mut self) {
        self.poll_retry_check();
        // A missing/changed path or OS thread limit can make the optional
        // estimate unavailable. Stop animating without showing a false zero.
        if self.total_size_calculating
            && self
                .estimate_slot
                .lock()
                .is_ok_and(|q| !q.running && q.pending.is_none())
        {
            self.total_size_calculating = false;
        }
        let mut events = Vec::new();
        let mut clear_receiver = false;
        let mut worker_died = false;
        if let Some(receiver) = &self.receiver {
            // Bound work per frame so a burst from bulk deletion cannot freeze
            // rendering for seconds. Remaining events stay queued for the next
            // 100-ms repaint; terminal events are never discarded.
            const MAX_EVENTS_PER_FRAME: usize = 256;
            for _ in 0..MAX_EVENTS_PER_FRAME {
                match receiver.try_recv() {
                    Ok(event) => events.push(event),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        worker_died = true;
                        break;
                    }
                }
            }
        }
        for event in events {
            match event {
                WorkerEvent::RetryRejected => {
                    self.receiver = None;
                    self.failure_report = self.retry_report.take();
                    self.clear_items();
                    self.no_retry();
                    return;
                }
                WorkerEvent::FailedSelection(report) => self.observed_failures = Some(report),
                WorkerEvent::Started(idx) => {
                    if let Some(item) = self.items.get_mut(idx) {
                        item.state = ItemState::Running;
                    }
                }
                WorkerEvent::BulkStarted(indices) => {
                    for idx in indices {
                        if let Some(item) = self.items.get_mut(idx) {
                            item.state = ItemState::Running;
                        }
                    }
                }
                WorkerEvent::Progress(idx, p) => {
                    if let Some(item) = self.items.get_mut(idx) {
                        item.progress = Some(p);
                    }
                }
                WorkerEvent::Previewed(stats) => self.preview_total += stats,
                WorkerEvent::Done(idx, res) => {
                    if let Some(item) = self.items.get_mut(idx) {
                        item.state = match res {
                            Ok(()) => ItemState::Done,
                            Err(err) => ItemState::Failed(err),
                        };
                        item.progress = None;
                    }
                }
                WorkerEvent::BulkDone(batch) => {
                    for (idx, res) in batch {
                        if let Some(item) = self.items.get_mut(idx) {
                            item.state = match res {
                                Ok(()) => ItemState::Done,
                                Err(err) => ItemState::Failed(err),
                            };
                            item.progress = None;
                        }
                    }
                }
                WorkerEvent::Finished(duration) => {
                    // A missing terminal callback is not success. Preserve
                    // cancellation vs errors for the results and retry controls.
                    for item in &mut self.items {
                        if matches!(item.state, ItemState::Pending | ItemState::Running) {
                            item.state = ItemState::Failed(
                                if stop::is_stop_requested() {
                                    "cancelled by user"
                                } else {
                                    "worker stopped unexpectedly"
                                }
                                .to_owned(),
                            );
                            item.progress = None;
                        }
                    }
                    // Report active time only: pauses are not deletion work.
                    if let Some(at) = self.paused_at.take() {
                        self.paused_total += at.elapsed();
                    }
                    stop::request_resume();
                    self.finished = Some(duration.saturating_sub(self.paused_total));
                    self.finished_at = Some(Instant::now());
                    clear_receiver = true;
                }
            }
        }
        // The worker channel disconnected without a Finished event (worker
        // thread panicked). Without this the dialog would spin forever.
        if worker_died && self.finished.is_none() {
            for item in &mut self.items {
                if matches!(item.state, ItemState::Pending | ItemState::Running) {
                    item.state = ItemState::Failed("worker stopped unexpectedly".to_owned());
                    item.progress = None;
                }
            }
            self.finished = Some(self.started_at.map(|s| s.elapsed()).unwrap_or_default());
            self.finished_at = Some(Instant::now());
            clear_receiver = true;
        }
        if clear_receiver {
            self.receiver = None;
        }
    }

    /// Mirror run progress onto the Windows taskbar button. Called every
    /// frame from `update` (UI thread). `fraction` is the same aggregate
    /// value the in-window progress bar shows.
    #[cfg(windows)]
    pub fn update_taskbar(&mut self, fraction: f32, counts: &StatusCounts) {
        let Some(taskbar) = &self.taskbar else { return };
        if !self.settings.status.taskbar_progress {
            taskbar.clear();
        } else if self.is_running() {
            taskbar.running(Some(fraction), self.is_paused());
        } else if self.finished.is_some() && counts.failed > 0 {
            taskbar.set_error();
        } else {
            taskbar.clear();
        }
    }

    /// Plain-text list of failed paths and their errors, for the clipboard.
    pub fn failure_report(&self) -> String {
        self.items
            .iter()
            .filter_map(|item| match &item.state {
                ItemState::Failed(err) => Some(format!(
                    "{}\n  {}",
                    item.path.display(),
                    crate::i18n::localize_error(err, self.lang)
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Paths that failed for a reason other than cancellation.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn failed_paths(&self) -> Vec<PathBuf> {
        self.items
            .iter()
            .filter(|item| matches!(&item.state, ItemState::Failed(err) if !cancelled(err)))
            .map(|item| item.path.clone())
            .collect()
    }

    /// Relaunch zapg elevated (UAC prompt) with only the failed paths and
    /// the same mode. Zap runs unelevated by default so drag & drop works
    /// and Explorer actions need no prompt; elevation is opt-in, per run.
    #[cfg(windows)]
    pub fn retry_failed_elevated(&self) -> io::Result<()> {
        let Some(report) = self.observed_failures.as_ref().filter(|r| {
            !self.report_locked()
                && !self.dry_run
                && !self.preview_locked
                && !self.is_running()
                && !self.checking_retry()
                && self.finished.is_some()
                && r.retry_candidates() > 0
        }) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                crate::i18n::pick(
                    self.lang,
                    "No failed deletion to retry.",
                    "Нет неудачных удалений для повтора.",
                ),
            ));
        };
        let arg = crate::retry_handoff::encode(report)?;
        elevation::run_elevated(&std::env::current_exe()?, &arg)
    }

    /// Remove one item from the selection before a run starts.
    pub fn remove_item(&mut self, index: usize) {
        if self.is_running() || index >= self.items.len() {
            return;
        }
        self.retry_check = None;
        self.items.remove(index);
        if self.items.is_empty() && self.report_locked() {
            self.clear_items();
            return;
        }
        self.danger_confirmed = false;
        self.finished = None;
        self.finished_at = None;
        self.started_at = None;
        self.has_dangerous_paths =
            !self.report_locked() && self.items.iter().any(|item| check_dangerous(&item.path));
        self.recalculate_total_size();
    }

    pub fn status_counts(&self) -> StatusCounts {
        let mut counts = StatusCounts::default();
        for item in &self.items {
            match item.state {
                ItemState::Pending => counts.pending += 1,
                ItemState::Running => counts.running += 1,
                ItemState::Done => counts.done += 1,
                ItemState::Failed(_) => counts.failed += 1,
            }
        }
        counts
    }

    /// Aggregate the worker's real progress rather than treating every root as
    /// one instant-completing unit. Bulk snapshots already represent the whole
    /// selection; ordinary snapshots contribute their current fraction.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn progress_fraction(&self) -> Option<f32> {
        if self.items.is_empty() {
            return None;
        }
        let total = self.items.len() as f32;
        // A single bulk snapshot describes a whole subset, not just the
        // one row carrying the progress message. Include any other roots.
        if let Some(snapshot) = self
            .items
            .iter()
            .filter_map(|item| item.progress.as_ref())
            .find(|snapshot| snapshot.bulk)
        {
            let done = self
                .items
                .iter()
                .filter(|item| matches!(item.state, ItemState::Done | ItemState::Failed(_)))
                .count();
            let in_progress = snapshot.position.min(snapshot.length.unwrap_or(0));
            return Some(((done as f32 + in_progress as f32) / total).clamp(0.0, 1.0));
        }
        let completed = self
            .items
            .iter()
            .map(|item| match item.state {
                ItemState::Done | ItemState::Failed(_) => 1.0,
                ItemState::Running => item
                    .progress
                    .as_ref()
                    .and_then(|p| {
                        p.length
                            .filter(|length| *length > 0)
                            .map(|length| p.position as f32 / length as f32)
                    })
                    .unwrap_or(0.0)
                    .clamp(0.0, 1.0),
                ItemState::Pending => 0.0,
            })
            .sum::<f32>();
        Some((completed / total).clamp(0.0, 1.0))
    }

    pub fn poll_batch_session(&mut self) {
        if self.last_batch_poll.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_batch_poll = Instant::now();
        // Extract paths_dir early — we can't borrow self while session is borrowed.
        let paths_dir = match &self.batch_session {
            Some(s) => s.paths_dir.clone(),
            None => return,
        };
        if self.is_running() || self.finished.is_some() {
            return;
        }
        // Touch lock through a re-borrow
        if let Some(ref mut session) = self.batch_session {
            if let Some(ref mut lock) = session.lock {
                batch::touch_lock(lock);
            }
        }
        let changed = self.add_batch_paths_from(&paths_dir);
        if let Some(ref mut session) = self.batch_session {
            session.last_path_count = self.items.len();
        }
        if changed {
            self.recalculate_total_size();
        }
    }

    /// Called when a run starts. Releases the batch scope right away, so
    /// Explorer launches during the run open their own dialog instead of
    /// handing paths to a session that no longer accepts them.
    pub fn finalize_batch_session(&mut self) {
        let Some(session) = self.batch_session.take() else {
            return;
        };
        // Never wait for batch quiet on the UI thread. Regular throttled polls
        // have already collected committed files; one final claim suffices.
        match session.release() {
            Ok(paths) => {
                if self.add_paths(paths) {
                    self.recalculate_total_size();
                }
            }
            Err(_) => self.reject_incomplete_selection(),
        }
    }

    fn add_batch_paths_from(&mut self, paths_dir: &Path) -> bool {
        match batch::try_read_batch_paths(paths_dir) {
            Ok(paths) => self.add_paths(paths),
            Err(_) => {
                self.reject_incomplete_selection();
                false
            }
        }
    }

    fn reject_incomplete_selection(&mut self) {
        self.selection_error = Some(selection_problem(self.lang));
        self.danger_confirmed = false;
        self.batch_collecting = None;
        self.batch_session = None;
        self.size_generation.fetch_add(1, Ordering::AcqRel);
        self.total_size_calculating = false;
    }

    /// Append paths not yet in the selection. Returns whether any was new.
    fn add_paths(&mut self, mut paths: Vec<PathBuf>) -> bool {
        if self.selection_error.is_some() || paths.is_empty() {
            return false;
        }
        if batch::validate_input(&paths).is_err() {
            self.reject_incomplete_selection();
            return false;
        }
        path_utils::dedup_paths(&mut paths);
        // Batch sessions can stream thousands of paths across polls; a
        // linear scan per candidate would be quadratic. Dedup via HashSet.
        let existing: std::collections::HashSet<&Path> =
            self.items.iter().map(|item| item.path.as_path()).collect();
        let new_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !existing.contains(path.as_path()))
            .collect();
        if batch::validate_combined_refs(
            self.items.iter().map(|item| item.path.as_path()),
            &new_paths,
        )
        .is_err()
        {
            self.reject_incomplete_selection();
            return false;
        }
        drop(existing);
        let changed = !new_paths.is_empty();
        if changed {
            self.danger_confirmed = false;
        }
        // Late-arriving batch paths may include protected system paths.
        // Re-arm confirmation so the worker never receives dangerous
        // permission given for an earlier selection — even one that was
        // already dangerous. Only check newly added paths so repeated batch
        // polls stay linear.
        let mut new_has_dangerous = false;
        for path in &new_paths {
            if check_dangerous(path) {
                new_has_dangerous = true;
            }
        }
        if new_has_dangerous {
            self.danger_confirmed = false;
            self.has_dangerous_paths = true;
        }
        for path in new_paths {
            self.items.push(DeleteItem::pending(path));
        }
        changed
    }

    /// Add paths dropped onto the window (ignored while a run is active).
    /// Duplicates are skipped; dangerous-path detection and the size badge
    /// are refreshed.
    pub fn add_dropped_paths(&mut self, paths: Vec<PathBuf>) {
        if self.failure_report.is_some()
            || self.report_locked()
            || self.is_running()
            || paths.is_empty()
        {
            return;
        }
        if self.finished.is_some() {
            if self.dry_run {
                self.reset_result();
            } else {
                // Never silently queue previously completed destructive work.
                self.clear_items();
            }
        }
        if self.add_paths(paths) {
            self.recalculate_total_size();
        }
    }

    pub fn recalculate_total_size(&mut self) {
        // Invalidate old workers before clearing their snapshots.
        let generation = self.size_generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.total_size_calculating = !self.items.is_empty();
        if let Ok(mut total) = self.total_size.lock() {
            *total = None;
        }
        if let Ok(mut sizes) = self.item_sizes.lock() {
            *sizes = None;
        }
        if !self.total_size_calculating {
            return;
        }
        let size_paths: Vec<PathBuf> = self.items.iter().map(|item| item.path.clone()).collect();
        spawn_size_calculation(
            Arc::clone(&self.estimate_slot),
            Arc::clone(&self.total_size),
            Arc::clone(&self.item_sizes),
            Arc::clone(&self.size_generation),
            generation,
            size_paths,
        );
    }
}

#[cfg(windows)]
pub mod elevation {
    use std::ffi::c_void;
    use std::io;
    use std::path::Path;

    #[link(name = "shell32")]
    extern "system" {
        fn IsUserAnAdmin() -> i32;
        fn ShellExecuteW(
            hwnd: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> isize;
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn is_elevated() -> bool {
        // SAFETY: no arguments.
        unsafe { IsUserAnAdmin() != 0 }
    }

    pub fn run_elevated(exe: &Path, params: &str) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        const SW_SHOWNORMAL: i32 = 1;
        let (verb, file, params) = (
            wide("runas"),
            exe.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>(),
            wide(params),
        );
        // SAFETY: all strings are NUL-terminated and outlive the call.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // Values <= 32 are errors (5 = the user declined the UAC prompt).
        if result > 32 {
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(result as i32))
        }
    }
}

#[cfg(test)]
fn should_bulk_delete_file_roots(paths: &[PathBuf], dry_run: bool, recycle: bool) -> bool {
    if dry_run || recycle || paths.len() < 2 {
        return false;
    }
    delete::partition_roots(paths).files.len() >= 2
}

fn run_mixed_bulk_gui(
    indexed_paths: &[(usize, PathBuf)],
    impact: zap::parallelism::Impact,
    shred: bool,
    allow_dangerous: bool,
    sender: &Sender<WorkerEvent>,
) -> Option<Vec<PathOutcome>> {
    let raw_paths: Vec<PathBuf> = indexed_paths.iter().map(|(_, p)| p.clone()).collect();
    let partition = delete::partition_roots(&raw_paths);
    if partition.files.len() < 2 {
        return None;
    }

    let path_to_idx: std::collections::HashMap<&Path, usize> = indexed_paths
        .iter()
        .map(|(idx, p)| (p.as_path(), *idx))
        .collect();

    let file_indices: Vec<usize> = partition
        .files
        .iter()
        .filter_map(|f| path_to_idx.get(f.path.as_path()).copied())
        .collect();
    let total = file_indices.len() as u64;
    let first_idx = file_indices.first().copied().unwrap_or(0);
    let _ = sender.send(WorkerEvent::BulkStarted(file_indices.clone()));

    let summary = if partition.files.len() < 64 {
        delete::delete_partitioned_files_bulk(
            &partition.files,
            shred,
            allow_dangerous,
            None,
            impact,
        )
    } else {
        let bar = indicatif::ProgressBar::hidden();
        bar.set_length(total);
        let monitor_bar = bar.clone();
        let monitor_sender = sender.clone();
        let monitor_stop = Arc::new(AtomicBool::new(false));
        let monitor_done = Arc::clone(&monitor_stop);
        let monitor = thread::spawn(move || {
            while !monitor_done.load(Ordering::Relaxed) {
                send_bulk_progress(&monitor_sender, first_idx, &monitor_bar, total);
                thread::park_timeout(PROGRESS_POLL_INTERVAL);
            }
            send_bulk_progress(&monitor_sender, first_idx, &monitor_bar, total);
        });

        let summary = delete::delete_partitioned_files_bulk(
            &partition.files,
            shred,
            allow_dangerous,
            Some(&bar),
            impact,
        );
        monitor_stop.store(true, Ordering::Relaxed);
        monitor.thread().unpark();
        let _ = monitor.join();
        summary
    };

    let mut failed: std::collections::HashMap<PathBuf, String> =
        summary.errors.into_iter().collect();
    let mut partition_failed_events = Vec::new();
    for (p, err) in partition.failed {
        failed.insert(p.clone(), err.clone());
        if let Some(&idx) = path_to_idx.get(p.as_path()) {
            partition_failed_events.push((idx, Err(err)));
        }
    }
    for chunk in partition_failed_events.chunks(1024) {
        let _ = sender.send(WorkerEvent::BulkDone(chunk.to_vec()));
    }

    let mut bulk_done_events: Vec<(usize, Result<(), String>)> =
        Vec::with_capacity(partition.files.len());
    for f in &partition.files {
        if let Some(&idx) = path_to_idx.get(f.path.as_path()) {
            let res = failed.get(&f.path).cloned().map_or(Ok(()), Err);
            bulk_done_events.push((idx, res));
        }
    }
    for chunk in bulk_done_events.chunks(1024) {
        let _ = sender.send(WorkerEvent::BulkDone(chunk.to_vec()));
    }

    for dir in &partition.dirs {
        let Some(&idx) = path_to_idx.get(dir.as_path()) else {
            continue;
        };
        if stop::is_stop_requested() {
            let msg = "cancelled by user".to_owned();
            let _ = sender.send(WorkerEvent::Done(idx, Err(msg.clone())));
            failed.insert(dir.clone(), msg);
            continue;
        }
        let _ = sender.send(WorkerEvent::Started(idx));
        let res = run_delete_path(
            idx,
            dir,
            None,
            impact,
            false,
            shred,
            allow_dangerous,
            sender,
        );
        let res = normalize_worker_result(res, false);
        if let Err(ref msg) = res {
            failed.insert(dir.clone(), msg.clone());
        }
        let _ = sender.send(WorkerEvent::Done(idx, res));
    }

    let outcomes = indexed_paths
        .iter()
        .map(|(_, path)| (path.clone(), failed.get(path).cloned()))
        .collect();
    Some(outcomes)
}

fn send_bulk_progress(
    sender: &Sender<WorkerEvent>,
    first_idx: usize,
    bar: &indicatif::ProgressBar,
    total: u64,
) {
    let position = bar.position();
    let message = format!("Bulk deleting files ({position}/{total})");
    let _ = sender.try_send(WorkerEvent::Progress(
        first_idx,
        ProgressSnapshot {
            position,
            length: Some(total),
            message,
            bulk: true,
        },
    ));
}

impl DeleteItem {
    fn pending(path: PathBuf) -> Self {
        Self {
            path,
            state: ItemState::Pending,
            progress: None,
        }
    }
}

fn selection_problem(lang: Language) -> String {
    crate::i18n::pick(
        lang,
        "Incomplete selection. Clear it and select smaller groups (4096 paths, 8 MiB).",
        "Выбор неполный. Очистите и добавьте меньшую группу (4096 путей, 8 МиБ).",
    )
    .to_owned()
}

// One job in progress and the newest pending selection, not a new thread
// and private Rayon pool for every edit. No lock is held while traversing.
#[derive(Default)]
struct EstimateSlot {
    running: bool,
    pending: Option<(u64, Vec<PathBuf>)>,
}
fn spawn_size_calculation(
    slot: Arc<Mutex<EstimateSlot>>,
    total: Arc<Mutex<Option<u64>>>,
    sizes: ItemSizes,
    generation: Arc<std::sync::atomic::AtomicU64>,
    expected_generation: u64,
    paths: Vec<PathBuf>,
) {
    {
        let mut queue = slot.lock().unwrap_or_else(|e| e.into_inner());
        queue.pending = Some((expected_generation, paths));
        if queue.running {
            return;
        }
        queue.running = true;
    }
    let worker = Arc::clone(&slot);
    let result = thread::Builder::new()
        .name("zap-estimate".into())
        .spawn(move || {
            zap::process_priority::apply(zap::parallelism::Impact::Low);
            loop {
                let next = {
                    let mut queue = worker.lock().unwrap_or_else(|e| e.into_inner());
                    if queue.pending.is_none() {
                        queue.running = false;
                        return;
                    }
                    queue.pending.take()
                };
                if let Some((expected, paths)) = next {
                    if generation.load(Ordering::Acquire) == expected {
                        compute_size(&total, &sizes, &generation, expected, paths);
                    }
                }
            }
        });
    if result.is_err() {
        let mut queue = slot.lock().unwrap_or_else(|e| e.into_inner());
        queue.running = false;
        queue.pending = None;
    }
}
fn compute_size(
    total: &Mutex<Option<u64>>,
    sizes: &ItemSizes,
    generation: &std::sync::atomic::AtomicU64,
    expected_generation: u64,
    paths: Vec<PathBuf>,
) {
    use rayon::prelude::*;
    // One pass computes both the per-root sizes (byte-weighted ETA) and
    // their sum (size badge). A private bounded pool prevents this optional
    // preview from competing with deletion through Rayon's global pool.
    // Chunking below the parallel classification threshold keeps this
    // optional pass off the global Rayon pool and gives cancellation a
    // checkpoint even with thousands of explicit roots.
    let mut partition = delete::RootPartition::default();
    for chunk in paths.chunks(32) {
        if generation.load(Ordering::Acquire) != expected_generation {
            return;
        }
        let part = delete::partition_roots(chunk);
        if !part.failed.is_empty() {
            return;
        }
        partition.files.extend(part.files);
        partition.dirs.extend(part.dirs);
    }
    if generation.load(Ordering::Acquire) != expected_generation {
        return;
    }
    let mut per_root: std::collections::HashMap<PathBuf, size::TreeStats> =
        std::collections::HashMap::with_capacity(paths.len());
    for file in partition.files {
        let is_file = file.kind == delete::RootKind::File;
        per_root.insert(
            file.path,
            size::TreeStats {
                bytes: if is_file { file.size } else { 0 },
                files: u64::from(is_file),
                dirs: 0,
                links: u64::from(!is_file),
                entries: 1,
            },
        );
    }
    if !partition.dirs.is_empty() {
        let estimate = |p: PathBuf| {
            let stats = size::try_tree_stats_until(&p, &|| {
                generation.load(Ordering::Acquire) != expected_generation
            });
            stats.map(|s| (p, s))
        };
        let dir_stats: io::Result<Vec<_>> =
            match zap::parallelism::deletion_pool(None, zap::parallelism::Impact::Low) {
                Ok(pool) => pool.install(|| partition.dirs.into_par_iter().map(estimate).collect()),
                Err(_) => partition.dirs.into_iter().map(estimate).collect(),
            };
        let Ok(dir_stats) = dir_stats else {
            return;
        };
        per_root.extend(dir_stats);
    }
    let sum = per_root
        .values()
        .fold(0u64, |s, v| s.saturating_add(v.bytes));
    let entries = per_root
        .values()
        .fold(0u64, |s, v| s.saturating_add(v.entries));
    if generation.load(Ordering::Acquire) != expected_generation {
        return;
    }
    // Check the generation while holding the output locks. Otherwise an
    // old worker may overwrite a freshly cleared or newer estimate.
    if let (Ok(mut item_guard), Ok(mut total_guard)) = (sizes.lock(), total.lock()) {
        if generation.load(Ordering::Acquire) != expected_generation {
            return;
        }
        *item_guard = Some(SizeSnapshot {
            by_path: per_root,
            total: sum,
            entries,
        });
        *total_guard = Some(sum);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn run_delete_path(
    idx: usize,
    path: &Path,
    threads: Option<usize>,
    impact: zap::parallelism::Impact,
    recycle: bool,
    shred: bool,
    allow_dangerous: bool,
    sender: &Sender<WorkerEvent>,
) -> io::Result<()> {
    let bar = indicatif::ProgressBar::hidden();
    let monitor_bar = bar.clone();
    let monitor_sender = sender.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let monitor_stop = Arc::clone(&stop);
    let monitor = thread::spawn(move || {
        while !monitor_stop.load(Ordering::Relaxed) {
            send_progress(&monitor_sender, idx, &monitor_bar);
            thread::park_timeout(PROGRESS_POLL_INTERVAL);
        }
        send_progress(&monitor_sender, idx, &monitor_bar);
    });
    let mut opts = DeleteOptions::default()
        .with_threads(threads)
        .with_impact(impact)
        .with_bar(bar);
    if allow_dangerous {
        opts = opts.allow_dangerous();
    }
    if recycle {
        opts = opts.recycle();
    }
    if shred {
        opts = opts.shred();
    }
    let result = delete::delete_path(path, opts);
    stop.store(true, Ordering::Relaxed);
    monitor.thread().unpark();
    let _ = monitor.join();
    result
}

fn send_progress(sender: &Sender<WorkerEvent>, idx: usize, bar: &indicatif::ProgressBar) {
    let _ = sender.try_send(WorkerEvent::Progress(
        idx,
        ProgressSnapshot {
            position: bar.position(),
            length: bar.length(),
            message: bar.message(),
            bulk: false,
        },
    ));
}

pub fn normalize_worker_result(result: io::Result<()>, dry_run: bool) -> Result<(), String> {
    match result {
        Ok(()) => Ok(()),
        Err(err) if !dry_run && err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

pub fn should_auto_close(app: &ZapApp, counts: &StatusCounts) -> bool {
    app.settings.auto_close
        && app.screen == Screen::Main
        && app.finished.is_some()
        && !app.dry_run
        && counts.failed == 0
        && counts.pending == 0
        && counts.running == 0
        && counts.done > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn duplicate_drop_is_counted_once_and_invalidates_confirmation() {
        let mut app = ZapApp::new(Vec::new(), None, None);
        app.danger_confirmed = true;
        app.add_dropped_paths(["doc", "doc", "log", "doc"].map(PathBuf::from).to_vec());
        assert_eq!(app.items.len(), 2);
        assert!(!app.danger_confirmed);
        app.add_dropped_paths(vec![PathBuf::from("doc")]);
        assert_eq!(app.items.len(), 2);
    }

    #[test]
    fn progress_uses_the_whole_bulk_subset() {
        let mut app = ZapApp::new(
            (0..10).map(|i| PathBuf::from(i.to_string())).collect(),
            None,
            None,
        );
        for item in &mut app.items {
            item.state = ItemState::Running;
        }
        app.items[0].progress = Some(ProgressSnapshot {
            position: 6,
            length: Some(10),
            message: String::new(),
            bulk: true,
        });
        assert_eq!(app.progress_fraction(), Some(0.6));
    }

    #[test]
    fn locked_preview_cannot_launch_destructive_worker() {
        let mut app = ZapApp::new(vec![PathBuf::from("fixture")], None, None);
        app.preview_locked = true;
        assert!(!app.can_start());
        app.dry_run = true;
        assert!(app.can_start());
        app.finished = Some(Duration::ZERO);
        assert!(!app.can_start());
        app.review_preview();
        assert!(app.can_start() && app.dry_run);
    }

    #[test]
    fn fresh_drop_after_success_does_not_requeue_old_paths() {
        let mut app = ZapApp::new(vec![PathBuf::from("old")], None, None);
        app.finished = Some(Duration::ZERO);
        app.items[0].state = ItemState::Done;
        app.add_dropped_paths(vec![PathBuf::from("new")]);
        assert_eq!(app.items.len(), 1);
        assert_eq!(app.items[0].path, Path::new("new"));
        assert!(app.finished.is_none());
    }

    #[test]
    fn late_batch_arrival_requires_review_before_start() {
        let root = std::env::temp_dir().join(format!(
            "zapg-late-review-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let paths_dir = root.join("paths");
        let lock_file = root.join("session.lock");
        fs::create_dir_all(&paths_dir).unwrap();
        let first = root.join("first");
        let late = root.join("late");
        fs::write(&first, "test").unwrap();
        fs::write(&late, "test").unwrap();
        let lock = batch::publish_group(&paths_dir, &lock_file, std::slice::from_ref(&first))
            .unwrap()
            .unwrap();
        let session = BatchSession {
            paths_dir: paths_dir.clone(),
            lock_file: lock_file.clone(),
            lock: Some(lock),
            last_path_count: 1,
            released: false,
        };
        let mut app = ZapApp::new(vec![first.clone()], None, Some(session));
        assert!(
            batch::publish_group(&paths_dir, &lock_file, std::slice::from_ref(&late))
                .unwrap()
                .is_none()
        );
        app.start();
        assert!(!app.is_running());
        assert_eq!(app.items.len(), 2);
        assert!(app.selection_changed);
        assert!(first.exists() && late.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn bulk_file_roots_requires_many_plain_files() {
        let dir = std::env::temp_dir().join(format!("zapg-bulk-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let single = {
            let path = dir.join("single.txt");
            std::fs::write(&path, b"x").unwrap();
            vec![path]
        };
        assert!(!should_bulk_delete_file_roots(&single, false, false));

        let many: Vec<PathBuf> = (0..4)
            .map(|i| {
                let path = dir.join(format!("many-{i}.txt"));
                std::fs::write(&path, b"x").unwrap();
                path
            })
            .collect();
        assert!(should_bulk_delete_file_roots(&many, false, false));
        assert!(!should_bulk_delete_file_roots(&many, true, false));
        assert!(!should_bulk_delete_file_roots(&many, false, true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn destructive_delete_treats_missing_paths_as_already_done() {
        let result = normalize_worker_result(
            Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
            false,
        );
        assert_eq!(result, Ok(()));
    }

    #[test]
    fn dry_run_keeps_missing_paths_visible() {
        let result = normalize_worker_result(
            Err(io::Error::new(io::ErrorKind::NotFound, "missing")),
            true,
        );
        assert_eq!(result, Err("missing".to_owned()));
    }

    #[test]
    fn destructive_success_closes_dialog() {
        let mut app = ZapApp::new(vec![PathBuf::from("deleted")], None, None);
        app.finished = Some(Duration::from_millis(1));
        app.items[0].state = ItemState::Done;
        assert!(should_auto_close(&app, &app.status_counts()));
    }

    #[test]
    fn destructive_failure_keeps_dialog_open() {
        let mut app = ZapApp::new(vec![PathBuf::from("locked")], None, None);
        app.finished = Some(Duration::from_millis(1));
        app.items[0].state = ItemState::Failed("locked".to_owned());
        assert!(!should_auto_close(&app, &app.status_counts()));
    }

    #[test]
    fn saving_settings_cannot_replace_queued_mode_or_cli_overrides() {
        let mut app = ZapApp::new(Vec::new(), None, None);
        app.items.push(DeleteItem::pending("sample".into()));
        app.recycle = true;
        app.threads_enabled = true;
        app.threads_text = "3".into();
        app.no_journal = true;
        let mut draft = app.settings.clone();
        draft.language = Language::Russian;
        draft.default_mode = DefaultMode::Shred;
        app.apply_saved_settings(draft);
        assert!(app.recycle && !app.shred && app.no_journal);
        assert_eq!(app.parsed_threads(), Some(3));
        assert_eq!(app.lang, Language::Russian);
    }

    #[test]
    fn mode_cycle_respects_preview_lock_and_clears_confirmation() {
        let mut app = ZapApp::new(Vec::new(), None, None);
        app.dry_run = true;
        app.preview_locked = true;
        app.cycle_mode();
        assert!(app.dry_run && !app.recycle);
        app.preview_locked = false;
        app.danger_confirmed = true;
        app.cycle_mode();
        assert!(!app.danger_confirmed && app.recycle && !app.dry_run);
    }

    #[test]
    fn dry_run_success_keeps_dialog_open() {
        let mut app = ZapApp::new(vec![PathBuf::from("previewed")], None, None);
        app.dry_run = true;
        app.finished = Some(Duration::from_millis(1));
        app.items[0].state = ItemState::Done;
        assert!(!should_auto_close(&app, &app.status_counts()));
    }

    #[test]
    fn batch_poll_adds_late_path_even_if_file_sorts_before_existing() {
        let root =
            std::env::temp_dir().join(format!("zapg-batch-poll-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let paths_dir = root.join("paths");
        fs::create_dir_all(&paths_dir).unwrap();
        let lock_file = root.join("lock");
        let existing = root.join("existing");
        let late = root.join("late");
        let lock = batch::publish_group(&paths_dir, &lock_file, std::slice::from_ref(&existing))
            .unwrap()
            .unwrap();
        assert!(
            batch::publish_group(&paths_dir, &lock_file, std::slice::from_ref(&late))
                .unwrap()
                .is_none()
        );

        let mut app = ZapApp::new(
            vec![existing.clone()],
            None,
            Some(BatchSession {
                paths_dir: paths_dir.clone(),
                lock_file: lock_file.clone(),
                lock: Some(lock),
                last_path_count: 1,
                released: false,
            }),
        );
        app.poll_batch_session();
        assert!(app.items.iter().any(|item| item.path == late));
        drop(app);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    #[cfg(windows)]
    fn late_dangerous_path_rearms_confirmation_even_if_already_dangerous() {
        let mut app = ZapApp::new(vec![PathBuf::from("not-there")], None, None);
        // The user already confirmed one dangerous selection...
        app.has_dangerous_paths = true;
        app.danger_confirmed = true;
        // ...then another protected path arrives from the Explorer batch.
        assert!(app.add_paths(vec![PathBuf::from(r"C:\Windows")]));
        assert!(app.has_dangerous_paths);
        assert!(
            !app.danger_confirmed,
            "new dangerous path needs a fresh confirmation"
        );
    }

    #[test]
    fn worker_disconnect_without_finish_marks_items_failed() {
        let mut app = ZapApp::new(vec![PathBuf::from("stuck")], None, None);
        let (sender, receiver) = mpsc::channel::<WorkerEvent>();
        app.receiver = Some(receiver);
        app.started_at = Some(Instant::now());
        app.items[0].state = ItemState::Running;
        drop(sender); // simulate worker thread panic
        app.poll_events();
        assert!(app.finished.is_some(), "dialog must not spin forever");
        assert!(matches!(app.items[0].state, ItemState::Failed(_)));
        assert!(app.receiver.is_none());
    }

    #[test]
    fn add_paths_checks_danger_only_for_new_paths() {
        let initial: Vec<PathBuf> = (0..1000)
            .map(|i| PathBuf::from(format!("existing-{i}.txt")))
            .collect();
        let mut app = ZapApp::new(initial, None, None);

        DANGER_CHECKS.set(0);
        let extra: Vec<PathBuf> = (0..10)
            .map(|i| PathBuf::from(format!("new-{i}.txt")))
            .collect();
        assert!(app.add_paths(extra));
        assert_eq!(DANGER_CHECKS.get(), 10);
    }

    #[test]
    fn poll_events_applies_index_events() {
        let paths: Vec<PathBuf> = (0..10)
            .map(|i| PathBuf::from(format!("item-{i}.txt")))
            .collect();
        let mut app = ZapApp::new(paths, None, None);
        let (sender, receiver) = mpsc::channel::<WorkerEvent>();
        app.receiver = Some(receiver);
        app.started_at = Some(Instant::now());

        sender.send(WorkerEvent::Done(5, Ok(()))).unwrap();
        sender
            .send(WorkerEvent::Done(7, Err("locked".to_owned())))
            .unwrap();
        app.poll_events();

        assert!(matches!(app.items[5].state, ItemState::Done));
        assert!(matches!(&app.items[7].state, ItemState::Failed(msg) if msg == "locked"));
        assert!(matches!(app.items[0].state, ItemState::Pending));
        assert!(matches!(app.items[6].state, ItemState::Pending));
    }
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod control_tests;

#[cfg(test)]
mod scale_tests {
    use super::*;
    #[test]
    fn initial_manifest_does_not_charge_own_selection_twice() {
        let (tx, rx) = mpsc::channel();
        let shown = PathBuf::from("already-visible");
        let mut app = ZapApp::new_collecting(vec![shown.clone()], None, None, rx);
        app.dry_run = true;
        tx.send(Some((vec![shown; batch::MAX_INPUT_PATHS], None)))
            .unwrap();
        app.poll_batch_collection();
        assert_eq!(app.items.len(), 1);
        assert!(app.can_start());
    }
    #[test]
    fn unavailable_estimate_does_not_spin_or_claim_zero() {
        let mut app = ZapApp::new(vec![], None, None);
        app.total_size_calculating = true;
        app.poll_events();
        assert!(!app.total_size_calculating);
        assert!(app.total_size.lock().unwrap().is_none());
    }
    #[test]
    fn oversized_and_incomplete_batch_cannot_start_partial_selection() {
        let paths = vec![PathBuf::from("synthetic"); batch::MAX_INPUT_PATHS + 1];
        let mut app = ZapApp::new(paths.clone(), None, None);
        assert!(app.items.is_empty() && app.selection_error.is_some() && !app.can_start());
        app.clear_items();
        app.dry_run = true;
        app.add_dropped_paths(vec![PathBuf::from("sole")]);
        assert!(app.can_start());
        assert!(!app.add_paths(paths));
        assert_eq!(app.items.len(), 1);
        app.start();
        assert!(!app.is_running());
        app.clear_items();
        assert!(app.selection_error.is_none());
    }
    #[test]
    fn failed_collection_and_disconnected_collector_reject_partial_start() {
        for failed in [false, true] {
            let (tx, rx) = mpsc::channel();
            let mut app = ZapApp::new_collecting(vec![PathBuf::from("synthetic")], None, None, rx);
            app.dry_run = true;
            if failed {
                tx.send(None).unwrap();
            }
            drop(tx);
            app.poll_batch_collection();
            assert!(app.selection_error.is_some());
            app.start();
            assert!(!app.is_running());
        }
    }
    #[test]
    fn progress_backpressure_never_replaces_terminal_results() {
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(WorkerEvent::Done(3, Ok(()))).unwrap();
        let bar = indicatif::ProgressBar::hidden();
        for _ in 0..5000 {
            send_progress(&tx, 3, &bar);
            send_bulk_progress(&tx, 3, &bar, 1000);
        }
        assert!(matches!(rx.try_recv(), Ok(WorkerEvent::Done(3, Ok(())))));
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn busy_estimator_coalesces_changes_without_work_queue_growth() {
        let mut app = ZapApp::new(vec![], None, None);
        app.estimate_slot.lock().unwrap().running = true;
        for seq in 0..1000 {
            app.items = vec![DeleteItem::pending(PathBuf::from(format!(
                "synthetic-{seq}"
            )))];
            app.recalculate_total_size();
        }
        let mut queue = app.estimate_slot.lock().unwrap();
        let (token, paths) = queue.pending.take().unwrap();
        assert_eq!(token, app.size_generation.load(Ordering::Acquire));
        assert_eq!(paths, vec![PathBuf::from("synthetic-999")]);
    }
}
