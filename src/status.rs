//! Shared, low-overhead operation status snapshots and worker HUD.
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::settings::Language;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusMode {
    Delete,
    Recycle,
    Shred,
    Preview,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub mode: StatusMode,
    pub processed: u64,
    pub total: Option<u64>,
    pub entries_removed: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub skipped: u64,
    pub not_started: u64,
    pub target_label: String,
    pub message: String,
    pub finished: bool,
    /// A detailed failure report replaces this notification.
    pub dismiss_for_report: bool,
    pub report: Option<Arc<crate::failure_report::FailureReport>>,
    pub cancelled: bool,
    pub finished_at: Option<Instant>,
    pub started: Instant,
}

impl StatusSnapshot {
    pub fn new(mode: StatusMode, total: Option<u64>) -> Self {
        Self {
            mode,
            processed: 0,
            total,
            entries_removed: 0,
            succeeded: 0,
            failed: 0,
            skipped: 0,
            not_started: 0,
            target_label: String::new(),
            message: String::new(),
            finished: false,
            dismiss_for_report: false,
            report: None,
            cancelled: false,
            finished_at: None,
            started: Instant::now(),
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        if self.finished {
            return (!self.cancelled
                && self.failed == 0
                && self.skipped == 0
                && self.not_started == 0)
                .then_some(1.0);
        }
        self.total
            .filter(|n| *n > 0)
            .map(|n| (self.processed as f32 / n as f32).clamp(0.0, 1.0))
    }

    pub fn elapsed(&self) -> Duration {
        match self.finished_at {
            Some(at) => at.saturating_duration_since(self.started),
            None => self.started.elapsed(),
        }
    }
}

/// Format an integer count with space thousands separators (e.g. `12 480`).
pub fn format_count(n: u64) -> String {
    let raw = n.to_string();
    if raw.len() <= 3 {
        return raw;
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (idx, ch) in raw.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Concise localized summary of the root targets (e.g. `"node_modules"` or `"dist и ещё 4"`).
pub fn summarize_targets(paths: &[PathBuf], lang: Language) -> String {
    let Some(first_path) = paths.first() else {
        return String::new();
    };
    let first = first_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| first_path.display().to_string());
    // Status snapshots can contain Windows paths even on a non-Windows host.
    // Only reinterpret drive-qualified/UNC paths, not ordinary Unix names.
    #[cfg(not(windows))]
    let first = {
        let bytes = first.as_bytes();
        if (bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1..3) == Some(b":\\"))
            || first.starts_with(r"\\")
        {
            first
                .trim_end_matches('\\')
                .rsplit('\\')
                .next()
                .filter(|part| !part.is_empty() && !part.ends_with(':'))
                .unwrap_or(&first)
                .to_owned()
        } else {
            first
        }
    };
    if paths.len() == 1 {
        return first;
    }
    let rest = paths.len() - 1;
    if lang.resolve() == Language::Russian {
        format!("{first} и ещё {rest}")
    } else {
        format!("{first} and {rest} more")
    }
}

#[derive(Clone)]
pub struct StatusStore {
    inner: Arc<Mutex<StatusSnapshot>>,
}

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
            work_left.saturating_add((x as f32 * scale) as i32),
            work_top.saturating_add((y as f32 * scale) as i32),
        ),
        crate::settings::StatusPlacement::BottomCenter
        | crate::settings::StatusPlacement::Taskbar => (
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
        Self {
            inner: Arc::new(Mutex::new(StatusSnapshot::new(mode, total))),
        }
    }
    pub fn snapshot(&self) -> StatusSnapshot {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    /// Retire immediately, even when focus/hover would extend the dwell.
    pub fn dismiss_for_report(&self) {
        self.update(|s| {
            s.dismiss_for_report = true;
            s.finished = true;
            s.finished_at = Some(Instant::now());
        });
    }
    pub fn finish(&self) {
        self.update(|s| {
            s.finished = true;
            s.finished_at = Some(Instant::now());
        });
    }
    pub fn update(&self, f: impl FnOnce(&mut StatusSnapshot)) {
        f(&mut self.inner.lock().unwrap_or_else(|p| p.into_inner()));
    }
}

