//! Endpoints are reviewed on fresh fixtures. No shell registration, real
//! Explorer invocation, forced unlock, or destructive worker is needed here.
use std::path::{Path, PathBuf};
use zap::failure_report::{FailureReport, Method, Notice, Reason, RetryIdentities};
use zap::{
    parallelism::Impact,
    settings::Language::{English, Russian},
};

fn example(success: u64, failures: usize, method: Method) -> FailureReport {
    let mut report = FailureReport::new(
        method,
        success,
        0,
        (0..failures)
            .map(|i| {
                let p = PathBuf::from(format!("Studio/Пример-{i:03}-Ω.tmp"));
                let e = if i == 0 && success > 0 {
                    "some entries inside directory failed"
                } else if i % 2 == 0 {
                    "File in use (os error 32)"
                } else {
                    "File locked (os error 33)"
                };
                (p, e.to_string())
            })
            .collect(),
    );
    report.no_journal = true;
    report.threads = Some(3);
    report.impact = Impact::Low;
    report
}
fn encode(report: &FailureReport) -> Vec<u8> {
    let mut bytes = Vec::new();
    report.write_to(&mut bytes).unwrap();
    bytes
}
fn roundtrip(report: &FailureReport) -> FailureReport {
    FailureReport::read_from(encode(report).as_slice()).unwrap()
}

