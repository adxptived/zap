use super::*;

const MAX_REPORTED_FAILURES: usize = 20;
const MAX_SAMPLE_TEXT: usize = 3072;

/// Totals for nested failed entries, NOT the number of selected roots. This
/// machine-readable trailer survives the string channel used by Zap's workers.
/// Do not infer error codes by searching a displayed path or a translated
/// description. The trailer is descriptive only and never authorizes a retry.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct FailureCodes {
    pub sharing: u64,
    pub locked: u64,
    pub denied: u64,
    pub other: u64,
}

impl FailureCodes {
    fn note(&mut self, code: Option<i32>) {
        match code {
            Some(32) => self.sharing += 1,
            Some(33) => self.locked += 1,
            Some(5) => self.denied += 1,
            _ => self.other += 1,
        }
    }

    fn total(self) -> Option<u64> {
        self.sharing
            .checked_add(self.locked)?
            .checked_add(self.denied)?
            .checked_add(self.other)
    }

    fn trailer(self) -> String {
        format!(
            "[zap-dir-v1:32={};33={};5={};other={}]",
            self.sharing, self.locked, self.denied, self.other
        )
    }

    /// Accept a complete report only: one canonical v1 trailer with counts
    /// matching the first line. A path containing a lookalike marker is data.
    pub fn parse(message: &str) -> Option<Self> {
        let (body, tail) = message.rsplit_once('\n')?;
        let mut values = tail
            .strip_prefix("[zap-dir-v1:")?
            .strip_suffix(']')?
            .split(';');
        let mut parse = |key: &str| {
            let v = values.next()?.strip_prefix(key)?;
            if v.is_empty() || v.len() > 20 || !v.bytes().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            v.parse::<u64>().ok()
        };
        let record = Self {
            sharing: parse("32=")?,
            locked: parse("33=")?,
            denied: parse("5=")?,
            other: parse("other=")?,
        };
        let all = record.total()?;
        if all == 0
            || values.next().is_some()
            || record.trailer() != tail
            || body.lines().next()? != crate::messages::entries_failed(all)
        {
            return None;
        }
        Some(record)
    }

    /// Strip the recognized wire trailer only, retaining the entire visible
    /// report. This is safe to apply to direct, non-directory errors too.
    pub fn visible(message: &str) -> &str {
        match message.rsplit_once('\n') {
            Some((body, tail))
                if tail.starts_with("[zap-dir-v1:") && Self::parse(message).is_some() =>
            {
                body
            }
            _ => message,
        }
    }
}

#[derive(Debug)]
pub(super) struct DeletionFailure {
    pub(super) path: PathBuf,
    pub(super) error: String,
}

/// A failure collector belongs to one selected root. Keep its memory bounded
/// even if millions of descendants fail, but never cap the reason counts.
#[derive(Default, Debug)]
pub(super) struct FailureReport {
    samples: Vec<DeletionFailure>,
    codes: FailureCodes,
}
impl FailureReport {
    fn record(&mut self, path: &Path, err: &io::Error, win_code: Option<i32>) {
        self.codes.note(win_code);
        if self.samples.len() < MAX_REPORTED_FAILURES {
            self.samples.push(DeletionFailure {
                path: path.to_path_buf(),
                error: err.to_string(),
            });
        }
    }

    pub(super) fn summary(&self) -> String {
        use std::fmt::Write;
        let total = self
            .codes
            .total()
            .expect("bounded by the entries enumerated");
        let mut message = crate::messages::entries_failed(total);
        if !self.samples.is_empty() {
            message.push_str("\n  ");
            message.push_str(crate::messages::LOCKED_HINT);
        }
        let mut shown = 0;
        for failure in &self.samples {
            let line = format!("\n  {}: {}", failure.path.display(), failure.error);
            if message.len().saturating_add(line.len()) > MAX_SAMPLE_TEXT {
                break;
            }
            message.push_str(&line);
            shown += 1;
        }
        if total > shown {
            let _ = write!(message, "\n  ... and {} more", total - shown);
        }
        // Only Windows makes the raw codes meaningful. Other platforms retain
        // the original CLI report, including their native errno diagnostics.
        if cfg!(windows) || self.codes.sharing + self.codes.locked + self.codes.denied > 0 {
            message.push('\n');
            message.push_str(&self.codes.trailer());
        }
        message
    }

    #[cfg(any(windows, test))]
    pub(super) fn root_result(&self, result: io::Result<()>) -> io::Result<()> {
        // The caller supplies one status per selected root. Descendants enrich
        // that one failure, never become extra selection failures themselves.
        if self.samples.is_empty() {
            result
        } else {
            Err(io::Error::other(self.summary()))
        }
    }
}

