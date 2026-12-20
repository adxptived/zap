//! The imported report is immutable. Store only reference indices in filtered views;
//! a changed filter must never retarget a retry or mutate the underlying report.
pub struct ReportRows<T> {
    pub groups: Vec<(T, usize)>,
    reasons: Vec<T>,
    pub visible: Vec<usize>,
    pub filter: usize,
    pub cursor: usize,
    pub candidates: usize,
}
impl<T: Copy + Eq> ReportRows<T> {
    pub fn new(reasons: Vec<T>, groups: Vec<(T, usize)>, candidates: usize) -> Self {
        let visible = (0..reasons.len()).collect();
        Self {
            groups,
            reasons,
            visible,
            filter: 0,
            cursor: 0,
            candidates,
        }
    }
    pub fn reason(&self) -> Option<T> {
        self.filter
            .checked_sub(1)
            .and_then(|idx| self.groups.get(idx))
            .map(|(reason, _)| *reason)
    }
    /// The sample can omit entire categories. Retain the complete count for
    /// the selected group without claiming that its missing paths are visible.
    pub fn group_count(&self, all: u64) -> u64 {
        self.filter
            .checked_sub(1)
            .and_then(|i| self.groups.get(i))
            .map_or(all, |(_, count)| *count as u64)
    }
    pub fn select_group(&mut self, index: usize) {
        if index > self.groups.len() {
            return;
        }
        self.filter = index;
        self.cursor = 0;
        let filter = self.reason();
        self.visible.clear();
        self.visible.extend(
            self.reasons
                .iter()
                .enumerate()
                .filter(|(_, reason)| filter.is_none_or(|f| f == **reason))
                .map(|(idx, _)| idx),
        );
    }
    pub fn selected(&self) -> Option<usize> {
        self.visible.get(self.cursor).copied()
    }
    pub fn step(&mut self, delta: isize) {
        self.cursor = self
            .cursor
            .saturating_add_signed(delta)
            .min(self.visible.len().saturating_sub(1));
    }
    pub fn reason_at(&self, idx: usize) -> Option<T> {
        self.reasons.get(idx).copied()
    }
    pub fn next_group(&mut self, delta: isize) {
        let n = self.groups.len() + 1;
        self.select_group((self.filter as isize + delta.signum()).rem_euclid(n as isize) as usize);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Why {
        Locked,
        Partial,
        Denied,
    }
    use Why::*;
    #[test]
    fn mixed_failures_filtered_rows_preserve_source_indices() {
        let mut reasons = vec![Locked; 36];
        for i in (0..36).step_by(2) {
            reasons[i] = Partial
        }
        let mut rows = ReportRows::new(reasons, vec![(Partial, 18), (Locked, 18)], 9);
        assert_eq!(rows.visible.len(), 36);
        rows.next_group(1);
        assert_eq!(rows.reason(), Some(Partial));
        assert_eq!(rows.visible.len(), 18);
        rows.step(100);
        assert_eq!(rows.selected(), Some(34));
        rows.next_group(1);
        assert_eq!(rows.selected(), Some(1));
        assert_eq!(rows.visible.len(), 18);
        rows.step(-10);
        assert_eq!(rows.selected(), Some(1));
        rows.next_group(1);
        assert_eq!(rows.filter, 0);
        assert_eq!(rows.visible.len(), 36);
        assert_eq!(
            rows.candidates, 9,
            "a display filter must not rewrite eligibility"
        );
    }
    #[test]
    fn full_failure_report_exposes_every_row_not_only_first_two() {
        let mut rows = ReportRows::new(vec![Denied; 33], vec![(Denied, 33)], 0);
        rows.next_group(-1);
        assert_eq!(rows.reason(), Some(Denied));
        for i in 0..33 {
            assert_eq!(rows.selected(), Some(i));
            assert_eq!(rows.reason_at(i), Some(Denied));
            rows.step(1);
        }
        assert_eq!(rows.selected(), Some(32));
        rows.select_group(999);
        assert_eq!(rows.filter, 1);
        assert_eq!(rows.candidates, 0);
    }
    #[test]
    fn truncated_sample_does_not_fabricate_hidden_rows() {
        let mut rows = ReportRows::new(
            vec![Locked, Locked],
            vec![(Locked, 999_993), (Denied, 7)],
            0,
        );
        assert_eq!(rows.group_count(1_000_000), 1_000_000);
        rows.select_group(1);
        assert_eq!(rows.visible.len(), 2);
        assert_eq!(rows.group_count(1_000_000), 999_993);
        rows.select_group(2);
        rows.step(9);
        assert_eq!(rows.group_count(1_000_000), 7);
        assert_eq!(rows.selected(), None);
        assert!(rows.visible.is_empty());
        assert_eq!(rows.reason(), Some(Denied));
    }
    #[test]
    fn empty_report_is_inert() {
        let mut rows = ReportRows::<Why>::new(Vec::new(), Vec::new(), 0);
        rows.step(8);
        rows.next_group(-1);
        assert!(rows.visible.is_empty());
        assert!(rows.selected().is_none());
        assert!(rows.reason().is_none());
    }
}
