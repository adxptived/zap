//! Non-destructive stress host for the Zap scale audit.
//!
//! Without arguments: exercise one million generated scan records. File-based
//! modes only read the marked temporary fixture created by run_scale.py.
//! The production deletion entry point is deliberately never called.
use glob::Pattern;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Barrier,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use zap::{
    delete::{preview_path, DeleteOptions},
    filter::FilterConfig,
    parallelism::{self, Impact},
    scan::{EntryKind, ScannedEntry},
    settings::Language,
    size::TreeStats,
    status::{presentation, StatusMode, StatusStore},
    stop,
};
const N: u64 = 1_000_000;
const FILES: u64 = 10_000;
const DISPATCH: u64 = 1_024;
fn timestamp(new: bool) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(if new { 1_609_459_200 } else { 946_684_800 })
}
fn filters(kind: &str) -> FilterConfig {
    let mut f = FilterConfig::default();
    if kind != "plain" {
        f.includes.push(Pattern::new("*.tmp").unwrap());
        f.excludes.push(Pattern::new("*.dat").unwrap());
    }
    if kind == "time" {
        f.min_size = Some(64);
        f.newer_than = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_262_304_000));
    }
    f
}
fn fixture() -> io::Result<PathBuf> {
    let Some(temp) = env::var_os("ZAP_SCALE_DIR") else {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "use the isolated run_scale.py fixture",
        ));
    };
    let base = PathBuf::from(temp);
    assert!(
        base.is_absolute()
            && base
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("zap-scale-")
    );
    assert_eq!(base.canonicalize()?, base);
    let flag = fs::read_to_string(base.join("owner"))?;
    assert_eq!(
        env::var("ZAP_SCALE_OWNER").ok().as_deref(),
        Some(flag.as_str())
    );
    assert_eq!(flag.len(), 32);
    let p = base.join("sample");
    assert!(p.is_dir() && p.canonicalize()? == p);
    Ok(p)
}
fn expect(kind: &str) -> TreeStats {
    let (files, dirs, bytes) = match kind {
        "plain" => (10_000, 101, 300_000),
        "mask" => (2_500, 0, 180_000),
        "time" => (625, 0, 80_000),
        _ => panic!("unexpected profile"),
    };
    TreeStats {
        files,
        dirs,
        entries: files + dirs,
        links: 0,
        bytes,
    }
}
/// Sample only between completed scans. VmHWM/ru_maxrss is measured
/// separately by the external test runner for the whole child lifetime.
fn between_passes() -> (i64, i64) {
    #[cfg(target_os = "linux")]
    {
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let rss = status
            .lines()
            .find_map(|line| {
                line.strip_prefix("VmRSS:")?
                    .split_whitespace()
                    .next()?
                    .parse::<i64>()
                    .ok()
            })
            .unwrap_or(-1);
        let open = fs::read_dir("/proc/self/fd")
            .map(|d| d.count() as i64)
            .unwrap_or(-1);
        (rss, open)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (-1, -1)
    }
}
fn preview(kind: &str, repeats: u64) -> io::Result<()> {
    let root = fixture()?;
    let f = filters(kind);
    let expected = expect(kind);
    let mut total = TreeStats::default();
    let now = Instant::now();
    let mut marks = [(-1, -1); 5];
    for pass in 1..=repeats {
        let v = preview_path(&root, &f, false)?;
        assert_eq!(v, expected);
        total += v;
        if let Some(index) = [1, 25, 50, 75, 100].iter().position(|n| *n == pass) {
            marks[index] = between_passes();
        }
    }
    println!(
        "RESULT files={} selected={} bytes={} selected_dirs={} iterations={} elapsed_ns={} rss_pass1={} rss_pass25={} rss_pass50={} rss_pass75={} rss_pass100={} fd_pass1={} fd_pass100={}",
        FILES * repeats,
        total.files,
        total.bytes,
        total.dirs,
        repeats,now.elapsed().as_nanos(),marks[0].0,marks[1].0,marks[2].0,marks[3].0,marks[4].0,marks[0].1,marks[4].1
    );
    Ok(())
}
/// A single producer, a bounded mailbox, one consumer and coalesced status.
/// This tests real Zap data types and callbacks, not the internal OS scan loop.
fn synthetic(target: u64, impact: Impact, cancel: bool) {
    let cap = parallelism::queue_capacity_for(parallelism::worker_count_for(None, impact), impact);
    let (tx, rx) = crossbeam_channel::bounded::<ScannedEntry>(cap);
    let store = StatusStore::new(StatusMode::Preview, Some(target));
    let counter = Arc::new(AtomicU64::new(0));
    let (updates, report) = (Arc::clone(&counter), store.clone());
    let opts = DeleteOptions::default()
        .with_impact(impact)
        .with_progress(Arc::new(move |done| {
            if done.is_multiple_of(DISPATCH) || done == target {
                report.update(|v| {
                    v.processed = done;
                    v.succeeded = done;
                });
                let s = report.snapshot();
                assert_eq!(s.processed, done);
                assert_eq!(s.entries_removed, 0);
                assert!(s.fraction().is_some_and(|f| (0.0..=1.0).contains(&f)));
                let h = presentation::build_hud_text(&s, Language::Russian, false, false);
                assert!(!h.status_title.is_empty());
                updates.fetch_add(1, Ordering::Relaxed);
            }
        }));
    let cb = opts.progress.as_ref().unwrap();
    let root = Path::new("generated");
    let filter = filters("time");
    let started = Instant::now();
    let producer = thread::spawn(move || {
        let mut high = 0;
        let mut sent = 0;
        for i in 0..target {
            stop::wait_if_paused();
            if stop::is_stop_requested() {
                break;
            }
            let ext = if i % 4 == 0 { "tmp" } else { "dat" };
            let path = root.join(format!("Группа_{:04}/résumé_{i:07}.{ext}", i / 1000));
            let entry = ScannedEntry {
                path,
                kind: EntryKind::File,
                file_size: Some(if i % 8 == 0 { 128 } else { 16 }),
                modified_time: Some(timestamp(i % 16 == 0)),
            };
            if tx.send(entry).is_err() {
                break;
            }
            sent += 1;
            high = high.max(tx.len());
        }
        (sent, high)
    });
    let mut seen = 0;
    let mut accepted = TreeStats::default();
    let mut cancelled = None;
    while let Ok(row) = rx.recv() {
        if filter.matches_relative(
            &row.path,
            root,
            matches!(row.kind, EntryKind::File),
            row.file_size,
            row.modified_time,
        ) {
            accepted += TreeStats::file(row.file_size.unwrap());
        }
        seen += 1;
        cb(seen);
        if cancel && seen == FILES {
            // The host initiates Stop and drops the consumer. A sender blocked by
            // backpressure must be released, even if the queue is full.
            cancelled = Some(Instant::now());
            stop::request_stop();
            break;
        }
    }
    let pending = rx.len();
    drop(rx);
    let (sent, high) = producer.join().unwrap();
    let stop_ns = cancelled.map(|t| t.elapsed().as_nanos()).unwrap_or(0);
    assert!(high <= cap && pending <= cap);
    assert!(sent >= seen && sent - seen <= cap as u64);
    assert_eq!(seen, if cancel { FILES } else { target });
    assert_eq!(accepted.files, seen / 16);
    assert_eq!(accepted.bytes, accepted.files * 128);
    let updates = counter.load(Ordering::Relaxed);
    assert_eq!(
        updates,
        if cancel {
            seen / DISPATCH
        } else {
            target.div_ceil(DISPATCH)
        }
    );
    store.update(|s| {
        s.processed = seen;
        s.succeeded = seen;
        s.not_started = target - seen;
        s.cancelled = cancel;
    });
    store.finish();
    let end = store.snapshot();
    assert!(end.finished && end.fraction().is_none() == cancel);
    assert_eq!(end.entries_removed, 0);
    assert_eq!(
        presentation::phase(&end, false, false),
        if cancel {
            presentation::Phase::Cancelled
        } else {
            presentation::Phase::Complete
        }
    );
    println!("RESULT files={seen} selected={} bytes={} callbacks={seen} updates={updates} queue_capacity={cap} high_water={high} pending={pending} sent={sent} elapsed_ns={} cancel_ns={stop_ns}",accepted.files,accepted.bytes,started.elapsed().as_nanos());
}
fn stop_preview(kind: &str, pre: bool) -> io::Result<()> {
    let p = fixture()?;
    let f = filters(kind);
    let start = Instant::now();
    let (result, end, requested) = if pre {
        let request = Instant::now();
        stop::request_stop();
        (preview_path(&p, &f, false), Instant::now(), request)
    } else {
        let barrier = Barrier::new(2);
        let signal = &barrier;
        thread::scope(|stopper| {
            let handle = stopper.spawn(move || {
                signal.wait();
                thread::sleep(Duration::from_millis(1));
                let request = Instant::now();
                stop::request_stop();
                request
            });
            barrier.wait();
            let r = preview_path(&p, &f, false);
            let done = Instant::now();
            let when = handle.join().unwrap();
            (r, done, when)
        })
    };
    let in_time = requested <= end;
    let (interrupted, files) = match result {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => (true, 0),
        Err(e) => return Err(e),
        Ok(v) => {
            assert_eq!(v, expect(kind));
            (false, v.files)
        }
    };
    println!(
        "RESULT elapsed_ns={} in_time={} interrupted={} completed_files={} cancel_ns={}",
        end.duration_since(start).as_nanos(),
        u8::from(in_time),
        u8::from(interrupted),
        files,
        end.saturating_duration_since(requested).as_nanos()
    );
    Ok(())
}
fn stop_paused() {
    stop::request_pause();
    let (tx, rx) = std::sync::mpsc::channel();
    let t = thread::spawn(move || {
        tx.send(()).unwrap();
        stop::wait_if_paused();
        assert!(stop::is_stop_requested());
    });
    rx.recv().unwrap();
    thread::sleep(Duration::from_millis(2));
    assert!(!t.is_finished());
    let at = Instant::now();
    stop::request_stop();
    t.join().unwrap();
    println!("RESULT cancel_ns={} interrupted=1", at.elapsed().as_nanos());
}
/// Linux exposes these counters only to the running process on some hosts.
/// They include startup and stdout, not directory-entry or stat call counts.
#[cfg(target_os = "linux")]
fn counters() {
    let data = fs::read_to_string("/proc/self/io").unwrap_or_default();
    let metric = |key: &str| {
        data.lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k == key {
                    v.trim().parse::<i64>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(-1)
    };
    println!(
        "IO rchar={} wchar={} syscr={} syscw={} read_bytes={} write_bytes={}",
        metric("rchar"),
        metric("wchar"),
        metric("syscr"),
        metric("syscw"),
        metric("read_bytes"),
        metric("write_bytes")
    );
}

fn main() -> io::Result<()> {
    stop::reset();
    let case = env::args().nth(1).unwrap_or_else(|| "synthetic".into());
    match case.as_str() {
        "synthetic" => synthetic(N, Impact::Balanced, false),
        "synthetic-small" => synthetic(FILES, Impact::Balanced, false),
        "synthetic-low" => synthetic(N, Impact::Low, false),
        "queue-stop" => synthetic(N, Impact::Balanced, true),
        "paused-stop" => stop_paused(),
        "paused-preview" => {
            stop::request_pause();
            stop_preview("plain", false)?;
        }
        "preview-plain" | "preview-mask" | "preview-time" => {
            preview(case.strip_prefix("preview-").unwrap(), 100)?
        }
        "once-plain" | "once-mask" | "once-time" => {
            preview(case.strip_prefix("once-").unwrap(), 1)?
        }
        "cancel-plain" | "cancel-mask" | "cancel-time" => {
            stop_preview(case.strip_prefix("cancel-").unwrap(), false)?
        }
        "preset-plain" | "preset-mask" | "preset-time" => {
            stop_preview(case.strip_prefix("preset-").unwrap(), true)?
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown fixture case",
            ))
        }
    }
    stop::reset();
    #[cfg(target_os = "linux")]
    counters();
    Ok(())
}