/// Pure HUD model shared by the GPUI window and headless tests.
pub mod presentation {
    use super::{format_count, StatusMode, StatusSnapshot};
    use crate::settings::Language;
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub enum Control {
        #[default]
        Dismiss,
        Action,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Command {
        Dismiss,
        Stop,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Phase {
        Working,
        PauseRequested,
        StopRequested,
        Complete,
        Incomplete,
        Error,
        Cancelled,
    }

    pub fn phase(s: &StatusSnapshot, stop: bool, pause: bool) -> Phase {
        if !s.finished {
            return if stop {
                Phase::StopRequested
            } else if pause {
                Phase::PauseRequested
            } else {
                Phase::Working
            };
        }
        if s.cancelled {
            Phase::Cancelled
        } else if s.failed > 0 && s.succeeded == 0 && s.entries_removed == 0 {
            Phase::Error
        } else if s.failed > 0 || s.skipped > 0 || s.not_started > 0 {
            Phase::Incomplete
        } else {
            Phase::Complete
        }
    }

    impl Phase {
        pub fn terminal(self) -> bool {
            matches!(
                self,
                Self::Complete | Self::Incomplete | Self::Error | Self::Cancelled
            )
        }

        pub fn command(self, c: Control) -> Option<Command> {
            match (self, c) {
                (_, Control::Dismiss) => Some(Command::Dismiss),
                (Self::StopRequested, _) => None,
                (Self::Working | Self::PauseRequested, _) => Some(Command::Stop),
                _ => Some(Command::Dismiss),
            }
        }

        pub fn next_focus(self, from: Control) -> Control {
            if from == Control::Dismiss && self.command(Control::Action).is_some() {
                Control::Action
            } else {
                Control::Dismiss
            }
        }
    }

    pub struct HudText {
        pub brand_hint: String,
        pub status_title: String,
        pub right_metric: String,
        pub target_line: String,
        pub target_is_error: bool,
        pub telemetry: String,
        pub action_label: String,
        pub action_disabled: bool,
        pub help: String,
    }

    pub fn build_hud_text(s: &StatusSnapshot, lang: Language, stop: bool, pause: bool) -> HudText {
        let l =
            |ru: &'static str, en: &'static str| if lang == Language::Russian { ru } else { en };
        let op = phase(s, stop, pause);
        let brand_hint = match s.mode {
            StatusMode::Recycle => l("· В корзину", "· Recycle Bin"),
            StatusMode::Shred => l("· Затирание", "· Shred"),
            StatusMode::Preview => l("· Предпросмотр", "· Preview"),
            StatusMode::Delete => l("· Быстрое удаление", "· Quick delete"),
        }
        .to_owned();
        let status_title = match op {
            Phase::StopRequested => l("Остановка запрошена", "Stop requested"),
            Phase::PauseRequested => l("Пауза запрошена", "Pause requested"),
            Phase::Complete if s.mode == StatusMode::Preview => {
                l("Предпросмотр готов", "Preview ready")
            }
            Phase::Complete => l("Завершено", "Completed"),
            Phase::Incomplete => l("Выполнено частично", "Partially completed"),
            Phase::Error => l("Завершено с ошибками", "Completed with errors"),
            Phase::Cancelled => l("Отменено", "Cancelled"),
            Phase::Working => match s.mode {
                StatusMode::Recycle => l("Перемещение в корзину…", "Moving to Recycle Bin…"),
                StatusMode::Shred => l("Затирание…", "Shredding…"),
                StatusMode::Preview => l("Подсчёт…", "Scanning…"),
                StatusMode::Delete => l("Удаление…", "Deleting…"),
            },
        }
        .to_owned();
        let right_metric = if op.terminal() && s.failed > 0 {
            format!("{} {}", format_count(s.failed), l("ош.", "err"))
        } else if let Some(frac) = s.fraction() {
            let percent = (frac * 100.0).floor() as u32;
            format!(
                "{}%",
                if op.terminal() {
                    percent
                } else {
                    percent.min(99)
                }
            )
        } else {
            String::new()
        };
        let target_is_error = op.terminal() && s.failed > 0 && !s.message.is_empty();
        let target_line = if target_is_error {
            s.message.clone()
        } else if !s.target_label.is_empty() {
            s.target_label.clone()
        } else if !s.message.is_empty() {
            s.message.clone()
        } else if !op.terminal() {
            l("Подготовка…", "Preparing…").to_owned()
        } else {
            String::new()
        };
        let mut stats = Vec::with_capacity(5);
        if op.terminal() {
            if s.mode == StatusMode::Preview && op == Phase::Complete {
                stats.push(format!(
                    "{}: {}",
                    l("Целей проверено", "Targets checked"),
                    format_count(s.succeeded)
                ));
            } else if s.succeeded > 0 || op != Phase::Cancelled {
                stats.push(format!(
                    "{}: {}",
                    l("Успешно", "Succeeded"),
                    format_count(s.succeeded)
                ));
            }
            for (label, count) in [
                (l("Ошибки", "Errors"), s.failed),
                (l("Пропущено", "Skipped"), s.skipped),
                (l("Не начато", "Not started"), s.not_started),
            ] {
                if count > 0 {
                    stats.push(format!("{label}: {}", format_count(count)));
                }
            }
        } else if let Some(total) = s.total.filter(|t| *t > 0) {
            stats.push(format!(
                "{} / {}",
                format_count(s.processed.min(total)),
                format_count(total)
            ));
        } else if s.entries_removed > 0 && s.mode != StatusMode::Preview {
            stats.push(format!(
                "{}: {}",
                l("Обработано", "Processed"),
                format_count(s.entries_removed)
            ));
        }
        stats.push(format!("{:.1}{}", s.elapsed().as_secs_f64(), l(" с", " s")));
        let telemetry = stats.join("  ·  ");
        let action_label = if op.terminal() {
            l("Закрыть", "Close")
        } else if op == Phase::StopRequested {
            l("Остановка…", "Stopping…")
        } else {
            l("Остановить", "Stop")
        }
        .to_owned();
        let help = if s.mode == StatusMode::Preview {
            l("Файлы не изменяются", "Files are not changed")
        } else if matches!(op, Phase::StopRequested | Phase::Cancelled) {
            l(
                "Выполненное не отменяется",
                "Work already done is not undone",
            )
        } else if op.terminal() {
            l("Esc — закрыть", "Esc to close")
        } else {
            l("Esc — скрыть без остановки", "Esc hides without stopping")
        }
        .to_owned();
        HudText {
            brand_hint,
            status_title,
            right_metric,
            target_line,
            target_is_error,
            telemetry,
            action_label,
            action_disabled: op == Phase::StopRequested,
            help,
        }
    }
}
mod channel;
pub use channel::{spawn_hud, HudReader};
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

    #[test]
    fn format_count_groups_thousands_with_space() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1000), "1 000");
        assert_eq!(format_count(12_480), "12 480");
        assert_eq!(format_count(1_234_567), "1 234 567");
    }

    #[test]
    fn summarize_targets_formats_single_and_multiple() {
        assert_eq!(summarize_targets(&[], Language::English), "");
        assert_eq!(
            summarize_targets(&[PathBuf::from(r"C:\tmp\node_modules")], Language::Russian),
            "node_modules"
        );
        assert_eq!(
            summarize_targets(
                &[
                    PathBuf::from(r"C:\tmp\alpha"),
                    PathBuf::from(r"C:\tmp\beta"),
                    PathBuf::from(r"C:\tmp\gamma"),
                ],
                Language::Russian
            ),
            "alpha и ещё 2"
        );
        assert_eq!(
            summarize_targets(
                &[
                    PathBuf::from(r"C:\tmp\alpha"),
                    PathBuf::from(r"C:\tmp\beta"),
                ],
                Language::English
            ),
            "alpha and 1 more"
        );
    }

    #[test]
    fn snapshot_fraction_and_elapsed_freeze_on_finish() {
        let mut snap = StatusSnapshot::new(StatusMode::Delete, None);
        assert_eq!(snap.fraction(), None);

        let started = snap.started;
        let finish_time = started + Duration::from_millis(250);
        snap.finished = true;
        snap.finished_at = Some(finish_time);

        assert_eq!(snap.fraction(), Some(1.0));
        assert_eq!(snap.elapsed(), Duration::from_millis(250));
    }

    #[test]
    fn hud_text_formats_running_and_terminal_states() {
        use presentation::build_hud_text;
        let mut snap = StatusSnapshot::new(StatusMode::Delete, None);
        snap.entries_removed = 12_480;
        snap.target_label = "node_modules".to_owned();

        let running_ru = build_hud_text(&snap, Language::Russian, false, false);
        assert_eq!(running_ru.status_title, "Удаление…");
        assert!(running_ru.right_metric.is_empty());
        assert!(running_ru.telemetry.contains("12 480"));
        assert_eq!(running_ru.target_line, "node_modules");
        assert_eq!(running_ru.action_label, "Остановить");
        assert!(!running_ru.action_disabled);

        snap.finished = true;
        snap.succeeded = 1;
        snap.finished_at = Some(snap.started + Duration::from_secs(2));
        let done_en = build_hud_text(&snap, Language::English, false, false);
        assert_eq!(done_en.status_title, "Completed");
        assert_eq!(done_en.right_metric, "100%");
        assert_eq!(done_en.action_label, "Close");
        assert!(!done_en.target_is_error);

        snap.failed = 1;
        snap.message = "locked.txt: Access is denied".to_owned();
        let err_ru = build_hud_text(&snap, Language::Russian, false, false);
        assert_eq!(err_ru.status_title, "Выполнено частично");
        assert_eq!(err_ru.right_metric, "1 ош.");
        assert!(err_ru.target_is_error);
        assert_eq!(err_ru.target_line, "locked.txt: Access is denied");
    }
}

