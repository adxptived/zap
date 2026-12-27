use super::*;
use crate::status::presentation::{build_hud_text, phase, Phase};
use std::io::Cursor;
#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);
impl Write for Sink {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn fake() -> StatusSnapshot {
    let mut s = StatusSnapshot::new(StatusMode::Delete, Some(77));
    s.target_label = "Studio 2026".into();
    s.message = "Проверка".into();
    s.processed = 41;
    s.succeeded = 41;
    s
}
fn bytes(s: &StatusSnapshot) -> Vec<u8> {
    encode(
        s,
        &Settings {
            language: Language::Russian,
            ..Default::default()
        },
        false,
        false,
    )
}
#[test]
fn all_modes_placements_and_control_flags_roundtrip() {
    for mode in MODES {
        for pos in PLACEMENTS {
            for language in [Language::English, Language::Russian] {
                let mut settings = Settings {
                    language,
                    ..Default::default()
                };
                settings.status.placement = pos;
                settings.status.taskbar_progress = language == Language::English;
                settings.status.x = -99;
                settings.status.y = 197;
                settings.status.monitor = "primary".into();
                settings.status.dwell_seconds = 29;
                let mut s = fake();
                s.mode = mode;
                for (stop, pause) in [(false, false), (true, false), (false, true), (true, true)] {
                    let b = encode(&s, &settings, stop, pause);
                    let decoded = decode(&mut b.as_slice()).unwrap();
                    assert_eq!(decoded.snapshot.mode, mode);
                    assert_eq!(decoded.settings.status, settings.status);
                    assert_eq!(decoded.snapshot.target_label, s.target_label);
                    assert_eq!(decoded.snapshot.message, s.message);
                    assert_eq!(decoded.snapshot.total, Some(77));
                    assert_eq!(decoded.snapshot.succeeded, 41);
                    assert_eq!((decoded.stop, decoded.pause), (stop, pause));
                    assert_eq!(decoded.settings.language, language);
                    assert_eq!(
                        phase(&decoded.snapshot, stop, pause),
                        if stop {
                            Phase::StopRequested
                        } else if pause {
                            Phase::PauseRequested
                        } else {
                            Phase::Working
                        }
                    );
                }
            }
        }
    }
}
#[test]
fn corrupt_truncated_or_overlong_status_is_rejected() {
    let b = bytes(&fake());
    for end in 0..b.len() {
        assert!(
            decode(&mut &b[..end]).is_err(),
            "accepted a prefix of length {end}"
        );
    }
    for (offset, bad) in [
        (0, 0),
        (4, 9),
        (5, 64),
        (5, 4),
        (6, 7),
        (7, 11),
        (8, 31),
        (8, 0),
        (9, 7),
        (82, 255),
        (83, 255),
        (85, 0xff),
    ] {
        let mut data = b.clone();
        data[offset] = bad;
        assert!(
            decode(&mut data.as_slice()).is_err(),
            "accepted corrupt field {offset}"
        );
    }
    let mut s = fake();
    s.target_label = "α\nβ\u{202e}x".repeat(1000);
    s.message = "z".repeat(8000);
    let record = bytes(&s);
    assert!(record.len() <= MAX_FRAME);
    let decoded = decode(&mut record.as_slice()).unwrap();
    assert!(
        decoded.snapshot.target_label.len() <= MAX_LABEL
            && !decoded.snapshot.target_label.contains(['\n', '\u{202e}'])
    );
    assert_eq!(decoded.snapshot.message.len(), MAX_LABEL);
}
#[test]
fn stale_stop_and_dismissal_are_idempotent() {
    let mut s = fake();
    s.finished = true;
    s.failed = 36;
    let output = Sink::default();
    let mut reader = HudReader::from_streams(Cursor::new(bytes(&s)), output.clone()).unwrap();
    reader.acknowledge();
    reader.acknowledge();
    reader.request_stop();
    assert_eq!(phase(&reader.snapshot, false, false), Phase::Incomplete);
    assert_ne!(
        build_hud_text(&reader.snapshot, Language::Russian, false, false).right_metric,
        "100%"
    );
    reader.dismiss();
    reader.dismiss();
    reader.request_stop();
    assert!(!reader.pump());
    assert_eq!(output.0.lock().unwrap().as_slice(), &[ACK, DISMISS]);
}
#[test]
fn reader_only_requests_stop_once_and_disconnect_is_not_success() {
    let s = fake();
    let out = Sink::default();
    let inbox = Arc::new(Mutex::new(Inbox::default()));
    let mut h = HudReader {
        settings: Settings::default(),
        snapshot: s,
        stop_requested: false,
        pause_requested: false,
        inbox: inbox.clone(),
        dismissed: false,
        acknowledged: false,
        accepted: false,
        output: Box::new(out.clone()),
    };
    h.request_stop();
    h.request_stop();
    assert_eq!(out.0.lock().unwrap().as_slice(), &[STOP]);
    assert!(h.stop_requested);
    inbox.lock().unwrap().closed = true;
    assert!(!h.pump());
    assert!(!h.snapshot.finished);
}
#[test]
fn only_first_ack_releases_worker_while_operation_is_active() {
    let store = StatusStore::new(StatusMode::Delete, None);
    let mut notifications = 0;
    let mut out = Vec::new();
    drive(
        &store,
        &Settings::default(),
        &mut out,
        Cursor::new([ACK, ACK, DISMISS]),
        || {
            assert!(!store.snapshot().finished);
            notifications += 1;
        },
    )
    .unwrap();
    assert_eq!(notifications, 1);
    assert!(!decode(&mut out.as_slice()).unwrap().snapshot.finished);
}

#[test]
fn parent_only_sends_status_and_hide_does_not_stop() {
    let store = StatusStore::new(StatusMode::Preview, None);
    let mut out = Vec::new();
    drive(
        &store,
        &Settings::default(),
        &mut out,
        Cursor::new([DISMISS]),
        || panic!("dismiss is not a visible frame"),
    )
    .unwrap();
    assert_eq!(
        decode(&mut out.as_slice()).unwrap().snapshot.mode,
        StatusMode::Preview
    );
    assert!(!store.snapshot().finished);
    assert!(drive(
        &store,
        &Settings::default(),
        Vec::new(),
        Cursor::new(*b"X"),
        || panic!("invalid action")
    )
    .is_err());
}
#[test]
fn terminal_report_stays_in_the_hud_and_roundtrips_without_replaying_work() {
    use crate::failure_report::{FailureReport, Method};
    for (mode, method) in [
        (StatusMode::Delete, Method::Delete),
        (StatusMode::Recycle, Method::Recycle),
        (StatusMode::Shred, Method::Shred),
    ] {
        let report = Arc::new(FailureReport::new(
            method,
            17,
            0,
            vec![("locked-文件.txt".into(), "File in use (os error 32)".into())],
        ));
        let store = StatusStore::new(mode, Some(18));
        store.update(|s| {
            s.succeeded = 17;
            s.failed = 1;
            s.report = Some(report.clone());
        });
        store.finish();
        let mut out = Vec::new();
        drive(
            &store,
            &Settings::default(),
            &mut out,
            Cursor::new([ACK, FINAL_ACK]),
            || {},
        )
        .unwrap();
        let actions = Sink::default();
        let mut hud = HudReader::from_streams(Cursor::new(out.clone()), actions.clone()).unwrap();
        assert!(!hud.accept_terminal());
        hud.acknowledge();
        assert!(hud.pump());
        assert_eq!(*actions.0.lock().unwrap(), [ACK]);
        assert!(hud.accept_terminal());
        assert!(hud.accept_terminal());
        assert_eq!(*actions.0.lock().unwrap(), [ACK, FINAL_ACK]);
        assert_eq!(hud.snapshot.report.as_ref(), Some(&report));
        assert!(hud.snapshot.finished && !hud.snapshot.dismiss_for_report);
        assert!(decode(&mut &out[..out.len() - 1]).is_err());
        let mut corrupt = out.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        assert!(decode(&mut corrupt.as_slice()).is_err());
        out[4] = 3; // A preview must never accept a destructive operation's report.
        assert!(decode(&mut out.as_slice()).is_err());
    }
}

#[test]
fn terminal_result_is_not_lost_or_replayed() {
    let store = StatusStore::new(StatusMode::Delete, Some(1));
    store.dismiss_for_report();
    let mut out = Vec::new();
    drive(
        &store,
        &Settings::default(),
        &mut out,
        Cursor::new([]),
        || panic!("no ACK"),
    )
    .unwrap();
    let mut h = HudReader::from_streams(Cursor::new(out), Sink::default()).unwrap();
    assert!(h.snapshot.dismiss_for_report && h.snapshot.finished && !h.pump());
}
#[test]
fn real_child_reads_inherited_pipe_without_a_gui() {
    const CHILD: &str = "ZAP_TEST_HUD_STREAM_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let mut reader = HudReader::open().unwrap();
        assert_eq!(reader.settings.language, Language::Russian);
        assert_eq!(reader.snapshot.succeeded, 41);
        reader.acknowledge();
        let t = Instant::now();
        while reader.pump() && !reader.snapshot.finished && t.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(reader.snapshot.finished && reader.snapshot.dismiss_for_report);
        assert_eq!(reader.snapshot.failed, 36);
        assert!(!reader.pump());
        return;
    }
    use std::process::{Command, Stdio};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "status::channel::tests::real_child_reads_inherited_pipe_without_a_gui",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut s = fake();
    let mut stream = child.stdin.take().unwrap();
    stream.write_all(&bytes(&s)).unwrap();
    s.finished = true;
    s.failed = 36;
    s.dismiss_for_report = true;
    stream.write_all(&bytes(&s)).unwrap();
    drop(stream);
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("1 passed"));
}

