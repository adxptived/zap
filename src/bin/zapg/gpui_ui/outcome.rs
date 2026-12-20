//! Terminal progress and paging are independent of the GPUI window.
pub fn cancelled(message: &str) -> bool {
    matches!(
        message.trim(),
        "cancelled by user" | "deletion cancelled" | "shred cancelled"
    )
}
#[derive(Debug, PartialEq)]
pub struct Outcome {
    pub failed: usize,
    pub skipped: usize,
    pub complete: bool,
    pub success_fraction: f32,
}
impl Outcome {
    /// Failed includes engine cancellation messages. A lost callback counts
    /// as skipped for display, never as a completed removal.
    pub fn from_counts(
        total: usize,
        done: usize,
        failed: usize,
        cancelled: usize,
        running: bool,
    ) -> Self {
        let skipped = cancelled.min(failed).saturating_add(if running {
            0
        } else {
            total.saturating_sub(done.saturating_add(failed))
        });
        Self {
            failed: failed.saturating_sub(cancelled),
            skipped,
            complete: !running && total > 0 && done == total && failed == 0,
            success_fraction: (done as f32 / total.max(1) as f32).clamp(0., 1.),
        }
    }
}
pub const PAGE: usize = 20;
pub fn page_range(page: usize, total: usize) -> std::ops::Range<usize> {
    let start = page.min(total.saturating_sub(1) / PAGE) * PAGE;
    start..start.saturating_add(PAGE).min(total)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_full_and_missing_outcomes_never_show_full_success() {
        let partial = Outcome::from_counts(77, 41, 36, 0, false);
        assert!(!partial.complete);
        assert_eq!(partial.success_fraction, 41.0 / 77.);
        let failed = Outcome::from_counts(33, 0, 33, 0, false);
        assert!(!failed.complete);
        assert_eq!(failed.success_fraction, 0.);
        assert_eq!(Outcome::from_counts(4, 1, 1, 1, false).skipped, 3);
        assert!(!Outcome::from_counts(4, 4, 0, 0, true).complete);
        assert!(!Outcome::from_counts(0, 0, 0, 0, false).complete);
        assert!(Outcome::from_counts(4, 4, 0, 0, false).complete);
    }
    #[test]
    fn distinguish_engine_cancellation_from_filename_and_nested_cause() {
        for msg in [
            "cancelled by user",
            "shred cancelled",
            " deletion cancelled\n",
        ] {
            assert!(cancelled(msg));
        }
        for msg in [
            "C:\\documents\\cancelled by user.txt",
            "1 entry could not be deleted\ncancelled by user",
            "worker stopped unexpectedly",
        ] {
            assert!(!cancelled(msg));
        }
        let out = Outcome::from_counts(7, 2, 5, 3, false);
        assert_eq!((out.failed, out.skipped), (2, 3));
        assert!(!out.complete);
    }
    #[test]
    fn result_pages_cover_every_failure_once() {
        for n in [0usize, 1, 20, 33, 36, 50, 51, 1000] {
            let rows = (0..n.div_ceil(PAGE))
                .flat_map(|p| page_range(p, n))
                .collect::<Vec<_>>();
            assert_eq!(rows, (0..n).collect::<Vec<_>>());
            assert_eq!(page_range(usize::MAX, n).end, n);
        }
    }
}
