//! Explicit selections are small, even when a selected directory contains
//! millions of files. These tests never touch Explorer or an existing target.
use std::{
    cell::Cell,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{BufWriter, Write},
    path::PathBuf,
    process::Command,
    time::Instant,
};
use zap::{
    batch::{self, MAX_INPUT_BYTES, MAX_INPUT_PATHS, MAX_PATH_BYTES},
    cli,
    failure_report::{FailureReport, Method, Reason, RetryIdentities},
    settings::Language,
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("zap-limit-{:016x}", rand::random::<u64>()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn million_failure_stream() {
    let dir = Fixture::new();
    let first = dir.0.join("owned.tmp");
    fs::write(&first, "untouched").unwrap();
    let mut identities = RetryIdentities::default();
    identities.capture(std::slice::from_ref(&first));
    let start = Instant::now();
    let errors = (0..1_000_000usize).map(|i| {
        let path = if i == 0 {
            first.clone()
        } else {
            PathBuf::from(format!("Synthetic/entry-{i}.tmp"))
        };
        let message = if i % 2 == 0 {
            "File in use (os error 32)"
        } else {
            "Access denied (os error 5)"
        };
        (path, message.to_owned())
    });
    let report =
        FailureReport::from_failures(Method::Delete, 41, 2, errors).with_identities(identities);
    let summarize = start.elapsed();
    assert_eq!(report.total, 1_000_043);
    assert_eq!((report.succeeded, report.skipped), (41, 2));
    assert_eq!(report.entries.len(), MAX_INPUT_PATHS);
    assert_eq!(report.failed_count(), 1_000_000);
    assert_eq!(report.omitted_count(), 995_904);
    assert_eq!(
        report.groups(),
        vec![(Reason::Locked, 500_000), (Reason::Denied, 500_000)]
    );
    assert!(report.text(Language::Russian).contains("повтор отключён"));
    assert!(report.text(Language::English).contains("retry disabled"));
    assert_eq!(report.retry_candidates(), 0);
    assert!(!report.entries[0].retry_candidate());
    assert!(report.retry_paths().is_empty());
    let mut wire = Vec::new();
    report.write_to(&mut wire).unwrap();
    let recovered = FailureReport::read_from(wire.as_slice()).unwrap();
    assert_eq!(recovered, report);
    assert!(recovered.retry_paths().is_empty());
    assert_eq!(fs::read(first).unwrap(), b"untouched");
    println!("SCALE stream={} kept={} omitted={} locked=500000 denied=500000 retry=0 wire_bytes={} aggregate_us={} including_text_ipc_us={}",
        report.failed_count(), report.entries.len(), report.omitted_count(), wire.len(),
        summarize.as_micros(), start.elapsed().as_micros());
}

#[test]
fn large_fields_shorten_the_sample_before_the_count_limit() {
    let report = FailureReport::from_failures(
        Method::Delete,
        0,
        0,
        (0..300).map(|i| (PathBuf::from(format!("synthetic-{i}")), "x".repeat(65_536))),
    );
    assert!(report.entries.len() < 300);
    assert!(report.entries.len() > 200);
    assert_eq!(report.failed_count(), 300);
    assert_eq!(report.groups(), [(Reason::Other, 300)]);
    let mut wire = Vec::new();
    report.write_to(&mut wire).unwrap();
    assert!(wire.len() <= 16 * 1024 * 1024 + 32);
    assert_eq!(FailureReport::read_from(wire.as_slice()).unwrap(), report);
    let all_omitted = FailureReport::new(
        Method::Recycle,
        0,
        0,
        vec![(PathBuf::from("oversized"), "x".repeat(65_537))],
    );
    assert!(all_omitted.entries.is_empty());
    wire.clear();
    all_omitted.write_to(&mut wire).unwrap();
    let decoded = FailureReport::read_from(wire.as_slice()).unwrap();
    assert_eq!(decoded.omitted_count(), 1);
    assert_eq!(decoded.groups(), [(Reason::Other, 1)]);
    assert_eq!(decoded.retry_candidates(), 0);
}

#[test]
fn million_manifest_rejected_before_consumption() {
    let dir = Fixture::new();
    let list = dir.0.join("owned.paths");
    let first = dir.0.join("first.txt");
    fs::write(&first, "first").unwrap();
    fs::write(dir.0.join("a"), "other").unwrap();
    batch::write_paths_file(&list, std::slice::from_ref(&first)).unwrap();
    // Actual physical rows, not a virtual stream. All rows are valid;
    // duplicate paths must count towards the budget before deduplication.
    {
        let mut out = BufWriter::new(OpenOptions::new().append(true).open(&list).unwrap());
        let row = if cfg!(windows) { "0061\n" } else { "61\n" };
        for _ in 1..1_000_000 {
            out.write_all(row.as_bytes()).unwrap();
        }
        out.flush().unwrap();
    }
    let size = list.metadata().unwrap().len();
    let start = Instant::now();
    let err = batch::read_paths_file(&list).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    let first_rejection = start.elapsed();
    assert!(batch::read_and_remove_paths_file(&list).is_err());
    for (program, worker) in [
        (env!("CARGO_BIN_EXE_zap"), false),
        (env!("CARGO_BIN_EXE_zapw"), true),
    ] {
        let mut cmd = Command::new(program);
        cmd.current_dir(&dir.0)
            .env("ZAP_HEADLESS", "1")
            .env("ZAP_BATCH_ROOT", dir.0.join("batches"))
            .env("APPDATA", &dir.0)
            .env("LOCALAPPDATA", &dir.0)
            .env("HOME", &dir.0)
            .env("XDG_CONFIG_HOME", &dir.0)
            .env("TMPDIR", &dir.0)
            .env("TMP", &dir.0)
            .env("TEMP", &dir.0);
        if worker {
            cmd.arg("--zapw-worker");
        }
        // Regression check the actual deletion entry points, in a fresh
        // directory containing only two sentinel files owned by this test.
        let result = cmd
            .args(["--yes", "--no-journal", "--consume-paths-file"])
            .arg(&list)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(1),
            "worker={worker}; unexpected status"
        );
        assert_eq!(list.metadata().unwrap().len(), size);
        assert_eq!(fs::read(&first).unwrap(), b"first");
        assert_eq!(fs::read(dir.0.join("a")).unwrap(), b"other");
    }
    println!("SCALE manifest_rows=1000000 manifest_bytes={size} sentinel_files=2 consumed=0 zap_exit=1 zapw_exit=1 reject_us={} including_children_us={}",
        first_rejection.as_micros(), start.elapsed().as_micros());
}

#[test]
fn reject_corrupt_tail_without_removing_either_manifest() {
    let dir = Fixture::new();
    let a = dir.0.join("first.paths");
    let b = dir.0.join("last.paths");
    let valid = dir.0.join("fixture.txt");
    batch::write_paths_file(&a, std::slice::from_ref(&valid)).unwrap();
    let long_line = "6".repeat(2 * MAX_PATH_BYTES + 256);
    for bad in ["", "not-hex\n", "61", "0000\n", "\n", &long_line] {
        batch::write_paths_file(&b, std::slice::from_ref(&valid)).unwrap();
        if bad.is_empty() {
            fs::write(&b, "").unwrap();
        } else {
            OpenOptions::new()
                .append(true)
                .open(&b)
                .unwrap()
                .write_all(bad.as_bytes())
                .unwrap();
        }
        assert!(cli::parse_args([
            OsString::from("--consume-paths-file"),
            a.clone().into_os_string(),
            OsString::from("--consume-paths-file"),
            b.clone().into_os_string()
        ])
        .is_err());
        assert!(a.exists() && b.exists());
    }
}

#[test]
fn aggregate_budget_is_checked_before_dedup_and_consumption() {
    let dir = Fixture::new();
    let a = dir.0.join("first.paths");
    let b = dir.0.join("last.paths");
    let same = PathBuf::from("same");
    let roots = vec![same.clone(); MAX_INPUT_PATHS];
    batch::write_paths_file(&a, &roots).unwrap();
    batch::write_paths_file(&b, std::slice::from_ref(&same)).unwrap();
    assert!(batch::validate_input(&roots).is_ok());
    assert!(batch::validate_combined_refs(
        roots.iter().map(|p| p.as_path()),
        std::slice::from_ref(&same)
    )
    .is_err());
    for tail in [
        vec![same.clone().into_os_string()],
        vec!["--".into(), same.clone().into_os_string()],
        vec!["--consume-paths-file".into(), b.clone().into_os_string()],
    ] {
        let args = [
            OsString::from("--consume-paths-file"),
            a.clone().into_os_string(),
        ];
        assert!(cli::parse_args(args.into_iter().chain(tail)).is_err());
        assert!(a.exists() && b.exists());
    }
    let unit = if cfg!(windows) { 2 } else { 1 };
    let mut bytes =
        vec![PathBuf::from("a".repeat(MAX_INPUT_BYTES / unit / MAX_INPUT_PATHS)); MAX_INPUT_PATHS];
    batch::validate_input(&bytes).unwrap();
    bytes[0].as_mut_os_string().push("a");
    assert!(batch::validate_input(&bytes).is_err());
    let mut one = PathBuf::from("a".repeat(MAX_PATH_BYTES / unit));
    batch::validate_input(std::slice::from_ref(&one)).unwrap();
    one.as_mut_os_string().push("a");
    assert!(batch::validate_input(&[one]).is_err());
}

#[test]
fn million_argument_iterator_is_not_collected() {
    let count = Cell::new(0);
    let args = (0..1_000_000).map(|_| {
        count.set(count.get() + 1);
        OsString::from("a")
    });
    assert!(cli::parse_args(args).is_err());
    assert!(count.get() <= 2 * MAX_INPUT_PATHS + 129);
    println!("SCALE argv_available=1000000 argv_consumed={}", count.get());
}

#[test]
fn group_counted_once_and_overflow_rejects_the_whole_queue() {
    let dir = Fixture::new();
    let lock_file = dir.0.join("group.lock");
    let queue = dir.0.join("queue");
    let roots: Vec<_> = (0..MAX_INPUT_PATHS)
        .map(|i| PathBuf::from(format!("item-{i}")))
        .collect();
    for overflow in [false, true] {
        let lock = batch::try_acquire_lock(&lock_file).unwrap();
        batch::write_batch_paths(&queue, &roots).unwrap();
        if overflow {
            batch::write_batch_paths(&queue, &[PathBuf::from("extra")]).unwrap();
        }
        let res = batch::finish_group(&queue, &lock_file, Some(lock));
        if overflow {
            assert!(res.is_err());
        } else {
            assert_eq!(res.unwrap().len(), MAX_INPUT_PATHS);
        }
        assert!(!lock_file.exists());
        assert!(batch::try_read_batch_paths(&queue).unwrap().is_empty());
    }
}