#[test]
fn all_77_roots_and_36_failures_survive_the_pipe_without_legacy_truncation() {
    let report = example(41, 36, Method::Delete);
    let decoded = roundtrip(&report);
    assert_eq!(report, decoded);
    assert_eq!(
        (
            decoded.succeeded,
            decoded.total,
            decoded.entries.len(),
            decoded.skipped
        ),
        (41, 77, 36, 0)
    );
    assert_eq!(
        decoded.groups(),
        vec![(Reason::Locked, 35), (Reason::Partial, 1)]
    );
    let text = decoded.text(Russian);
    for token in [
        "41 из 77",
        "ошибки: 36",
        "Пример-035-Ω.tmp",
        "код Windows: 32",
        "код Windows: 33",
        "не удалось удалить часть содержимого папки",
    ] {
        assert!(text.contains(token), "{token}");
    }
    for token in ["File in use", "File locked", "some entries inside", "и ещё"] {
        assert!(!text.contains(token), "{token}");
    }
    assert!(decoded.text(English).contains("File locked (os error 33)"));
    assert_eq!(decoded.retry_candidates(), 0);
    assert!(decoded.retry_paths().is_empty());
}
#[test]
fn total_failure_is_not_success_and_preserves_each_original_method() {
    for method in [Method::Delete, Method::Recycle, Method::Shred] {
        let report = roundtrip(&example(0, 33, method));
        assert_eq!(report.method, method);
        assert_eq!(
            (report.succeeded, report.total, report.entries.len()),
            (0, 33, 33)
        );
        assert_eq!(report.groups(), vec![(Reason::Locked, 33)]);
        assert_eq!(report.entries[32].name(), "Пример-032-Ω.tmp");
        assert_eq!(report.threads, Some(3));
        assert!(report.no_journal);
        assert_eq!(report.impact, Impact::Low);
        assert!(report.text(Russian).contains("0 из 33"));
    }
}
#[test]
fn mixed_root_errors_group_by_cause_not_by_numbers_in_paths() {
    for (error,kind)in [
   ("The process cannot access the file because it is being used by another process. (os error 32)",Reason::Locked),
   ("File locked (os error 33)",Reason::Locked),("Access denied (os error 5)",Reason::Denied),
   ("Path not found (os error 3)",Reason::Missing),("File not found (os error 2)",Reason::Missing),
   ("refusing to delete filesystem root: D:\\",Reason::Protected),("unsupported filesystem entry",Reason::Other),
   ("some entries inside directory failed",Reason::Partial),
   ("not a code (os error 321)",Reason::Other),
   (r"Unsupported: C:\Temp\file (os error 32)",Reason::Other),
   ("path mentions (os error 32) but is not a lock (os error 5)",Reason::Denied),
   ("2 entries could not be deleted\n  mixed.tmp: (os error 32)\n[zap-dir-v1:32=1;33=0;5=1;other=0]",Reason::Partial),
   ("1 entry could not be deleted\n  locked.tmp: (os error 32)\n[zap-dir-v1:32=1;33=0;5=0;other=0]",Reason::Locked),
   ("1 entry could not be deleted\n  folder (os error 32): (os error 5)\n[zap-dir-v1:32=0;33=0;5=1;other=0]",Reason::Denied),
 ]{assert_eq!(Reason::classify(error),kind,"{error}");assert!(!kind.title(Russian).is_empty());assert!(!kind.hint(English).is_empty());}
}
#[test]
fn diagnostics_keep_local_paths_and_nested_causes_but_hide_protocol_markers() {
    let path = "  Studio/Пример-α.tmp";
    let message=format!("2 entries could not be deleted\n{path}: File in use (os error 32)\n  Studio/Résumé.txt: Access denied (os error 5)\n[zap-dir-v1:32=1;33=0;5=1;other=0]");
    let report = FailureReport::new(Method::Delete, 0, 0, vec![("Studio".into(), message)]);
    let ru = report.text(Russian);
    let en = report.text(English);
    assert!(ru.contains(&format!(
        "{path}: Файл используется другой программой (код Windows: 32)."
    )));
    assert!(ru.contains("Résumé.txt: Отказано в доступе (код Windows: 5)."));
    assert!(en.contains("File in use (os error 32)"));
    assert!(!ru.contains("zap-dir-v1") && !en.contains("zap-dir-v1"));
}
#[test]
fn corrupt_frames_are_rejected_before_any_selection_exists() {
    let report = example(0, 2, Method::Delete);
    let packet = encode(&report);
    for end in 0..packet.len() {
        assert!(FailureReport::read_from(&packet[..end]).is_err());
    }
    for pos in 0..packet.len() {
        let mut damaged = packet.clone();
        damaged[pos] ^= 0x20;
        assert!(
            FailureReport::read_from(damaged.as_slice()).is_err(),
            "mutated byte {pos}"
        );
    }
    let mut too_large = packet;
    too_large[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(FailureReport::read_from(too_large.as_slice()).is_err());
    let mut wrong = report.clone();
    wrong.total += 1;
    assert!(wrong.write_to(Vec::new()).is_err());
    let mut bad_threads = report.clone();
    bad_threads.threads = Some(65);
    assert!(bad_threads.write_to(Vec::new()).is_err());
    let mut null = report.clone();
    null.entries[0].path = "bad\0name".into();
    assert!(null.write_to(Vec::new()).is_err());
    let mut field = report;
    field.entries[0].error = "x".repeat(65537);
    assert!(field.write_to(Vec::new()).is_err());
}
#[test]
fn notice_and_report_are_incompatible_and_notices_only_accept_plain_text() {
    for lang in [Russian, English] {
        for notice in [
            Notice::selection_error(lang),
            Notice::request_error(lang),
            Notice::launch_error(lang),
        ] {
            let mut bytes = vec![];
            notice.write_to(&mut bytes).unwrap();
            assert_eq!(Notice::read_from(bytes.as_slice()).unwrap(), notice);
            assert!(FailureReport::read_from(bytes.as_slice()).is_err());
            for end in 0..bytes.len() {
                assert!(Notice::read_from(&bytes[..end]).is_err());
            }
            *bytes.last_mut().unwrap() ^= 1;
            assert!(Notice::read_from(bytes.as_slice()).is_err());
        }
    }
    let packet = encode(&example(41, 36, Method::Delete));
    assert!(Notice::read_from(packet.as_slice()).is_err());
    for value in [
        "".to_string(),
        "spoof\ncommand".into(),
        "abc\u{202e}txt".into(),
        "x".repeat(2049),
    ] {
        let mut notice = Notice::selection_error(Russian);
        notice.hint = value;
        assert!(notice.write_to(Vec::new()).is_err());
    }
}
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("zap-report-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, b"keep").unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn failed_file(path: &Path, error: &str) -> (PathBuf, String) {
    (path.to_path_buf(), error.into())
}
#[test]
fn only_unchanged_failed_files_return_to_manual_review() {
    let root = Fixture::new();
    let kept = root.file("Пример-α.tmp");
    let replaced = root.file("changed.tmp");
    let vanished = root.file("gone.tmp");
    let success = root.file("success.tmp");
    let protected = root.file("protected.tmp");
    let skipped = root.file("skipped.tmp");
    let mut ids = RetryIdentities::default();
    ids.capture(&[
        kept.clone(),
        replaced.clone(),
        vanished.clone(),
        success.clone(),
        protected.clone(),
        skipped.clone(),
        root.0.clone(),
    ]);
    let lock = "File locked (os error 33)";
    let report = roundtrip(
        &FailureReport::new(
            Method::Recycle,
            1,
            0,
            vec![
                failed_file(&kept, lock),
                failed_file(&kept, lock),
                failed_file(&replaced, lock),
                failed_file(&vanished, lock),
                failed_file(&root.0, "some entries inside directory failed"),
                failed_file(
                    &protected,
                    "refusing to delete dangerous path without extra confirmation: sample",
                ),
                failed_file(&skipped, "cancelled by user"),
            ],
        )
        .with_identities(ids),
    );
    assert_eq!(report.retry_candidates(), 3);
    std::fs::rename(&replaced, root.0.join("saved.tmp")).unwrap();
    std::fs::write(&replaced, b"replacement").unwrap();
    std::fs::remove_file(&vanished).unwrap();
    assert_eq!(report.retry_paths(), vec![kept.clone()]);
    assert_eq!(std::fs::read(&kept).unwrap(), b"keep");
    assert_eq!(std::fs::read(&replaced).unwrap(), b"replacement");
    assert_eq!(std::fs::read(&success).unwrap(), b"keep");
    // A second identity check at confirmation rejects a change made during review.
    std::fs::write(&kept, b"changed during confirmation").unwrap();
    assert!(report.retry_paths().is_empty());
}
#[test]
fn anonymous_or_untrusted_names_are_not_retry_authority() {
    let root = Fixture::new();
    let kept = root.file("file.txt");
    let report = FailureReport::new(
        Method::Delete,
        0,
        0,
        vec![failed_file(&kept, "Access denied")],
    );
    assert_eq!(report.retry_candidates(), 0);
    assert!(report.retry_paths().is_empty());
    let escaped = FailureReport::new(
        Method::Delete,
        0,
        0,
        vec![("x\ny\u{202e}.txt".into(), "Access denied".into())],
    );
    assert!(!escaped.entries[0].name().contains(['\n', '\u{202e}']));
    assert!(!escaped.entries[0].path_text().contains('\n'));
}
#[cfg(unix)]
#[test]
fn symlink_and_hardlink_substitutions_do_not_enter_review() {
    use std::os::unix::fs::symlink;
    let root = Fixture::new();
    let target = root.file("unchanged.txt");
    let link = root.0.join("link");
    symlink(&target, &link).unwrap();
    let other = root.file("second.txt");
    std::fs::hard_link(&other, root.0.join("hard")).unwrap();
    let mut ids = RetryIdentities::default();
    ids.capture(&[link.clone(), other.clone(), target.clone()]);
    let report = FailureReport::new(
        Method::Shred,
        0,
        0,
        vec![
            failed_file(&link, "in use"),
            failed_file(&other, "locked"),
            failed_file(&target, "in use"),
        ],
    )
    .with_identities(ids);
    assert_eq!(report.retry_candidates(), 1);
    std::fs::remove_file(&target).unwrap();
    symlink(&other, &target).unwrap();
    assert!(report.retry_paths().is_empty());
    assert_eq!(std::fs::read(&other).unwrap(), b"keep");
}