#[cfg(test)]
mod presentation_tests {
    use super::presentation::*;
    use super::*;
    #[test]
    fn keyboard_focus_cannot_invoke_stop_by_default_and_skips_disabled() {
        assert_eq!(Control::default(), Control::Dismiss);
        for op in [
            Phase::Working,
            Phase::PauseRequested,
            Phase::StopRequested,
            Phase::Complete,
            Phase::Incomplete,
            Phase::Error,
            Phase::Cancelled,
        ] {
            assert_eq!(op.command(Control::Dismiss), Some(Command::Dismiss));
            let next = op.next_focus(Control::Dismiss);
            if op == Phase::StopRequested {
                assert_eq!(next, Control::Dismiss);
                assert_eq!(op.command(Control::Action), None);
            } else {
                assert_eq!(next, Control::Action);
                assert_eq!(op.next_focus(next), Control::Dismiss);
                assert_eq!(
                    op.command(next),
                    Some(if op.terminal() {
                        Command::Dismiss
                    } else {
                        Command::Stop
                    })
                );
            }
        }
    }

    #[test]
    fn stop_overrides_pause_and_terminal_snapshot_overrides_live_flags() {
        let mut s = StatusSnapshot::new(StatusMode::Recycle, None);
        assert_eq!(phase(&s, false, true), Phase::PauseRequested);
        assert_eq!(phase(&s, true, true), Phase::StopRequested);
        s.finished = true;
        assert_eq!(phase(&s, true, true), Phase::Complete);
        s.cancelled = true;
        assert_eq!(phase(&s, false, true), Phase::Cancelled);
    }

