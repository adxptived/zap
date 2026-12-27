//! Compact worker status window. GPUI is the only renderer. The worker has no
//! window, receives no files from this view and accepts only graceful Stop or
//! dismissal. The shared controller below is exercised without a GPU as well.
use std::time::Duration;
use zap::{
    settings::{Language, StatusPlacement, StatusSettings},
    status::{
        placement_origin,
        presentation::{build_hud_text, phase, Command, Control, Phase},
        StatusSnapshot,
    },
};

#[cfg(windows)]
pub use view::{launch, preview};

const WIDTH: i32 = 336;
const HEIGHT: i32 = 128;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Hide,
    Copy,
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Dismiss,
    Copy,
    Stop,
}

fn effect(target: Target, current: Phase) -> Option<Effect> {
    match target {
        Target::Hide => (!current.terminal()).then_some(Effect::Dismiss),
        Target::Copy => Some(Effect::Copy),
        Target::Action => current.command(Control::Action).map(|cmd| match cmd {
            Command::Dismiss => Effect::Dismiss,
            Command::Stop => Effect::Stop,
        }),
    }
}

#[derive(Default)]
struct Interaction {
    focus: Option<Target>,
    pressed: Option<(Target, Effect)>,
    stop_sent: bool,
    dismissed: bool,
}

impl Interaction {
    fn current(&self, s: &StatusSnapshot, stop: bool, pause: bool) -> Phase {
        phase(s, stop || self.stop_sent, pause)
    }

    fn focus_next(&mut self, current: Phase, reverse: bool) {
        let mut order = [Target::Hide, Target::Copy, Target::Action];
        if reverse {
            order.reverse();
        }
        let start = order
            .iter()
            .position(|t| Some(*t) == self.focus)
            .map_or(0, |i| i + 1);
        self.focus = order
            .into_iter()
            .cycle()
            .skip(start)
            .take(3)
            .find(|target| effect(*target, current).is_some());
    }

    fn begin(&mut self, target: Target, current: Phase) {
        self.focus = None;
        self.pressed = effect(target, current).map(|cmd| (target, cmd));
    }

    fn release(&mut self, target: Target, current: Phase) -> Option<Effect> {
        let (down, cmd) = self.pressed.take()?;
        // A late pointer-up on a Stop button that became Close must
        // neither discard the result nor send a second command.
        if target != down || effect(target, current) != Some(cmd) {
            return None;
        }
        self.once(cmd, current)
    }

    fn key(
        &mut self,
        key: &str,
        ctrl: bool,
        shift: bool,
        held: bool,
        current: Phase,
    ) -> Option<Effect> {
        if held || self.dismissed {
            return None;
        }
        self.pressed = None;
        let cmd = match (key, ctrl, shift) {
            ("escape", false, false) => Effect::Dismiss,
            ("c", true, false) => Effect::Copy,
            ("tab", false, _) => {
                self.focus_next(current, shift);
                return None;
            }
            ("enter" | "space", false, false) => effect(self.focus?, current)?,
            _ => return None,
        };
        self.once(cmd, current)
    }

    fn once(&mut self, cmd: Effect, current: Phase) -> Option<Effect> {
        if self.dismissed {
            return None;
        }
        match cmd {
            Effect::Stop
                if self.stop_sent || current.terminal() || current == Phase::StopRequested =>
            {
                return None
            }
            Effect::Stop => {
                self.stop_sent = true;
                self.focus = Some(Target::Hide);
            }
            Effect::Dismiss => self.dismissed = true,
            Effect::Copy => {}
        }
        Some(cmd)
    }
}

#[derive(Default)]
struct Dwell {
    elapsed: Duration,
    started: bool,
}
impl Dwell {
    /// Charge only visible, idle time. Start on the first terminal frame,
    /// not at the worker timestamp (startup can outlast the operation).
    fn expired(&mut self, delta: Duration, terminal: bool, hold: bool, seconds: u8) -> bool {
        if !terminal {
            return false;
        }
        if !self.started {
            self.started = true;
            return false;
        }
        if hold {
            return false;
        }
        self.elapsed = self.elapsed.saturating_add(delta);
        self.elapsed >= Duration::from_secs(seconds.clamp(1, 30).into())
    }
}

/// Never put a target, a name or an error message on the clipboard. These
/// strings are composed solely from local labels, counters and elapsed time.
fn summary(s: &StatusSnapshot, lang: Language, stop: bool, pause: bool) -> String {
    let t = build_hud_text(s, lang, stop, pause);
    format!("Zap {}\n{}\n{}", t.brand_hint, t.status_title, t.telemetry)
}

/// An unknown total has no fractional fill. Never imply success on
/// cancellation, a failed operation or a still-running last item.
fn progress(s: &StatusSnapshot, current: Phase) -> Option<f32> {
    match current {
        Phase::Complete => Some(1.),
        Phase::Error | Phase::Incomplete | Phase::Cancelled => {
            let succeeded = s.succeeded as u128;
            let total = succeeded
                + u128::from(s.failed)
                + u128::from(s.skipped)
                + u128::from(s.not_started);
            (total > 0).then(|| (succeeded as f32 / total as f32).min(1. - f32::EPSILON))
        }
        _ => s.fraction().map(|n| n.min(0.99)),
    }
}

/// While live, the track describes work processed, never a success rate.
/// At rest its parts are succeeded / failed / neutral (skipped + pending).
fn segments(s: &StatusSnapshot, current: Phase) -> (f32, f32) {
    let good = progress(s, current).unwrap_or_default();
    if !current.terminal() || s.failed == 0 {
        return (good, 0.);
    }
    let total = u128::from(s.succeeded)
        + u128::from(s.failed)
        + u128::from(s.skipped)
        + u128::from(s.not_started);
    let bad = s.failed as f32 / total as f32;
    (good, bad.min(1. - good))
}