pub(super) fn lock_failures<T>(failures: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    failures
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(super) fn push_failure(failures: &Mutex<FailureReport>, path: &Path, err: &io::Error) {
    let code = if cfg!(windows) {
        // An ACL denial after a retry is wrapped to prevent a by-name
        // fallback; preserve its original code for diagnostics.
        err.raw_os_error()
            .or_else(|| err.get_ref()?.downcast_ref::<io::Error>()?.raw_os_error())
    } else {
        None
    };
    lock_failures(failures).record(path, err, code);
}

#[cfg(windows)]
impl crate::tree_delete::FailureSink for Mutex<FailureReport> {
    fn record(&self, path: &Path, err: &io::Error) {
        push_failure(self, path, err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn simulate(report: &mut FailureReport, path: &str, code: i32) {
        report.record(
            Path::new(path),
            &io::Error::from_raw_os_error(code),
            Some(code),
        );
    }
    #[test]
    fn a_million_failures_keep_counts_but_bound_the_number_and_bytes_of_samples() {
        let mut report = FailureReport::default();
        let path = Path::new("synthetic.tmp");
        let huge = "文".repeat(8000);
        let err = io::Error::from_raw_os_error(32);
        for i in 0..1_000_000 {
            let path = if i < 20 { Path::new(&huge) } else { path };
            report.record(path, &err, Some(32));
        }
        let msg = report.summary();
        assert!(msg.len() < 4096);
        assert_eq!(report.samples.len(), 20);
        assert_eq!(FailureCodes::parse(&msg).unwrap().sharing, 1_000_000);
        assert!(msg.contains("1000000 more"));
    }
    #[test]
    fn complete_codes_survive_sample_cap_and_mixed_causes() {
        let mut report = FailureReport::default();
        // Exercise the sample count cap without localized OS messages hitting the byte cap.
        let err = io::Error::other("locked");
        for n in 0..33 {
            report.record(
                Path::new(&format!("fixture/locked-{n}.tmp")),
                &err,
                Some(32),
            );
        }
        for code in [33, 5, 145] {
            simulate(&mut report, "fixture/also.tmp", code);
        }
        let summary = report.summary();
        assert_eq!(report.samples.len(), 20);
        assert_eq!(
            FailureCodes::parse(&summary),
            Some(FailureCodes {
                sharing: 33,
                locked: 1,
                denied: 1,
                other: 1
            })
        );
        let visible = FailureCodes::visible(&summary);
        assert!(visible.starts_with("36 entries could not be deleted"));
        assert!(visible.contains("fixture/locked-0.tmp") && visible.ends_with("... and 16 more"));
        assert!(!visible.contains("[zap-dir-v1:"));
    }

    #[test]
    fn reports_are_separate_by_root_and_preserve_unrelated_results() {
        let mut left = FailureReport::default();
        let mut right = FailureReport::default();
        simulate(&mut left, "A/open.tmp", 32);
        simulate(&mut right, "B/denied.tmp", 5);
        for (report, present, absent, code) in [
            (&left, "A/open.tmp", "B/denied.tmp", 32),
            (&right, "B/denied.tmp", "A/open.tmp", 5),
        ] {
            let generic = Err(io::Error::other("some entries inside directory failed"));
            let msg = report.root_result(generic).unwrap_err().to_string();
            assert!(
                msg.contains(present) && !msg.contains(absent) && !msg.contains("some entries")
            );
            let codes = FailureCodes::parse(&msg).unwrap();
            assert_eq!(codes.total(), Some(1));
            assert_eq!(
                (codes.sharing, codes.denied),
                if code == 32 { (1, 0) } else { (0, 1) }
            );
        }
        let clean = FailureReport::default();
        assert!(clean.root_result(Ok(())).is_ok());
        assert_eq!(
            clean
                .root_result(Err(io::Error::from_raw_os_error(33)))
                .unwrap_err()
                .raw_os_error(),
            Some(33)
        );
        assert_eq!(
            clean
                .root_result(Err(io::ErrorKind::Interrupted.into()))
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn invalid_or_embedded_trailers_do_not_change_diagnosis() {
        let header = "1 entry could not be deleted";
        for suffix in [
            "[zap-dir-v1:32=0;33=0;5=0;other=0]",
            "[zap-dir-v1:32=2;33=0;5=0;other=0]",
            "[zap-dir-v1:32=18446744073709551615;33=2;5=0;other=0]",
            "[zap-dir-v1:32=1;33=0;5=0;other=0]fake",
            "[zap-dir-v1:32=1;33=0;5=0;other=0]\nextra",
            "[zap-dir-v1:32=01;33=0;5=0;other=0]",
            "[zap-dir-v1:32=1;33=0;5=0]",
            "[zap-dir-v2:32=1;33=0;5=0;other=0]",
        ] {
            let msg = format!("{header}\n{suffix}");
            assert!(FailureCodes::parse(&msg).is_none());
            assert_eq!(FailureCodes::visible(&msg), msg);
        }
        assert!(FailureCodes::parse("unrelated\n[zap-dir-v1:32=1;33=0;5=0;other=0]").is_none());
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_epipe_and_edom_are_not_windows_locks() {
        let report = Mutex::new(FailureReport::default());
        for code in [32, 33] {
            push_failure(
                &report,
                Path::new("unix"),
                &io::Error::from_raw_os_error(code),
            );
        }
        let report = lock_failures(&report);
        assert_eq!(
            report.codes,
            FailureCodes {
                other: 2,
                ..Default::default()
            }
        );
        assert!(FailureCodes::parse(&report.summary()).is_none());
    }
}