#[test]
fn terminal_requires_acceptance_not_progress_or_eof() {
    let store = StatusStore::new(StatusMode::Delete, Some(1));
    store.finish();
    let run = |actions: &[u8]| {
        drive(
            &store,
            &Settings::default(),
            Vec::new(),
            Cursor::new(actions.to_vec()),
            || {},
        )
    };
    assert_eq!(
        run(&[ACK, ACK]).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(
        run(&[FINAL_ACK]).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert_eq!(run(&[ACK, DISMISS]).unwrap(), Delivery::Dismissed);
    assert_eq!(run(&[ACK, STOP, FINAL_ACK]).unwrap(), Delivery::Accepted);
    let (_tx, rx) = mpsc::channel();
    assert_eq!(
        wait_terminal(&rx, &mut Some(|| {}), Duration::from_millis(5))
            .unwrap_err()
            .kind(),
        io::ErrorKind::TimedOut
    );
}

#[test]
fn hidden_status_window_does_not_suppress_subsequent_error_report() {
    use crate::failure_report::{FailureReport, Method};

    let store = StatusStore::new(StatusMode::Delete, Some(2));
    let mut shown = 0;
    let mut out = Vec::new();
    let delivery = drive(
        &store,
        &Settings::default(),
        &mut out,
        Cursor::new([ACK, DISMISS]),
        || shown += 1,
    )
    .unwrap();
    assert_eq!(shown, 1);
    assert_eq!(delivery, Delivery::HiddenEarly);
    assert_ne!(delivery, Delivery::Accepted);
    assert_ne!(delivery, Delivery::Dismissed);

    // Subsequent failure after the HUD was hidden must remain intact for fallback reporting.
    let report = Arc::new(FailureReport::new(
        Method::Delete,
        1,
        0,
        vec![("locked.txt".into(), "File in use (os error 32)".into())],
    ));
    store.update(|s| {
        s.succeeded = 1;
        s.failed = 1;
        s.report = Some(report.clone());
    });
    store.finish();
    let snap = store.snapshot();
    assert!(snap.finished && snap.failed == 1 && snap.report.as_ref() == Some(&report));

    // A dismissed reader must never accept or acknowledge a later terminal error frame.
    let mut stream = bytes(&fake());
    let mut terminal = fake();
    terminal.total = Some(2);
    terminal.succeeded = 1;
    terminal.failed = 1;
    terminal.finished = true;
    terminal.report = Some(report);
    stream.extend(bytes(&terminal));
    terminal
        .report
        .as_ref()
        .unwrap()
        .write_to(&mut stream)
        .unwrap();

    let actions = Sink::default();
    let mut reader = HudReader::from_streams(Cursor::new(stream), actions.clone()).unwrap();
    reader.acknowledge();
    reader.dismiss();
    assert!(!reader.pump());
    assert!(!reader.accept_terminal());
    assert_eq!(actions.0.lock().unwrap().as_slice(), &[ACK, DISMISS]);
}