fn compact_target(text: &str, compact: bool) -> String {
    let clean:String=text.chars().map(|ch| {
        if ch.is_control() || matches!(ch,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}') {
            '\u{fffd}'
        } else {
            ch
        }
    }).collect();
    // Preserve a suffix on small work areas instead of clipping the extension
    // a second time at the right edge after abbreviation.
    let (head, tail) = if compact { (15, 13) } else { (24, 18) };
    if clean.chars().count() <= head + tail + 1 {
        return clean;
    }
    let mut result = clean.chars().take(head).collect::<String>();
    result.push('…');
    result.extend(
        clean
            .chars()
            .rev()
            .take(tail)
            .collect::<Vec<_>>()
            .into_iter()
            .rev(),
    );
    result
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}
fn position(status: &StatusSettings, work: [i32; 4], dpi: u32) -> Placement {
    let dpi = dpi.clamp(96, 960);
    let [l, t, r, b] = work;
    let (x, y) = placement_origin(
        status.placement,
        l,
        t,
        r,
        b,
        WIDTH,
        HEIGHT,
        status.x,
        status.y,
        dpi,
    );
    let scale = dpi as f32 / 96.;
    Placement {
        x,
        y,
        width: ((WIDTH as f32 * scale).round() as i32).min((r - l).max(1)),
        height: ((HEIGHT as f32 * scale).round() as i32).min((b - t).max(1)),
    }
}

#[derive(Clone, Copy)]
struct Screen {
    work: [i32; 4],
    dpi: u32,
    bar: Option<[i32; 4]>,
}
// Auto-hidden or vertical bars have no safe horizontal slot. Use the usual HUD.
fn usable_bar(
    [l, t, r, b]: [i32; 4],
    work: [i32; 4],
    [x, y, right, bottom]: [i32; 4],
    dpi: u32,
) -> bool {
    x == l
        && right == r
        && y >= t
        && bottom <= b
        && (bottom <= work[1] || y >= work[3])
        && bottom - y >= (24 * dpi / 96) as i32
        && right - x >= (180 * dpi / 96) as i32
}
impl Screen {
    fn place(self, status: &StatusSettings) -> Placement {
        let Some([l, t, r, b]) = self.bar else {
            return position(status, self.work, self.dpi);
        };
        let scale = self.dpi as f32 / 96.;
        let width = (176. * scale).round() as i32;
        let height = ((32. * scale).round() as i32).min(b - t);
        let offset = ((status.x as f32 * scale).round() as i32).clamp(0, r - l - width);
        Placement {
            x: l + offset,
            y: t + (b - t - height) / 2,
            width,
            height,
        }
    }
    fn dragged(self, status: &mut StatusSettings, x: i32, y: i32) -> Placement {
        let p = self.place(status);
        let [l, t, r, b] = self.bar.unwrap_or(self.work);
        let logical = |v: i32| (v as f64 * 96. / self.dpi as f64).round() as i32;
        status.x = logical((x - l).clamp(0, r - l - p.width));
        if self.bar.is_none() {
            status.placement = StatusPlacement::Custom;
            status.y = logical((y - t).clamp(0, b - t - p.height));
        }
        self.place(status)
    }
    fn details(self, status: &StatusSettings) -> Placement {
        let strip = self.place(status);
        let mut p = position(status, self.work, self.dpi);
        p.x = (strip.x + (strip.width - p.width) / 2).clamp(self.work[0], self.work[2] - p.width);
        if strip.y < self.work[1] {
            p.y = self.work[1] + (self.work[3] - p.y - p.height);
        }
        p
    }
}

#[cfg(windows)]
mod view {
    use super::*;
    use crate::gpui_ui::{assets::ZapAssets, theme::Theme};
    use gpui::{
        div, point, prelude::*, px, size, svg, App, Application, Bounds, ClipboardItem, Context,
        FocusHandle, FontWeight, KeyDownEvent, MouseButton, Window, WindowBounds, WindowKind,
        WindowOptions,
    };
    use std::{cell::Cell, io, rc::Rc, time::Instant};
    use zap::status::{format_count, HudReader, StatusMode};

