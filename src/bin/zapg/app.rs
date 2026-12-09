//! Application state and background-worker logic for the zapg dialog.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender},
    Arc, Mutex,
};
use std::thread;
use std::time::{Duration, Instant};

use zap::delete::DeleteOptions;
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
    pub fn release(mut self) -> Vec<PathBuf> {
        let rest = batch::release_and_collect(&self.paths_dir, &self.lock_file, self.lock.take());
        self.released = true;
        rest
    }
}

impl Drop for BatchSession {
    /// Dialog closed without running: free the scope and discard late
    /// arrivals instead of leaving them for an unrelated future session.
    fn drop(&mut self) {
        if !self.released {
            batch::release_and_collect(&self.paths_dir, &self.lock_file, self.lock.take());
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
static DANGER_CHECKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn check_dangerous(path: &Path) -> bool {
    #[cfg(test)]
    DANGER_CHECKS.fetch_add(1, Ordering::Relaxed);
    protect::is_dangerous_target(path)
}

pub enum WorkerEvent {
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
#[cfg_attr(all(windows, feature = "gpui"), allow(dead_code))]
pub struct SizeSnapshot {
    pub by_path: std::collections::HashMap<PathBuf, size::TreeStats>,
    pub total: u64,
    /// Total entries (files, links, directories) across the selection.
    pub entries: u64,
}

pub type ItemSizes = Arc<Mutex<Option<SizeSnapshot>>>;

pub struct ZapApp {
    pub items: Vec<DeleteItem>,
    pub threads_enabled: bool,
    pub threads_text: String,
    pub impact: zap::parallelism::Impact,
    pub dry_run: bool,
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
    /// Taskbar progress mirror (Windows only). Lazily created on the UI
    /// thread once the window exists; `None` + `taskbar_unavailable` set
    /// means COM failed and we stop retrying.
    #[cfg(windows)]
    pub taskbar: Option<crate::taskbar::TaskbarProgress>,
    #[cfg(windows)]
    pub taskbar_unavailable: bool,
    /// Batch result receiver — window opens instantly, batch paths arrive
    /// asynchronously from the background collection thread.
    pub batch_collecting: Option<BatchReceiver>,
    /// Persisted settings as last saved.
    pub settings: Settings,
    /// Working copy edited on the settings screen.
    pub settings_draft: Settings,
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
        let calculating = !paths.is_empty();
        if calculating {
            spawn_size_calculation(
                Arc::clone(&total_size),
                Arc::clone(&item_sizes),
                Arc::clone(&size_generation),
                1,
                paths.clone(),
            );
        }

        Self {
            items: paths.into_iter().map(DeleteItem::pending).collect(),
            threads_enabled: threads.is_some(),
            threads_text: threads
                .unwrap_or_else(|| {
                    zap::parallelism::worker_count_for(None, zap::parallelism::Impact::Balanced)
                })
                .to_string(),
            impact: zap::parallelism::Impact::Balanced,
            dry_run: false,
            recycle: false,
            shred: false,
            no_journal: false,
            #[cfg(windows)]
            taskbar: None,
            #[cfg(windows)]
            taskbar_unavailable: false,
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
            settings_status: None,
            screen: Screen::Main,
            lang: Language::English,
        }
    }

    /// Adopt persisted settings: language, preselected mode and run options.
    /// Command-line flags applied afterwards still win.
    pub fn apply_settings(&mut self, settings: Settings) {
        self.lang = settings.language.resolve();
        self.impact = settings.impact;
        if !self.is_running() && self.started_at.is_none() {
            self.recycle = settings.default_mode == DefaultMode::Recycle;
            self.shred = settings.default_mode == DefaultMode::Shred;
            self.no_journal = !settings.journal;
            if let Some(threads) = settings.threads {
                self.threads_enabled = true;
                self.threads_text = threads.to_string();
            }
        }
        self.settings_draft = settings.clone();
        self.settings = settings;
    }

    pub fn open_settings(&mut self) {
        self.settings_draft = self.settings.clone();
        self.settings_status = None;
        self.screen = Screen::Settings;
    }

    /// Persist the draft and re-register the Explorer menu to match it.
    #[cfg_attr(all(windows, feature = "gpui"), allow(dead_code))]
    pub fn save_settings(&mut self) {
        self.save_settings_immediate(true);
    }

    /// Persist the draft immediately (used by auto-saving settings UI).
    /// Only re-registers Explorer menu keys when `update_menu` is true.
    pub fn save_settings_immediate(&mut self, update_menu: bool) {
        let draft = self.settings_draft.clone();
        let saved = draft.save();
        #[cfg(windows)]
        let menu = if update_menu {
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
        let lang = draft.language.resolve();
        self.settings_status = Some(match (saved, menu) {
            (Ok(()), Ok(())) => (
                crate::i18n::pick(lang, "Settings saved.", "Настройки сохранены.").to_owned(),
                false,
            ),
            (Err(err), _) | (_, Err(err)) => (err.to_string(), true),
        });
        self.apply_settings(draft);
    }

    /// Cycle deletion mode: Quick delete -> Recycle Bin -> Shred -> Quick delete.
    #[cfg_attr(not(all(windows, feature = "gpui")), allow(dead_code))]
    pub fn cycle_mode(&mut self) {
        if self.is_running() {
            return;
        }
        if !self.recycle && !self.shred {
            self.recycle = true;
            self.shred = false;
        } else if self.recycle {
            self.recycle = false;
            self.shred = true;
        } else {
            self.recycle = false;
            self.shred = false;
        }
    }

    /// Clear all queued/finished items when idle.
    #[cfg_attr(not(all(windows, feature = "gpui")), allow(dead_code))]
    pub fn clear_items(&mut self) {
        if self.is_running() {
            return;
        }
        self.size_generation.fetch_add(1, Ordering::AcqRel);
        self.total_size_calculating = false;
        self.items.clear();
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

    /// Keep only failed paths (excluding user-cancelled) and re-run them.
    #[cfg_attr(not(all(windows, feature = "gpui")), allow(dead_code))]
    pub fn retry_failed_in_place(&mut self) {
        if self.is_running() {
            return;
        }
        let failed = self.failed_paths();
        if failed.is_empty() {
            return;
        }
        self.items = failed.into_iter().map(DeleteItem::pending).collect();
        self.has_dangerous_paths = self.items.iter().any(|item| check_dangerous(&item.path));
        self.recalculate_total_size();
        self.start();
    }

    /// Open the operation journal in the default text viewer. Reports in
    /// the settings status line when there is nothing to show yet.
    pub fn open_journal(&mut self, lang: Language) {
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
            Ok(Some((paths, session))) => {
                // Merge instead of replacing: our own paths may have been
                // claimed by an older leader, and must stay visible anyway.
                // `add_paths` also re-arms the danger confirmation.
                self.add_paths(paths);
                self.batch_session = session;
                self.recalculate_total_size();
            }
            Ok(None) => {
                // Batch collection failed — keep initial paths
            }
            Err(mpsc::TryRecvError::Empty) => {
                // Not ready yet — put the receiver back
                self.batch_collecting = Some(batch_rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                // Thread crashed — keep initial paths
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

    pub fn start(&mut self) {
        // Clear any stop/pause request left over from a previous run.
        stop::reset();
        self.paused_at = None;
        self.paused_total = Duration::ZERO;
        self.finalize_batch_session();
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
        let allow_dangerous = self.danger_confirmed;
        let no_journal = self.no_journal;
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.started_at = Some(Instant::now());
        self.finished = None;
        self.finished_at = None;
        for item in &mut self.items {
            item.state = ItemState::Pending;
            item.progress = None;
        }
        self.preview_total = size::TreeStats::default();
        thread::spawn(move || {
            let start = Instant::now();
            let mut outcomes: Vec<PathOutcome> = Vec::with_capacity(indexed_paths.len());
            let handled_bulk = if !dry_run && !recycle && indexed_paths.len() >= 2 {
                run_mixed_bulk_gui(
                    &indexed_paths,
                    threads,
                    impact,
                    shred,
                    allow_dangerous,
                    &sender,
                )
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
                        let _ = sender
                            .send(WorkerEvent::Done(idx, Err("cancelled by user".to_owned())));
                        outcomes.push((path, Some("cancelled by user".to_owned())));
                        continue;
                    }
                    let _ = sender.send(WorkerEvent::Started(idx));
                    let result = if dry_run {
                        // Same validation as the real run; nothing changes.
                        delete::preview_path(&path, &FilterConfig::default(), allow_dangerous).map(
                            |stats| {
                                let _ = sender.send(WorkerEvent::Previewed(stats));
                            },
                        )
                    } else {
                        run_delete_path(
                            idx,
                            &path,
                            threads,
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
            let _ = sender.send(WorkerEvent::Finished(start.elapsed()));
        });
    }

    pub fn poll_events(&mut self) {
        let mut events = Vec::new();
        let mut clear_receiver = false;
        let mut worker_died = false;
        if let Some(receiver) = &self.receiver {
            // Bound work per frame so a burst from bulk deletion cannot freeze
            // rendering for seconds. Remaining events stay queued for the next
            // 100-ms repaint; terminal events are never discarded.
            const MAX_EVENTS_PER_FRAME: usize = 4_096;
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
        if self.taskbar_unavailable {
            return;
        }
        if self.taskbar.is_none() {
            // The window may not exist on the very first frames — retry.
            let Some(hwnd) = crate::taskbar::find_thread_window() else {
                return;
            };
            match crate::taskbar::TaskbarProgress::new(hwnd) {
                Some(tb) => self.taskbar = Some(tb),
                None => {
                    self.taskbar_unavailable = true;
                    return;
                }
            }
        }
        let taskbar = self.taskbar.as_ref().expect("set above");
        if self.is_running() {
            taskbar.set_progress((fraction * 1000.0) as u64, 1000);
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
            .filter(|item| {
                matches!(&item.state, ItemState::Failed(err) if !err.contains("cancelled by user"))
            })
            .map(|item| item.path.clone())
            .collect()
    }

    /// Relaunch zapg elevated (UAC prompt) with only the failed paths and
    /// the same mode. Zap runs unelevated by default so drag & drop works
    /// and Explorer actions need no prompt; elevation is opt-in, per run.
    #[cfg(windows)]
    pub fn retry_failed_elevated(&self) -> io::Result<()> {
        let mut args = Vec::new();
        if self.recycle {
            args.push("--recycle".to_owned());
        }
        if self.shred {
            args.push("--shred".to_owned());
        }
        if self.no_journal {
            args.push("--no-journal".to_owned());
        }
        let mut length = 0;
        for path in self.failed_paths() {
            let arg = quote_arg(&path.display().to_string());
            // Stay well under the 32k command-line limit.
            length += arg.len() + 1;
            if length > 30_000 {
                break;
            }
            args.push(arg);
        }
        elevation::run_elevated(&std::env::current_exe()?, &args.join(" "))
    }

    /// Remove one item from the selection before a run starts.
    pub fn remove_item(&mut self, index: usize) {
        if self.is_running() || index >= self.items.len() {
            return;
        }
        self.items.remove(index);
        self.finished = None;
        self.finished_at = None;
        self.started_at = None;
        self.has_dangerous_paths = self.items.iter().any(|item| check_dangerous(&item.path));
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
    pub fn progress_fraction(&self) -> Option<f32> {
        if self.items.is_empty() {
            return None;
        }
        if let Some(snapshot) = self
            .items
            .iter()
            .filter_map(|item| item.progress.as_ref())
            .find(|p| p.bulk && p.length.is_some())
        {
            return Some(
                (snapshot.position as f32 / snapshot.length.unwrap() as f32).clamp(0.0, 1.0),
            );
        }
        let total = self.items.len() as f32;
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
        if self.add_paths(session.release()) {
            self.recalculate_total_size();
        }
    }

    fn add_batch_paths_from(&mut self, paths_dir: &Path) -> bool {
        let paths = batch::read_batch_paths(paths_dir);
        self.add_paths(paths)
    }

    /// Append paths not yet in the selection. Returns whether any was new.
    fn add_paths(&mut self, mut paths: Vec<PathBuf>) -> bool {
        path_utils::dedup_paths(&mut paths);
        // Batch sessions can stream thousands of paths across polls; a
        // linear scan per candidate would be quadratic. Dedup via HashSet.
        let existing: std::collections::HashSet<&Path> =
            self.items.iter().map(|item| item.path.as_path()).collect();
        let new_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !existing.contains(path.as_path()))
            .collect();
        drop(existing);
        let changed = !new_paths.is_empty();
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
        if self.is_running() || paths.is_empty() {
            return;
        }
        let existing: std::collections::HashSet<&Path> =
            self.items.iter().map(|item| item.path.as_path()).collect();
        let new_paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !existing.contains(path.as_path()))
            .collect();
        drop(existing);
        if new_paths.is_empty() {
            return;
        }
        let mut new_has_dangerous = false;
        for path in &new_paths {
            if check_dangerous(path) {
                new_has_dangerous = true;
            }
        }
        if new_has_dangerous {
            self.has_dangerous_paths = true;
            self.danger_confirmed = false;
        }
        for path in new_paths {
            self.items.push(DeleteItem::pending(path));
        }
        // New selection invalidates the previous result view.
        self.finished = None;
        self.started_at = None;
        self.recalculate_total_size();
    }

    pub fn recalculate_total_size(&mut self) {
        self.total_size_calculating = true;
        if let Ok(mut total) = self.total_size.lock() {
            *total = None;
        }
        if let Ok(mut sizes) = self.item_sizes.lock() {
            *sizes = None;
        }
        let generation = self.size_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let size_paths: Vec<PathBuf> = self.items.iter().map(|item| item.path.clone()).collect();
        spawn_size_calculation(
            Arc::clone(&self.total_size),
            Arc::clone(&self.item_sizes),
            Arc::clone(&self.size_generation),
            generation,
            size_paths,
        );
    }
}

/// Quote one argument for the Windows command-line parser: backslashes
/// before a quote (or the closing quote) must be doubled.
#[cfg_attr(not(windows), allow(dead_code))]
fn quote_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
                continue;
            }
            _ => {}
        }
        if ch != '\\' {
            out.extend(std::iter::repeat_n('\\', backslashes));
            backslashes = 0;
            out.push(ch);
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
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
        const SW_SHOWNORMAL: i32 = 1;
        let (verb, file, params) = (
            wide("runas"),
            wide(&exe.display().to_string()),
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
    threads: Option<usize>,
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

        let summary = match zap::parallelism::deletion_pool(threads, impact) {
            Ok(pool) => pool.install(|| {
                delete::delete_partitioned_files_bulk(
                    &partition.files,
                    shred,
                    allow_dangerous,
                    Some(&bar),
                    impact,
                )
            }),
            Err(err) => delete::BulkDeleteSummary {
                deleted: 0,
                errors: partition
                    .files
                    .iter()
                    .map(|f| {
                        (
                            f.path.clone(),
                            format!("failed to configure thread pool: {err}"),
                        )
                    })
                    .collect(),
            },
        };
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
            threads,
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
    let _ = sender.send(WorkerEvent::Progress(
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

fn spawn_size_calculation(
    total: Arc<Mutex<Option<u64>>>,
    sizes: ItemSizes,
    generation: Arc<std::sync::atomic::AtomicU64>,
    expected_generation: u64,
    paths: Vec<PathBuf>,
) {
    thread::spawn(move || {
        use rayon::prelude::*;
        // One pass computes both the per-root sizes (byte-weighted ETA) and
        // their sum (size badge). A private bounded pool prevents this optional
        // preview from competing with deletion through Rayon's global pool.
        let partition = delete::partition_roots(&paths);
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
                    bytes: file.size,
                    files: u64::from(is_file),
                    dirs: 0,
                    links: u64::from(!is_file),
                    entries: 1,
                },
            );
        }
        if !partition.dirs.is_empty() {
            let Ok(pool) = zap::parallelism::deletion_pool(None, zap::parallelism::Impact::Low)
            else {
                return;
            };
            let dir_stats: Vec<(PathBuf, size::TreeStats)> = pool.install(|| {
                partition
                    .dirs
                    .into_par_iter()
                    .map(|p| {
                        let stats = size::tree_stats_until(&p, &|| {
                            generation.load(Ordering::Acquire) != expected_generation
                        });
                        (p, stats)
                    })
                    .collect()
            });
            per_root.extend(dir_stats);
        }
        let sum: u64 = per_root.values().map(|s| s.bytes).sum();
        let entries: u64 = per_root.values().map(|s| s.entries).sum();
        if generation.load(Ordering::Acquire) != expected_generation {
            return;
        }
        if let Ok(mut guard) = sizes.lock() {
            *guard = Some(SizeSnapshot {
                by_path: per_root,
                total: sum,
                entries,
            });
        }
        if let Ok(mut guard) = total.lock() {
            *guard = Some(sum);
        }
    });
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
    let _ = sender.send(WorkerEvent::Progress(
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
        && counts.done > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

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
    fn quote_arg_follows_windows_rules() {
        assert_eq!(quote_arg(r"C:\a b\c"), r#""C:\a b\c""#);
        assert_eq!(quote_arg(r"C:\dir\"), r#""C:\dir\\""#);
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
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
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let paths_dir = root.join("paths");
        fs::create_dir_all(&paths_dir).unwrap();
        let lock_file = root.join("lock");
        let existing = PathBuf::from("existing");
        let late = PathBuf::from("late");
        batch::write_batch_paths(&paths_dir, std::slice::from_ref(&existing)).unwrap();
        batch::write_batch_paths(&paths_dir, std::slice::from_ref(&late)).unwrap();
        let lock = batch::try_acquire_lock(&lock_file).unwrap();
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

        DANGER_CHECKS.store(0, Ordering::SeqCst);
        let extra: Vec<PathBuf> = (0..10)
            .map(|i| PathBuf::from(format!("new-{i}.txt")))
            .collect();
        assert!(app.add_paths(extra));
        assert_eq!(DANGER_CHECKS.load(Ordering::SeqCst), 10);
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
