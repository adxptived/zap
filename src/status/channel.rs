//! Versioned status and optional terminal failure report protocol over inherited anonymous pipes. No files,
//! shell commands, registry entries, window messages or named pipe endpoints.
//! The child may acknowledge a frame, hide the HUD, or ask the *same* worker
//! to stop. It has no way to add a path, restart work or change the method.
use super::{StatusMode, StatusSnapshot, StatusStore};
use crate::settings::{Language, Settings, StatusPlacement};
use std::{
    io::{self, Read, Write},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const MAGIC: [u8; 4] = *b"ZHD1";
const REPORT: u8 = 64;
const ACK: u8 = b'A';
const FINAL_ACK: u8 = b'F';
// Leave time for fallback before zapw's eight-second outer pipe deadline.
const FINAL_LIMIT: Duration = Duration::from_secs(5);
const STOP: u8 = b'S';
const DISMISS: u8 = b'D';
const MAX_LABEL: usize = 360;
const MAX_FRAME: usize = 896;
const POLL: Duration = Duration::from_millis(80);
const RESPONSE_LIMIT: Duration = Duration::from_secs(8);
const PLACEMENTS: [StatusPlacement; 7] = [
    StatusPlacement::BottomCenter,
    StatusPlacement::TopLeft,
    StatusPlacement::TopRight,
    StatusPlacement::BottomLeft,
    StatusPlacement::BottomRight,
    StatusPlacement::Custom,
    StatusPlacement::Taskbar,
];
const MODES: [StatusMode; 4] = [
    StatusMode::Delete,
    StatusMode::Recycle,
    StatusMode::Shred,
    StatusMode::Preview,
];

struct Frame {
    settings: Settings,
    snapshot: StatusSnapshot,
    stop: bool,
    pause: bool,
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Zap HUD frame")
}
fn take<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}
fn put_text(out: &mut Vec<u8>, value: &str) {
    let mut b = String::with_capacity(value.len().min(MAX_LABEL));
    for mut ch in value.chars() {
        if ch.is_control() || matches!(ch,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
            ch = ' ';
        }
        if b.len() + ch.len_utf8() > MAX_LABEL {
            break;
        }
        b.push(ch);
    }
    out.extend((b.len() as u16).to_le_bytes());
    out.extend(b.as_bytes());
}
fn get_text(input: &mut impl Read) -> io::Result<String> {
    let len = u16::from_le_bytes(take(input)?) as usize;
    if len > MAX_LABEL {
        return Err(invalid());
    }
    let mut bytes = vec![0; len];
    input.read_exact(&mut bytes)?;
    let text = String::from_utf8(bytes).map_err(|_| invalid())?;
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err(invalid());
    }
    Ok(text)
}
fn encode(s: &StatusSnapshot, settings: &Settings, stop: bool, pause: bool) -> Vec<u8> {
    let mut b = Vec::with_capacity(MAX_FRAME);
    b.extend(MAGIC);
    b.push(MODES.iter().position(|m| *m == s.mode).unwrap() as u8);
    b.push(
        (s.finished as u8)
            | ((s.cancelled as u8) << 1)
            | ((s.dismiss_for_report as u8) << 2)
            | ((stop as u8) << 3)
            | ((pause as u8) << 4)
            | ((s.total.is_some() as u8) << 5)
            | if s.report.is_some() { REPORT } else { 0 },
    );
    b.push(u8::from(settings.language.resolve() == Language::Russian));
    b.push(
        PLACEMENTS
            .iter()
            .position(|v| *v == settings.status.placement)
            .unwrap() as u8,
    );
    b.push(settings.status.dwell_seconds.clamp(1, 30));
    // Bit 1 opts out of button progress; older frames only carry the primary bit.
    b.push(
        u8::from(settings.status.monitor.eq_ignore_ascii_case("primary"))
            | (u8::from(!settings.status.taskbar_progress) << 1),
    );
    b.extend(settings.status.x.to_le_bytes());
    b.extend(settings.status.y.to_le_bytes());
    for count in [
        s.processed,
        s.total.unwrap_or(0),
        s.entries_removed,
        s.succeeded,
        s.failed,
        s.skipped,
        s.not_started,
        s.elapsed().as_millis().min(u64::MAX as u128) as u64,
    ] {
        b.extend(count.to_le_bytes());
    }
    put_text(&mut b, &s.target_label);
    put_text(&mut b, &s.message);
    debug_assert!(b.len() <= MAX_FRAME);
    b
}
fn decode(input: &mut impl Read) -> io::Result<Frame> {
    if take::<4>(input)? != MAGIC {
        return Err(invalid());
    }
    let [mode, flags, lang, placement, dwell, primary] = take(input)?;
    if flags > 127
        || flags & REPORT != 0 && flags & 5 != 1
        || flags & 4 != 0 && flags & 1 == 0
        || primary > 3
        || lang > 1
        || !(1..=30).contains(&dwell)
    {
        return Err(invalid());
    }
    let mode = *MODES.get(mode as usize).ok_or_else(invalid)?;
    let mut settings = Settings {
        language: if lang == 1 {
            Language::Russian
        } else {
            Language::English
        },
        ..Default::default()
    };
    settings.status.placement = *PLACEMENTS.get(placement as usize).ok_or_else(invalid)?;
    settings.status.dwell_seconds = dwell;
    settings.status.taskbar_progress = primary & 2 == 0;
    settings.status.monitor = if primary & 1 == 1 {
        "primary"
    } else {
        "invocation"
    }
    .into();
    settings.status.x = i32::from_le_bytes(take(input)?);
    settings.status.y = i32::from_le_bytes(take(input)?);
    let mut n = || -> io::Result<u64> { Ok(u64::from_le_bytes(take(input)?)) };
    let processed = n()?;
    let total = n()?;
    let entries_removed = n()?;
    let succeeded = n()?;
    let failed = n()?;
    let skipped = n()?;
    let not_started = n()?;
    let elapsed = Duration::from_millis(n()?);
    let target_label = get_text(input)?;
    let message = get_text(input)?;
    let report = if flags & REPORT != 0 {
        use crate::failure_report::{FailureReport, Method};
        let report = FailureReport::read_from(input)?;
        if !matches!(
            (mode, report.method),
            (StatusMode::Delete, Method::Delete)
                | (StatusMode::Recycle, Method::Recycle)
                | (StatusMode::Shred, Method::Shred)
        ) || report.failed_count() != failed
            || report.succeeded != succeeded
            || report.skipped != skipped.saturating_add(not_started)
            || flags & 32 == 0
            || report.total != total
        {
            return Err(invalid());
        }
        Some(Arc::new(report))
    } else {
        None
    };
    let now = Instant::now();
    let finished = flags & 1 != 0;
    let snapshot = StatusSnapshot {
        mode,
        processed,
        total: (flags & 32 != 0).then_some(total),
        entries_removed,
        succeeded,
        failed,
        skipped,
        not_started,
        target_label,
        message,
        finished,
        dismiss_for_report: flags & 4 != 0,
        report,
        cancelled: flags & 2 != 0,
        finished_at: finished.then_some(now),
        started: now.checked_sub(elapsed).ok_or_else(invalid)?,
    };
    Ok(Frame {
        settings,
        snapshot,
        stop: flags & 8 != 0,
        pause: flags & 16 != 0,
    })
}
#[derive(Default)]
struct Inbox {
    latest: Option<Frame>,
    closed: bool,
}
/// Exactly one queued update. Decode runs off the GPUI thread.
pub struct HudReader {
    pub settings: Settings,
    pub snapshot: StatusSnapshot,
    pub stop_requested: bool,
    pub pause_requested: bool,
    inbox: Arc<Mutex<Inbox>>,
    dismissed: bool,
    acknowledged: bool,
    accepted: bool,
    output: Box<dyn Write + Send>,
}
impl HudReader {
    pub fn open() -> io::Result<Self> {
        Self::from_streams(io::stdin(), io::stdout())
    }
    fn from_streams(
        mut input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
    ) -> io::Result<Self> {
        let first = decode(&mut input)?;
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        if !first.snapshot.finished {
            let shared = inbox.clone();
            thread::Builder::new()
                .name("zap-hud-frames".into())
                .spawn(move || {
                    while let Ok(update) = decode(&mut input) {
                        let end = update.snapshot.finished;
                        shared.lock().unwrap_or_else(|p| p.into_inner()).latest = Some(update);
                        if end {
                            break;
                        }
                    }
                    shared.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
                })?;
        }
        Ok(Self {
            settings: first.settings,
            snapshot: first.snapshot,
            stop_requested: first.stop,
            pause_requested: first.pause,
            inbox,
            dismissed: false,
            acknowledged: false,
            accepted: false,
            output: Box::new(output),
        })
    }
    fn send(&mut self, byte: u8) {
        let _ = self
            .output
            .write_all(&[byte])
            .and_then(|_| self.output.flush());
    }
    /// The window owner acknowledges only after creating its first GPUI frame.
    pub fn acknowledge(&mut self) {
        if !self.acknowledged && !self.dismissed {
            self.acknowledged = true;
            self.send(ACK);
        }
    }
    /// Only the visible view may accept a decoded terminal frame. A failed
    /// handoff leaves presentation to the worker's fallback instead.
    pub fn accept_terminal(&mut self) -> bool {
        if self.accepted {
            return true;
        }
        if !self.acknowledged
            || self.dismissed
            || !self.snapshot.finished
            || self.snapshot.dismiss_for_report
        {
            return false;
        }
        self.accepted = self
            .output
            .write_all(&[FINAL_ACK])
            .and_then(|_| self.output.flush())
            .is_ok();
        self.dismissed = !self.accepted;
        self.accepted
    }
    pub fn pump(&mut self) -> bool {
        let (update, closed) = {
            let mut b = self.inbox.lock().unwrap_or_else(|p| p.into_inner());
            (b.latest.take(), b.closed)
        };
        if let Some(frame) = update {
            self.snapshot = frame.snapshot;
            self.stop_requested |= frame.stop;
            self.pause_requested = frame.pause;
            if self.acknowledged && !self.snapshot.finished {
                self.send(ACK);
            }
        }
        !self.dismissed && !self.snapshot.dismiss_for_report && (!closed || self.snapshot.finished)
    }
    pub fn request_stop(&mut self) {
        if !self.dismissed
            && !self.stop_requested
            && !self.snapshot.finished
            && self.pump()
            && !self.snapshot.finished
        {
            self.stop_requested = true;
            self.send(STOP);
        }
    }
    pub fn dismiss(&mut self) {
        if !self.dismissed {
            self.dismissed = true;
            self.send(DISMISS);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Delivery {
    Accepted,
    /// Closed after the terminal frame was sent.
    Dismissed,
    /// Hidden while the job was still running: its result was never shown.
    HiddenEarly,
    Superseded,
}

fn wait_terminal(
    rx: &mpsc::Receiver<u8>,
    on_shown: &mut Option<impl FnOnce()>,
    limit: Duration,
) -> io::Result<Delivery> {
    let start = Instant::now();
    while start.elapsed() < limit {
        match rx.recv_timeout(limit.saturating_sub(start.elapsed())) {
            Ok(ACK) => {
                if let Some(notify) = on_shown.take() {
                    notify();
                }
            }
            Ok(FINAL_ACK) if on_shown.is_none() => return Ok(Delivery::Accepted),
            Ok(DISMISS) => return Ok(Delivery::Dismissed),
            Ok(STOP) => {} // Already finished; never stop a subsequent job.
            Ok(_) => return Err(invalid()),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "HUD disconnected before acceptance",
                ))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => break,
        }
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        "HUD terminal acknowledgement timed out",
    ))
}