    /// GPUI 0.2.2 does not honor WindowOptions.focus on Windows. Open hidden,
    /// then place *that same GPUI window* without stealing Explorer's focus.
    /// Win32 here only queries the work area/DPI and positions the host window.
    /// No second HWND, native controls, painting, input hooks or system prompts.
    fn host_handle(window: &Window) -> io::Result<isize> {
        crate::taskbar::window_handle(window)
            .map(|h| h as isize)
            .ok_or_else(|| io::Error::other("HUD window unavailable"))
    }
    #[derive(Default, Clone, Copy)]
    #[repr(C)]
    struct Pt {
        x: i32,
        y: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct MonitorInfo {
        size: u32,
        display: [i32; 4],
        work: [i32; 4],
        flags: u32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetWindowLongW(hwnd: isize, index: i32) -> i32;
        fn SetWindowLongW(hwnd: isize, index: i32, value: i32) -> i32;
        fn GetAsyncKeyState(key: i32) -> i16;
        fn FindWindowExW(
            parent: isize,
            after: isize,
            class: *const u16,
            title: *const u16,
        ) -> isize;
        fn WindowFromPoint(point: Pt) -> isize;
        fn GetWindowRect(hwnd: isize, rect: *mut [i32; 4]) -> i32;
        fn GetCursorPos(p: *mut Pt) -> i32;
        fn MonitorFromPoint(p: Pt, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
        fn SetWindowPos(
            window: isize,
            after: isize,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
    }
    #[link(name = "shcore")]
    extern "system" {
        fn GetDpiForMonitor(monitor: isize, kind: i32, x: *mut u32, y: *mut u32) -> i32;
    }
    use crate::gpui_ui::views::ZapRootView;
    fn cursor() -> Pt {
        let mut pt = Pt::default();
        unsafe {
            GetCursorPos(&mut pt);
        }
        pt
    }
    fn screen(status: &StatusSettings) -> io::Result<Screen> {
        let pt = if status.monitor.eq_ignore_ascii_case("primary") {
            Pt::default()
        } else {
            cursor()
        };
        let mut info = MonitorInfo {
            size: std::mem::size_of::<MonitorInfo>() as u32,
            ..Default::default()
        };
        let (mut dx, mut dy) = (96, 96);
        // SAFETY: the output buffer is valid for the synchronous Win32 calls.
        unsafe {
            let monitor = MonitorFromPoint(pt, 2);
            if monitor == 0 || GetMonitorInfoW(monitor, &mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            if GetDpiForMonitor(monitor, 0, &mut dx, &mut dy) < 0 {
                dx = 96;
            }
            let bar = if status.placement == StatusPlacement::Taskbar {
                let class = if info.flags & 1 != 0 {
                    "Shell_TrayWnd"
                } else {
                    "Shell_SecondaryTrayWnd"
                };
                let name: Vec<_> = class.encode_utf16().chain([0]).collect();
                let mut h = 0;
                let mut found = None;
                for _ in 0..32 {
                    h = FindWindowExW(0, h, name.as_ptr(), std::ptr::null());
                    if h == 0 {
                        break;
                    }
                    let mut rect = [0; 4];
                    if GetWindowRect(h, &mut rect) != 0
                        && usable_bar(info.display, info.work, rect, dx)
                    {
                        found = Some(rect);
                        break;
                    }
                }
                found
            } else {
                None
            };
            Ok(Screen {
                work: info.work,
                dpi: dx.clamp(96, 960),
                bar,
            })
        }
    }
    fn show(hwnd: isize, p: Placement) -> io::Result<()> {
        // HWND_TOPMOST, SWP_NOACTIVATE | SWP_SHOWWINDOW. Only our own GPUI host.
        if unsafe { SetWindowPos(hwnd, -1, p.x, p.y, p.width, p.height, 0x50) } == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    // Run outside any GPUI view borrow. HWND_TOPMOST restores the band
    // after resize, but Explorer can still be above us in that same band.
    fn raise_strip(hwnd: isize) {
        const HWND_NOTOPMOST: isize = -2;
        const HWND_TOPMOST: isize = -1;
        const HWND_TOP: isize = 0;
        const FLAGS: u32 = 0x01 | 0x02 | 0x10 | 0x40; // NOSIZE | NOMOVE | NOACTIVATE | SHOWWINDOW
        unsafe {
            // Re-enter the band even when the original topmost request was
            // coalesced with a resize by the window manager.
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, FLAGS);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, FLAGS);
            SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, FLAGS);
        }
    }

    fn covered_strip(window: &Window) -> Option<isize> {
        let hwnd = host_handle(window).ok()?;
        let mut rect = [0; 4];
        unsafe {
            if GetWindowRect(hwnd, &mut rect) == 0 {
                return None;
            }
            let [l, t, r, b] = rect;
            let front = WindowFromPoint(Pt {
                x: l + (r - l) / 2,
                y: t + (b - t) / 2,
            });
            (front != hwnd && front != 0).then_some(hwnd)
        }
    }

    include!("hud_sample.rs");

    fn options() -> WindowOptions {
        let bounds = Bounds::new(
            point(px(0.), px(0.)),
            size(px(WIDTH as f32), px(HEIGHT as f32)),
        );
        WindowOptions {
            titlebar: None,
            kind: WindowKind::PopUp,
            show: false,
            focus: false,
            is_resizable: false,
            is_minimizable: false,
            is_movable: false,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..WindowOptions::default()
        }
    }
    pub fn launch() -> Result<(), Box<dyn std::error::Error>> {
        let started = Instant::now();
        let mut feed = HudReader::open()?;
        if !feed.pump() || feed.snapshot.dismiss_for_report {
            return Ok(());
        }
        let opened = Rc::new(Cell::new(false));
        let ready = Rc::clone(&opened);
        Application::new()
            .with_assets(ZapAssets)
            .run(move |cx: &mut App| {
                cx.on_window_closed(|cx| {
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                })
                .detach();
                crate::gpui_ui::actions::bind_keys(cx);
                let graphics_ms = started.elapsed().as_millis();
                // Prepare the strip on the first draw, before GPUI lays out
                // the hidden window. Avoid rendering the full card first.
                let Ok(display) = screen(&feed.settings.status) else {
                    cx.quit();
                    return;
                };
                let options = options();
                let Ok(handle) = cx.open_window(options, move |window, cx| {
                    cx.set_global(Theme::from_appearance(window.appearance()));
                    window
                        .observe_window_appearance(|window, cx| {
                            cx.set_global(Theme::from_appearance(window.appearance()));
                            window.refresh();
                        })
                        .detach();
                    cx.new(|cx| Hud::new(feed, display, window, cx))
                }) else {
                    cx.quit();
                    return;
                };
                // Check for supersession once more after GPU initialization. A
                // failure report must never compete with a stale progress popup.
                // SetWindowPos synchronously dispatches move and resize. Like
                // GPUI's Windows backend, call it on the foreground executor
                // OUTSIDE an App/Window borrow so those callbacks can run.
                cx.spawn(async move |cx| {
                    let target = handle.update(cx, |this, window, _| {
                        if !this.feed.pump() || this.feed.snapshot.dismiss_for_report {
                            ready.set(true);
                            window.remove_window();
                            return None;
                        }
                        Some((host_handle(window), this.feed.settings.status.clone()))
                    });
                    let Ok(Some((hwnd, status))) = target else {
                        return;
                    };
                    // Do not await/yield here: this is our current HWND, from
                    // this same foreground task, never a handle from the IPC.
                    let shown = hwnd.and_then(|h| {
                        // A docked strip is itself the taskbar presence. Keep it a
                        // tool window so Explorer cannot minimize it via a second button.
                        if status.taskbar_progress && status.placement != StatusPlacement::Taskbar {
                            const GWL_EXSTYLE: i32 = -20;
                            const WS_EX_TOOLWINDOW: i32 = 0x80;
                            const WS_EX_APPWINDOW: i32 = 0x40000;
                            unsafe {
                                let style = GetWindowLongW(h, GWL_EXSTYLE);
                                if style != 0 {
                                    SetWindowLongW(
                                        h,
                                        GWL_EXSTYLE,
                                        (style & !WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW,
                                    );
                                }
                            }
                        }
                        show(h, display.place(&status))?;
                        if display.bar.is_some() {
                            raise_strip(h);
                        }
                        Ok(())
                    });
                    let _ = handle.update(cx, |this, window, cx| {
                        if shown.is_ok() {
                            this.visible = true;
                            if status.taskbar_progress
                                && status.placement != StatusPlacement::Taskbar
                            {
                                this.taskbar = crate::taskbar::window_handle(window)
                                    .and_then(crate::taskbar::TaskbarProgress::new);
                            }
                            ready.set(true);
                            this.feed.acknowledge();
                            let shown_ms = started.elapsed().as_millis();
                            if shown_ms >= 1500 {
                                let _ = std::thread::Builder::new().spawn(move || {
                                    zap::trace::stage(
                                        &zap::trace::operation_id(),
                                        "hud_slow",
                                        &[
                                            ("graphics_ms", graphics_ms.to_string()),
                                            ("shown_ms", shown_ms.to_string()),
                                        ],
                                    );
                                });
                            }
                            window.refresh();
                            cx.notify();
                        } else {
                            window.remove_window();
                        }
                    });
                })
                .detach();
            });
        if !opened.get() {
            return Err(io::Error::other("Could not open the GPUI status window").into());
        }
        Ok(())
    }

    struct Hud {
        visible: bool,
        taskbar: Option<crate::taskbar::TaskbarProgress>,
        dock: Option<Screen>,
        expanded: bool,
        feed: HudReader,
        language: Language,
        root: FocusHandle,
        interaction: Interaction,
        dwell: Dwell,
        tick: Instant,
        copied_until: Option<Instant>,
        displayed: Option<Phase>,
    }

    impl Hud {
        fn new(
            feed: HudReader,
            display: Screen,
            window: &mut Window,
            cx: &mut Context<Self>,
        ) -> Self {
            let language = feed.settings.language.resolve();
            window.set_window_title(if language == Language::Russian {
                "Zap: ход операции"
            } else {
                "Zap: operation status"
            });
            let root = cx.focus_handle();
            root.focus(window); // Internal GPUI dispatch only; no activate_window.
            let view = cx.weak_entity();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = view.update(cx, |this, _| this.dismiss());
                true
            });
            cx.spawn_in(window, async |view, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let Ok(Some(reposition)) = view.update_in(cx, |this: &mut Self, window, cx| {
                    if !this.poll(window, cx) {
                        return None;
                    }
                    Some(if this.dock.is_some() && !this.expanded {
                        covered_strip(window)
                    } else {
                        None
                    })
                }) else {
                    break;
                };
                // Reassert HWND_TOPMOST at the original taskbar coordinates.
                // Never move the strip above the taskbar: the selected mode is
                // an overlay on the taskbar itself.
                if let Some(hwnd) = reposition {
                    raise_strip(hwnd);
                }
            })
            .detach();
            Self {
                visible: false,
                taskbar: None,
                dock: display.bar.map(|_| display),
                expanded: false,
                feed,
                language,
                root,
                interaction: Interaction::default(),
                dwell: Dwell::default(),
                tick: Instant::now(),
                copied_until: None,
                displayed: None,
            }
        }
        fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
            if self.language == Language::Russian {
                ru
            } else {
                en
            }
        }
        fn current(&self) -> Phase {
            self.interaction.current(
                &self.feed.snapshot,
                self.feed.stop_requested,
                self.feed.pause_requested,
            )
        }
        fn dismiss(&mut self) {
            if !self.interaction.dismissed {
                self.interaction.dismissed = true;
                self.feed.dismiss();
            }
        }
        fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
            if self.interaction.dismissed
                || !self.feed.pump()
                || self.feed.snapshot.dismiss_for_report
            {
                window.remove_window();
                return false;
            }
            let now = Instant::now();
            let elapsed = now.saturating_duration_since(self.tick);
            self.tick = now;
            let current = self.current();
            if !self.visible {
                return true;
            }
            if let Some(button) = &self.taskbar {
                match current {
                    Phase::Error | Phase::Incomplete => button.set_error(),
                    Phase::Cancelled | Phase::Complete => button.clear(),
                    _ => button.running(self.feed.snapshot.fraction(), current != Phase::Working),
                }
            }
            let expired_copy = self.copied_until.is_some_and(|until| now >= until);
            if expired_copy {
                self.copied_until = None;
            }
            // A stationary cursor or stale keyboard focus must not pin a result.
            // An unread failure report does: nothing else would show it again.
            let hold = self.copied_until.is_some() || self.feed.snapshot.report.is_some();
            if self.dwell.expired(
                elapsed,
                current.terminal() && self.displayed == Some(current),
                hold,
                self.feed.settings.status.dwell_seconds,
            ) {
                self.dismiss();
                window.remove_window();
                return false;
            }
            if current == Phase::StopRequested && self.interaction.focus == Some(Target::Action) {
                self.interaction.focus = Some(Target::Hide);
            }
            if current.terminal() && self.interaction.focus == Some(Target::Hide) {
                self.interaction.focus = Some(Target::Copy);
            }
            if self.displayed != Some(current) || !current.terminal() || expired_copy {
                cx.notify();
            }
            true
        }
        fn perform(&mut self, cmd: Option<Effect>, window: &mut Window, cx: &mut Context<Self>) {
            match cmd {
                Some(Effect::Dismiss) => {
                    self.feed.dismiss();
                    window.remove_window();
                }
                Some(Effect::Copy) => {
                    let text = summary(
                        &self.feed.snapshot,
                        self.language,
                        self.feed.stop_requested || self.interaction.stop_sent,
                        self.feed.pause_requested,
                    );
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    self.copied_until = Some(Instant::now() + Duration::from_millis(1800));
                    cx.notify();
                }
                Some(Effect::Stop) => {
                    self.feed.request_stop();
                    cx.notify();
                }
                None => cx.notify(),
            }
        }
        fn open_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let Some(report) = self.feed.snapshot.report.as_ref() else {
                return;
            };
            let mut app = crate::app::ZapApp::new(Vec::new(), None, None);
            app.apply_settings(zap::settings::Settings::load());
            // This report has already arrived over the HUD channel. No report
            // ACK or operation is pending when the user opens its details.
            app.failure_report = Some((**report).clone());
            if crate::gpui_ui::open_main(app, cx) {
                window.remove_window();
            } else {
                self.dwell = Dwell::default();
                zap::failure_report::diagnostics("report_unavailable", 1);
            }
        }
        fn toggle_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
            let Some(screen) = self.dock else { return };
            let status = &self.feed.settings.status;
            let expand = !self.expanded;
            let place = if self.expanded {
                screen.place(status)
            } else {
                screen.details(status)
            };
            self.interaction.focus = None;
            self.interaction.pressed = None;
            cx.spawn_in(window, async move |view, cx| {
                let Ok(Ok(hwnd)) = view.update_in(cx, |_, window, _| host_handle(window)) else {
                    return;
                };
                if show(hwnd, place).is_ok() {
                    let _ = view.update_in(cx, |this, window, cx| {
                        this.expanded = expand;
                        this.dwell = Dwell::default();
                        window.refresh();
                        cx.notify();
                    });
                }
            })
            .detach();
        }
        fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
            let mods = event.keystroke.modifiers;
            if mods.alt || mods.function || mods.platform {
                return;
            }
            let key = event.keystroke.key.as_str();
            if !matches!(key, "tab" | "escape" | "enter" | "space" | "c") {
                return;
            }
            if self.feed.snapshot.report.is_some()
                && matches!(key, "enter" | "space")
                && self.interaction.focus.is_none()
            {
                if !event.is_held {
                    self.open_report(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            if self.dock.is_some() && !self.expanded && matches!(key, "tab" | "enter" | "space") {
                if !event.is_held {
                    self.toggle_dock(window, cx);
                }
                cx.stop_propagation();
                return;
            }
            let cmd =
                self.interaction
                    .key(key, mods.control, mods.shift, event.is_held, self.current());
            cx.stop_propagation();
            self.perform(cmd, window, cx);
        }

        fn button(
            &self,
            target: Target,
            label: impl Into<gpui::SharedString>,
            compact: bool,
            cx: &mut Context<Self>,
        ) -> impl IntoElement {
            let phase = self.current();
            let t = cx.global::<Theme>().clone();
            let enabled = effect(target, phase).is_some();
            let copied = self.copied_until.is_some();
            let (id, icon, shortcut, fg, bg) = match target {
                Target::Hide => (
                    "hud-hide",
                    Some("icons/minus.svg"),
                    "Esc",
                    t.text_secondary,
                    t.bg_surface,
                ),
                Target::Copy if copied => (
                    "hud-copy",
                    Some("icons/check.svg"),
                    "",
                    t.success,
                    t.bg_surface,
                ),
                Target::Copy => (
                    "hud-copy",
                    Some("icons/copy.svg"),
                    "Ctrl+C",
                    t.text_primary,
                    t.bg_surface,
                ),
                Target::Action if phase.terminal() => (
                    "hud-action",
                    Some("icons/check.svg"),
                    "Esc",
                    t.accent_fg,
                    t.accent_bg,
                ),
                Target::Action if !enabled => {
                    ("hud-action", None, "", t.text_secondary, t.bg_active)
                }
                Target::Action => ("hud-action", None, "", t.danger, t.danger_soft),
            };
            let label: gpui::SharedString = label.into();
            let mut control = div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .px(px(if compact {
                    6.
                } else if target == Target::Action {
                    16.
                } else {
                    8.
                }))
                .h(px(if target == Target::Hide { 24. } else { 28. }))
                .gap(px(7.))
                .rounded(t.radius_md)
                .bg(bg)
                .text_color(fg)
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .border_2()
                .border_color(if self.interaction.focus == Some(target) {
                    fg
                } else {
                    gpui::transparent_black()
                });
            if let Some(path) = icon {
                control = control.child(svg().path(path).size(px(16.)).text_color(fg));
            } else if target == Target::Action && !phase.terminal() && enabled {
                control = control.child(div().size(px(10.)).rounded(px(2.)).bg(fg));
            }
            control = control.child(label);
            if !compact && !shortcut.is_empty() {
                control = control.child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(if target == Target::Action {
                            fg
                        } else {
                            t.text_muted
                        })
                        .child(shortcut),
                );
            }
            if !enabled {
                return control;
            }
            control
                .cursor_pointer()
                .hover(move |s| {
                    if target == Target::Action {
                        s.opacity(0.88)
                    } else {
                        s.bg(t.bg_hover)
                    }
                })
                .active(|s| s.opacity(0.76))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.interaction.begin(target, this.current());
                        cx.notify();
                    }),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let action = this.interaction.release(target, this.current());
                    this.perform(action, window, cx);
                }))
        }
    }

    impl Render for Hud {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = cx.global::<Theme>().clone();
            let current = self.current();
            let terminal = current.terminal();
            self.displayed = Some(current);
            if self.visible
                && terminal
                && self.feed.snapshot.finished
                && !self.feed.accept_terminal()
            {
                window.remove_window();
            }
            let s = &self.feed.snapshot;
            let text = build_hud_text(
                s,
                self.language,
                self.feed.stop_requested || self.interaction.stop_sent,
                self.feed.pause_requested,
            );
            let compact = window.viewport_size().width < px(422.);
            let operation = match s.mode {
                StatusMode::Delete => self.tr("Permanent deletion", "Удаление навсегда"),
                StatusMode::Recycle => self.tr("Move to Recycle Bin", "Перемещение в корзину"),
                StatusMode::Shred => self.tr("Shredding", "Затирание файлов"),
                StatusMode::Preview => self.tr("Preview", "Предпросмотр"),
            };
            let caption = if current == Phase::Working {
                operation.to_owned()
            } else {
                text.status_title
            };
            let elapsed = format!("{:.1}{}", s.elapsed().as_secs_f64(), self.tr(" s", " с"));
            let elapsed = if self.language == Language::Russian {
                elapsed.replace('.', ",")
            } else {
                elapsed
            };
            if self.dock.is_some() && !self.expanded {
                let value = match current {
                    _ if s.report.is_some() => format!(
                        "✓ {}   × {}",
                        format_count(s.succeeded),
                        format_count(s.failed)
                    ),
                    Phase::Working if !text.right_metric.is_empty() => text.right_metric,
                    Phase::Working => format_count(s.entries_removed.max(s.processed)),
                    Phase::Complete => format!("✓ {}", format_count(s.succeeded)),
                    Phase::Error => {
                        format!("{} {}", format_count(s.failed), self.tr("failed", "ош."))
                    }
                    Phase::Incomplete => self.tr("Partial", "Частично").into(),
                    Phase::Cancelled => self.tr("Cancelled", "Отменено").into(),
                    Phase::PauseRequested => self.tr("Paused", "Пауза").into(),
                    Phase::StopRequested => self.tr("Stopping", "Остановка").into(),
                };
                let tone = if s.failed > 0 || current == Phase::Incomplete {
                    t.danger
                } else {
                    t.success
                };
                let strip_icon = match current {
                    Phase::Complete => "icons/check.svg",
                    Phase::Error | Phase::Incomplete => "icons/alert-triangle.svg",
                    Phase::Cancelled => "icons/x.svg",
                    Phase::PauseRequested => "icons/pause.svg",
                    _ => match s.mode {
                        StatusMode::Recycle => "icons/trash.svg",
                        StatusMode::Shred => "icons/flame.svg",
                        StatusMode::Preview => "icons/eye.svg",
                        StatusMode::Delete => "icons/zap.svg",
                    },
                };
                return div()
                    .id("hud-strip")
                    .size_full()
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border_subtle)
                    .font_family(t.font_sans)
                    .text_size(px(12.))
                    .text_color(t.text_primary)
                    .bg(t.bg_surface)
                    .cursor_pointer()
                    .hover(move |style| style.bg(t.bg_hover))
                    .track_focus(&self.root)
                    .on_key_down(cx.listener(Self::key))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.feed.snapshot.report.is_some() {
                            this.open_report(window, cx);
                        } else {
                            this.toggle_dock(window, cx);
                        }
                    }))
                    .child(svg().path(strip_icon).size(px(15.)).text_color(tone))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(value),
                    )
                    .child(
                        div()
                            .text_color(if s.report.is_some() {
                                t.danger
                            } else {
                                t.text_secondary
                            })
                            .child(if s.report.is_some() {
                                self.tr("Report ›", "Отчёт ›").to_owned()
                            } else {
                                elapsed
                            }),
                    )
                    .into_any_element();
            }
            let clock = div()
                .flex_none()
                .text_size(px(13.))
                .text_color(t.text_secondary)
                .child(elapsed);
            let (badge_icon, badge_fg, badge_bg) = match current {
                Phase::Complete => ("icons/check.svg", t.success, t.success_soft),
                Phase::Error | Phase::Incomplete => {
                    ("icons/alert-triangle.svg", t.danger, t.danger_soft)
                }
                Phase::Cancelled => ("icons/x.svg", t.text_secondary, t.bg_active),
                Phase::PauseRequested => ("icons/pause.svg", t.text_secondary, t.bg_active),
                _ => match s.mode {
                    StatusMode::Recycle => ("icons/trash.svg", t.success, t.success_soft),
                    StatusMode::Shred => ("icons/flame.svg", t.danger, t.danger_soft),
                    StatusMode::Preview => ("icons/eye.svg", t.text_primary, t.bg_active),
                    StatusMode::Delete => ("icons/zap.svg", t.success, t.success_soft),
                },
            };
            let mut heading = div()
                .w_full()
                .flex()
                .items_center()
                .h(px(24.))
                .gap(px(8.))
                .child(
                    div()
                        .size(px(22.))
                        .flex_none()
                        .rounded(px(6.))
                        .bg(badge_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(svg().path(badge_icon).size(px(14.)).text_color(badge_fg)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(14.5))
                        .child("Zap"),
                )
                .child(div().mx(px(2.)).w(px(1.)).h(px(14.)).bg(t.border_strong))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(caption),
                );
            let mut metrics = div()
                .w_full()
                .h(px(26.))
                .flex()
                .items_center()
                .gap(px(if compact { 10. } else { 16. }));
            let metric = |number: String, label: String, color| {
                let mut row = div().flex().items_center().gap(px(8.)).min_w_0().child(
                    div()
                        .text_size(px(if compact { 20. } else { 29. }))
                        .line_height(px(26.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(number),
                );
                if !label.is_empty() {
                    row = row.child(
                        div()
                            .truncate()
                            .text_size(px(if compact { 12. } else { 14. }))
                            .text_color(t.text_secondary)
                            .child(label),
                    );
                }
                row
            };
            let separator = || div().w(px(1.)).h(px(22.)).bg(t.border_subtle);
            if terminal {
                heading = heading.child(clock);
                // These are selected roots, not necessarily removed leaves:
                // filters or a preview may leave their contents untouched.
                let ok_label = match s.mode {
                    StatusMode::Recycle => self.tr("recycled", "в корзине"),
                    StatusMode::Preview => self.tr("checked", "проверено"),
                    _ => self.tr("succeeded", "успешно"),
                };
                if s.succeeded > 0 || s.failed == 0 {
                    metrics = metrics.child(metric(
                        format_count(s.succeeded),
                        ok_label.to_owned(),
                        t.success,
                    ));
                }
                if s.failed > 0 {
                    if s.succeeded > 0 {
                        metrics = metrics.child(separator());
                    }
                    metrics = metrics.child(metric(
                        format_count(s.failed),
                        self.tr("failed", "не удалось").to_owned(),
                        t.danger,
                    ));
                }
            } else {
                heading = heading.child(self.button(
                    Target::Hide,
                    self.tr("Hide", "Скрыть"),
                    compact,
                    cx,
                ));
                let (number, label) = if let Some(total) = s.total.filter(|n| *n > 0) {
                    let fraction = format!(
                        "{} {} {}",
                        format_count(s.processed.min(total)),
                        self.tr("of", "из"),
                        format_count(total)
                    );
                    (text.right_metric, fraction)
                } else {
                    let done = if s.mode == StatusMode::Preview {
                        s.processed
                    } else {
                        s.entries_removed.max(s.processed)
                    };
                    (
                        format_count(done),
                        self.tr("processed", "обработано").to_owned(),
                    )
                };
                metrics = metrics
                    .child(metric(number, label, t.text_primary))
                    .child(div().flex_1())
                    .child(clock);
            }
            let (done, failed) = segments(s, current);
            let mut track = div()
                .w_full()
                .h(px(6.))
                .flex()
                .overflow_hidden()
                .rounded_full()
                .bg(t.bg_active);
            if done > 0. {
                let color = if matches!(current, Phase::StopRequested | Phase::PauseRequested) {
                    t.text_secondary
                } else {
                    t.success
                };
                track = track.child(div().flex_none().w(gpui::relative(done)).h_full().bg(color));
            }
            if failed > 0. {
                let mut part = div()
                    .flex_none()
                    .w(gpui::relative(failed))
                    .h_full()
                    .bg(t.danger);
                if done > 0. {
                    part = part.border_l(px(2.)).border_color(t.bg_surface);
                }
                track = track.child(part);
            }
            // Unknown totals retain a quiet divider and an honest count, never
            // fabricated animation, percentages, or a frozen empty progress bar.
            if !terminal && s.total.unwrap_or_default() == 0 {
                track = track.h(px(1.)).bg(t.border_subtle);
            }
            let mut detail = Vec::new();
            if s.skipped > 0 {
                detail.push(format!(
                    "{} {}",
                    format_count(s.skipped),
                    self.tr("skipped", "пропущено")
                ));
            }
            if s.not_started > 0 {
                detail.push(format!(
                    "{} {}",
                    format_count(s.not_started),
                    self.tr("not started", "не начато")
                ));
            }
            if !terminal && s.failed > 0 {
                detail.push(format!(
                    "{} {}",
                    format_count(s.failed),
                    self.tr("failed", "не удалось")
                ));
            }
            // Use the target row for skipped/pending counts when present.
            let line = if !detail.is_empty() {
                detail.join("  ·  ")
            } else if text.target_line.is_empty() {
                operation.to_owned()
            } else {
                compact_target(&text.target_line, compact)
            };
            let summary = div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    svg()
                        .path(if text.target_is_error {
                            "icons/alert-triangle.svg"
                        } else {
                            "icons/folder.svg"
                        })
                        .size(px(13.))
                        .flex_none()
                        .text_color(if text.target_is_error {
                            t.danger
                        } else {
                            t.text_muted
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(if text.target_is_error {
                            t.danger
                        } else {
                            t.text_secondary
                        })
                        .child(line),
                );
            let copy = if self.copied_until.is_some() {
                self.tr("Copied", "Скопировано")
            } else if compact {
                self.tr("Copy", "Копировать")
            } else {
                self.tr("Copy summary", "Копировать сводку")
            };
            let mut actions = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(self.button(Target::Copy, copy, compact, cx));
            if s.report.is_some() {
                let hover = t.bg_hover;
                actions = actions.child(
                    div()
                        .id("hud-report")
                        .cursor_pointer()
                        .px(px(8.))
                        .h(px(26.))
                        .rounded(t.radius_sm)
                        .bg(t.bg_active)
                        .hover(move |s| s.bg(hover))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(
                            svg()
                                .path("icons/report.svg")
                                .size(px(13.))
                                .text_color(t.text_primary),
                        )
                        .child(self.tr("Report", "Отчёт"))
                        .on_click(cx.listener(|this, _, w, cx| this.open_report(w, cx))),
                );
            } else if self.expanded {
                let hover = t.bg_hover;
                actions = actions.child(
                    div()
                        .id("collapse")
                        .cursor_pointer()
                        .px(px(8.))
                        .h(px(26.))
                        .rounded(t.radius_sm)
                        .hover(move |s| s.bg(hover))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .text_color(t.text_secondary)
                        .child(
                            svg()
                                .path("icons/chevron-down.svg")
                                .size(px(13.))
                                .text_color(t.text_secondary),
                        )
                        .child(self.tr("Collapse", "Свернуть"))
                        .on_click(cx.listener(|this, _, w, cx| this.toggle_dock(w, cx))),
                );
            }
            actions = actions.child(self.button(Target::Action, text.action_label, compact, cx));
            div()
                .id("zap-hud")
                .key_context("ZapHud")
                .track_focus(&self.root)
                .on_key_down(cx.listener(Self::key))
                .size_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .justify_between()
                .rounded(px(10.))
                .bg(t.bg_surface)
                .border_1()
                .border_color(t.border_strong)
                .font_family(t.font_sans)
                .text_color(t.text_primary)
                .px(px(if compact { 14. } else { 18. }))
                .py(px(8.))
                .child(heading)
                .child(metrics)
                .child(track)
                .child(summary)
                .child(actions)
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zap::{settings::StatusPlacement as At, status::StatusMode};

    #[test]
    fn stop_does_not_become_a_close_on_a_late_mouse_up() {
        let mut u = Interaction::default();
        u.begin(Target::Action, Phase::Working);
        assert_eq!(u.release(Target::Action, Phase::Complete), None);
        assert!(!u.stop_sent && !u.dismissed);
        u.begin(Target::Action, Phase::Working);
        assert_eq!(u.release(Target::Copy, Phase::Working), None);
        assert_eq!(u.release(Target::Action, Phase::Working), None);
    }

    #[test]
    fn stop_is_once_only_and_dismiss_never_stops() {
        for p in [Phase::Working, Phase::PauseRequested] {
            let mut u = Interaction::default();
            u.begin(Target::Action, p);
            assert_eq!(u.release(Target::Action, p), Some(Effect::Stop));
            u.begin(Target::Action, p);
            assert_eq!(u.release(Target::Action, p), None);
            assert!(!u.dismissed);
        }
        let mut u = Interaction::default();
        u.begin(Target::Hide, Phase::Working);
        assert_eq!(
            u.release(Target::Hide, Phase::Working),
            Some(Effect::Dismiss)
        );
        assert!(!u.stop_sent);
        assert_eq!(u.key("escape", false, false, false, Phase::Working), None);
    }

    #[test]
    fn tab_order_ignores_disabled_stop_and_keys_do_not_repeat() {
        let mut u = Interaction::default();
        let p = Phase::Working;
        assert_eq!(u.key("enter", false, false, false, p), None);
        for t in [Target::Hide, Target::Copy, Target::Action, Target::Hide] {
            u.key("tab", false, false, false, p);
            assert_eq!(u.focus, Some(t));
        }
        u.key("tab", false, true, false, p);
        assert_eq!(u.focus, Some(Target::Action));
        assert_eq!(u.key("enter", false, false, true, p), None);
        assert_eq!(u.key("space", false, false, false, p), Some(Effect::Stop));
        let q = u.current(
            &StatusSnapshot::new(StatusMode::Delete, Some(1)),
            false,
            false,
        );
        assert_eq!(q, Phase::StopRequested);
        u.key("tab", false, true, false, q);
        assert_eq!(u.focus, Some(Target::Copy));
        u.key("tab", false, false, false, q);
        assert_eq!(u.focus, Some(Target::Hide));
        assert_eq!(u.key("c", true, false, false, q), Some(Effect::Copy));
        assert_eq!(
            u.key("escape", false, false, false, q),
            Some(Effect::Dismiss)
        );
    }

    #[test]
    fn terminal_action_closes_every_result_and_never_retries() {
        for p in [
            Phase::Complete,
            Phase::Error,
            Phase::Incomplete,
            Phase::Cancelled,
        ] {
            let mut u = Interaction::default();
            u.key("tab", false, true, false, p);
            assert_eq!(
                u.key("enter", false, false, false, p),
                Some(Effect::Dismiss)
            );
            assert!(!u.stop_sent);
        }
    }

    #[test]
    fn finished_focus_chain_has_exactly_one_close() {
        let mut u = Interaction::default();
        let p = Phase::Incomplete;
        assert_eq!(effect(Target::Hide, p), None);
        for expected in [Target::Copy, Target::Action, Target::Copy] {
            u.key("tab", false, false, false, p);
            assert_eq!(u.focus, Some(expected));
        }
        u.key("tab", false, true, false, p);
        assert_eq!(u.focus, Some(Target::Action));
        assert_eq!(
            u.key("enter", false, false, false, p),
            Some(Effect::Dismiss)
        );
    }
    #[test]
    fn hold_dwell_from_first_visible_terminal_frame() {
        let mut d = Dwell::default();
        let second = Duration::from_secs(1);
        assert!(!d.expired(second * 20, false, false, 4));
        assert!(!d.expired(second * 20, true, false, 4));
        assert!(!d.expired(second * 3, true, false, 4));
        assert!(!d.expired(second * 50, true, true, 4));
        assert!(d.expired(second, true, false, 4));
    }

    #[test]
    fn private_paths_and_error_detail_are_never_copied() {
        for mode in [
            StatusMode::Delete,
            StatusMode::Recycle,
            StatusMode::Shred,
            StatusMode::Preview,
        ] {
            let mut s = StatusSnapshot::new(mode, Some(77));
            s.target_label = "private-1".into();
            s.message = "private-2".into();
            s.finished = true;
            s.failed = 36;
            s.succeeded = 41;
            s.processed = 77;
            for l in [Language::Russian, Language::English] {
                let copied = summary(&s, l, false, false);
                assert!(
                    copied.contains("36") && copied.contains("41") && !copied.contains("private")
                );
            }
        }
    }

    #[test]
    fn long_target_preserves_extension_and_removes_controls() {
        let s = compact_target(&format!("\n\u{202e}{}.tmp", "Тест".repeat(100)), false);
        let narrow = compact_target(
            "DEMO-часть-12_длинное-имя-из-временной-папки_2026_12_31.tmp",
            true,
        );
        assert!(
            narrow.starts_with("DEMO-часть-12")
                && narrow.ends_with("12_31.tmp")
                && narrow.chars().count() <= 29
        );
        assert!(s.contains('…') && s.ends_with(".tmp") && s.chars().count() <= 44);
        assert!(!s.contains('\n') && !s.contains('\u{202e}'));
    }

    #[test]
    fn no_false_one_hundred_percent_when_failed_or_cancelled() {
        let mut s = StatusSnapshot::new(StatusMode::Preview, None);
        assert_eq!(progress(&s, Phase::Working), None);
        s.total = Some(77);
        s.processed = 77;
        assert_eq!(progress(&s, Phase::Working), Some(0.99));
        s.finished = true;
        s.succeeded = 41;
        s.failed = 36;
        assert_eq!(progress(&s, Phase::Incomplete), Some(41. / 77.));
        s.succeeded = 0;
        s.failed = 33;
        assert_eq!(progress(&s, Phase::Error), Some(0.));
        s.cancelled = true;
        s.failed = 0;
        assert_eq!(progress(&s, Phase::Cancelled), None);
        s.cancelled = false;
        s.succeeded = 77;
        assert_eq!(progress(&s, Phase::Complete), Some(1.));
    }

    #[test]
    fn terminal_segments_separate_failure_from_unattempted_work() {
        let mut s = StatusSnapshot::new(StatusMode::Delete, Some(77));
        s.finished = true;
        s.succeeded = 41;
        s.failed = 36;
        let (ok, bad) = segments(&s, Phase::Incomplete);
        assert_eq!(ok, 41. / 77.);
        assert!((bad - 36. / 77.).abs() < 1e-6);
        s.skipped = 7;
        s.not_started = 65;
        s.failed = 0;
        s.succeeded = 5;
        assert_eq!(segments(&s, Phase::Cancelled), (5. / 77., 0.));
        s.succeeded = 0;
        s.skipped = 0;
        s.not_started = 0;
        s.failed = 33;
        assert_eq!(segments(&s, Phase::Error), (0., 1.));
        s.succeeded = 999_999;
        s.failed = 1;
        let (ok, bad) = segments(&s, Phase::Incomplete);
        assert!(ok > 0.999 && bad > 0. && ok + bad <= 1.);
        s.finished = false;
        s.processed = 13;
        assert_eq!(segments(&s, Phase::Working), (13. / 77., 0.));
    }
    #[test]
    fn strip_stays_inside_taskbar_at_saved_offset() {
        let status = StatusSettings {
            placement: At::Taskbar,
            x: 77,
            ..Default::default()
        };
        let bottom = Screen {
            work: [0, 0, 1920, 1032],
            bar: Some([0, 1032, 1920, 1080]),
            dpi: 96,
        };
        let p = bottom.place(&status);
        assert_eq!((p.x, p.y, p.y + p.height), (77, 1040, 1072));
        let top = Screen {
            work: [-1920, 60, 0, 1080],
            bar: Some([-1920, 0, 0, 60]),
            dpi: 144,
        };
        let p = top.place(&status);
        assert_eq!((p.x, p.y, p.y + p.height), (-1804, 6, 54));
    }
    #[test]
    fn taskbar_drag_and_expansion_stay_on_the_selected_monitor() {
        let display = [-1920, -100, 0, 980];
        let work = [-1920, -100, 0, 920];
        let bar = [-1920, 920, 0, 980];
        assert!(usable_bar(display, work, bar, 144));
        assert!(!usable_bar(display, display, bar, 144));
        assert!(!usable_bar(display, work, [-1920, -100, -1880, 980], 144));
        let screen = Screen {
            work,
            bar: Some(bar),
            dpi: 144,
        };
        let mut status = StatusSettings {
            placement: At::Taskbar,
            ..Default::default()
        };
        let p = screen.dragged(&mut status, -1770, -100);
        assert_eq!(status.x, 100);
        assert_eq!(p.x, -1770);
        assert_eq!(p.y, 926);
        assert_eq!(status.placement, At::Taskbar);
        let popup = screen.details(&status);
        assert!(popup.x >= work[0] && popup.y + popup.height <= work[3]);
        let free = Screen {
            bar: None,
            ..screen
        };
        let p = free.dragged(&mut status, -1500, 200);
        assert_eq!(status.placement, At::Custom);
        assert_eq!((status.x, status.y), (280, 200));
        assert_eq!((p.x, p.y), (-1500, 200));
    }
    #[test]
    fn work_area_positions_at_three_dpi_scales_and_extreme_offsets() {
        for placement in [
            At::TopLeft,
            At::TopRight,
            At::BottomLeft,
            At::BottomRight,
            At::BottomCenter,
            At::Custom,
        ] {
            for dpi in [96, 144, 192] {
                let settings = StatusSettings {
                    placement,
                    x: i32::MIN,
                    y: i32::MAX,
                    ..Default::default()
                };
                let p = position(&settings, [-1920, -200, 0, 854], dpi);
                assert_eq!(p.width, WIDTH * dpi as i32 / 96);
                assert!(p.x >= -1920 && p.y >= -200 && p.x + p.width <= 0 && p.y + p.height <= 854);
                if placement == At::Custom {
                    assert_eq!((p.x, p.y), (-1920, 854 - p.height));
                }
            }
        }
    }
}