    #[test]
    fn terminal_failures_and_skips_never_claim_full_completion() {
        let mut s = StatusSnapshot::new(StatusMode::Delete, Some(20));
        s.processed = 120;
        let running = build_hud_text(&s, Language::English, false, false);
        assert_eq!(running.right_metric, "99%");
        s.finished = true;
        assert_eq!(s.fraction(), Some(1.0));
        for (failed, succeeded, skipped, not_started, cancelled, expected) in [
            (0, 10, 10, 0, true, Phase::Cancelled),
            (0, 10, 10, 0, false, Phase::Incomplete),
            (0, 10, 0, 10, false, Phase::Incomplete),
            (1, 0, 0, 0, false, Phase::Error),
            (1, 1, 0, 0, false, Phase::Incomplete),
        ] {
            s.failed = failed;
            s.skipped = skipped;
            s.succeeded = succeeded;
            s.not_started = not_started;
            s.cancelled = cancelled;
            assert_eq!(phase(&s, false, false), expected);
            assert_eq!(s.fraction(), None);
            for lang in [Language::Russian, Language::English] {
                let t = build_hud_text(&s, lang, false, false);
                assert_ne!(t.right_metric, "100%");
                assert!(!t.action_disabled);
                assert_eq!(
                    t.action_label,
                    if lang == Language::Russian {
                        "Закрыть"
                    } else {
                        "Close"
                    }
                );
            }
        }
    }

    #[test]
    fn mode_specific_copy_and_optional_telemetry_are_localized() {
        for (mode, en, ru) in [
            (StatusMode::Delete, "Deleting…", "Удаление…"),
            (
                StatusMode::Recycle,
                "Moving to Recycle Bin…",
                "Перемещение в корзину…",
            ),
            (StatusMode::Shred, "Shredding…", "Затирание…"),
            (StatusMode::Preview, "Scanning…", "Подсчёт…"),
        ] {
            let mut s = StatusSnapshot::new(mode, Some(0));
            assert_eq!(
                build_hud_text(&s, Language::English, false, false).status_title,
                en
            );
            let t = build_hud_text(&s, Language::Russian, false, false);
            assert_eq!(t.status_title, ru);
            assert!(!t.telemetry.contains("0 / 0"));
            let p = build_hud_text(&s, Language::English, false, true);
            assert_eq!(p.status_title, "Pause requested");
            let q = build_hud_text(&s, Language::Russian, true, true);
            assert_eq!(q.status_title, "Остановка запрошена");
            assert!(q.action_disabled);
            if mode == StatusMode::Preview {
                assert_eq!(t.help, "Файлы не изменяются");
                s.finished = true;
                s.succeeded = 19;
                let t = build_hud_text(&s, Language::English, false, false);
                assert_eq!(t.status_title, "Preview ready");
                assert!(t.telemetry.contains("Targets checked: 19"));
            }
        }
    }
}