fn drive(
    store: &StatusStore,
    settings: &Settings,
    mut output: impl Write,
    mut input: impl Read + Send + 'static,
    on_shown: impl FnOnce(),
) -> io::Result<Delivery> {
    let mut on_shown = Some(on_shown);
    use std::sync::mpsc::{sync_channel, RecvTimeoutError};
    let (tx, rx) = sync_channel(4);
    thread::Builder::new()
        .name("zap-hud-actions".into())
        .spawn(move || {
            while let Ok([action]) = take::<1>(&mut input) {
                if !matches!(action, ACK | FINAL_ACK | STOP | DISMISS)
                    || tx.send(action).is_err()
                    || matches!(action, DISMISS | FINAL_ACK)
                {
                    break;
                }
            }
        })?;
    let mut ready = true;
    let mut last = Instant::now();
    let mut stop = false;
    loop {
        let snapshot = store.snapshot();
        // One frame in flight, plus at most one terminal frame. This bounds
        // memory and pipe use even when the viewer is slow or disappears.
        if snapshot.finished || ready {
            output.write_all(&encode(
                &snapshot,
                settings,
                crate::stop::is_stop_requested(),
                crate::stop::is_paused(),
            ))?;
            if let Some(report) = snapshot.report {
                report.write_to(&mut output)?;
            }
            output.flush()?;
            if snapshot.dismiss_for_report {
                return Ok(Delivery::Superseded);
            }
            if snapshot.finished {
                return wait_terminal(&rx, &mut on_shown, FINAL_LIMIT);
            }
            ready = false;
            last = Instant::now();
        }
        if last.elapsed() >= RESPONSE_LIMIT {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HUD acknowledgement timed out",
            ));
        }
        let start = Instant::now();
        while start.elapsed() < POLL {
            match rx.recv_timeout(POLL.saturating_sub(start.elapsed())) {
                Ok(ACK) => {
                    ready = true;
                    if let Some(notify) = on_shown.take() {
                        notify();
                    }
                }
                Ok(STOP) if !stop => {
                    // Consume only a request from this child, while this job is active.
                    let guard = store.inner.lock().unwrap_or_else(|p| p.into_inner());
                    if !guard.finished {
                        crate::stop::request_stop();
                        stop = true;
                    }
                }
                Ok(STOP) => {}
                Ok(DISMISS) => return Ok(Delivery::HiddenEarly),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "HUD disconnected",
                    ))
                }
                Err(RecvTimeoutError::Timeout) => break,
                _ => return Err(invalid()),
            }
        }
    }
}
/// The worker owns the operation. GPUI owns all drawing and input.
/// Closing, replacing or losing the viewer never replays the operation.
pub fn spawn_hud(
    store: StatusStore,
    settings: &Settings,
) -> (thread::JoinHandle<bool>, mpsc::Receiver<()>) {
    // Buffered so a late ACK can never block the status channel.
    let (shown, receiver) = mpsc::sync_channel(1);
    let started = Instant::now();
    let settings = settings.clone();
    let handle = thread::spawn(move || {
        if !settings.status.enabled || std::env::var_os("ZAP_HEADLESS").is_some() {
            return false;
        }
        // Avoid a second window for immediately replaced reports.
        if store.snapshot().dismiss_for_report {
            return false;
        }
        let start = || -> io::Result<bool> {
            use std::process::{Command, Stdio};
            let path = std::env::current_exe()?.with_file_name("zapg.exe");
            let mut child = Command::new(path)
                .arg("--status-window")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let spawn_ms = started.elapsed().as_millis();
            let output = child.stdin.take().ok_or_else(invalid)?;
            let input = child.stdout.take().ok_or_else(invalid)?;
            let mut shown_ms = None;
            let result = drive(&store, &settings, output, input, || {
                shown_ms = Some(started.elapsed().as_millis());
                let _ = shown.send(());
            });
            // Keep diagnostic I/O off the first-frame path.
            drop(shown);
            crate::trace::stage(
                &crate::trace::operation_id(),
                "hud_channel_closed",
                &[
                    ("spawn_ms", spawn_ms.to_string()),
                    (
                        "shown_ms",
                        shown_ms.map_or_else(|| "unconfirmed".into(), |ms| ms.to_string()),
                    ),
                    ("ok", result.is_ok().to_string()),
                    (
                        "delivery",
                        match &result {
                            Ok(value) => format!("{value:?}"),
                            Err(error) => format!("{:?}", error.kind()),
                        },
                    ),
                ],
            );
            // Handled on a background thread: completion never waits for a user's
            // pointer to leave the notification or for them to dismiss it.
            let _ = thread::Builder::new()
                .name("zap-hud-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                });
            // A HUD hidden while the job was still running never showed its
            // outcome, so a later failure still needs a report.
            result.map(|delivery| delivery != Delivery::HiddenEarly)
        };
        start().unwrap_or_else(|_| {
            crate::failure_report::diagnostics("hud_unavailable", 1);
            false
        })
    });
    (handle, receiver)
}

#[cfg(test)]
#[path = "channel_tests.rs"]
mod tests;
