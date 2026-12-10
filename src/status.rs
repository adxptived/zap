//! Shared, low-overhead operation status snapshots and Stealth Mono HUD.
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

#[derive(Clone, Debug)]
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
            cancelled: false,
            finished_at: None,
            started: Instant::now(),
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        if self.finished {
            return Some(1.0);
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
pub struct StatusStore(Arc<Mutex<StatusSnapshot>>);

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
            work_left + (x as f32 * scale) as i32,
            work_top + (y as f32 * scale) as i32,
        ),
        crate::settings::StatusPlacement::BottomCenter => (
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
        Self(Arc::new(Mutex::new(StatusSnapshot::new(mode, total))))
    }
    pub fn snapshot(&self) -> StatusSnapshot {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
    pub fn finish(&self) {
        self.update(|s| {
            s.finished = true;
            s.finished_at = Some(Instant::now());
        });
    }
    pub fn update(&self, f: impl FnOnce(&mut StatusSnapshot)) {
        f(&mut self.0.lock().unwrap_or_else(|p| p.into_inner()));
    }
}

/// Pure software 2D SDF + Lucide vector renderer for the Stealth Mono HUD.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) mod render {
    use super::{format_count, StatusMode, StatusSnapshot};
    use crate::settings::Language;

    pub const LOGICAL_WIDTH: i32 = 420;
    pub const LOGICAL_HEIGHT: i32 = 156;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Rgba {
        pub r: u8,
        pub g: u8,
        pub b: u8,
        pub a: u8,
    }

    impl Rgba {
        pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
            Self { r, g, b, a: 255 }
        }
        pub const fn with_alpha(r: u8, g: u8, b: u8, a: u8) -> Self {
            Self { r, g, b, a }
        }
        /// 32-bit BI_RGB DIB pixel (memory bytes B, G, R, 0 -> u32 0x00RRGGBB).
        #[inline]
        pub const fn to_dib(self) -> u32 {
            ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
        }
        /// Win32 COLORREF (0x00BBGGRR).
        #[inline]
        pub const fn to_gdi(self) -> u32 {
            ((self.b as u32) << 16) | ((self.g as u32) << 8) | (self.r as u32)
        }
    }

    pub struct Palette;
    impl Palette {
        pub const BG_BASE: Rgba = Rgba::rgb(9, 9, 11);
        pub const BG_SURFACE: Rgba = Rgba::rgb(17, 17, 20);
        pub const BG_HOVER: Rgba = Rgba::rgb(24, 24, 27);
        pub const BG_ACTIVE: Rgba = Rgba::rgb(32, 32, 37);
        pub const BORDER_SUBTLE: Rgba = Rgba::with_alpha(255, 255, 255, 20);
        pub const BORDER_STRONG: Rgba = Rgba::with_alpha(255, 255, 255, 46);
        pub const TEXT_PRIMARY: Rgba = Rgba::rgb(250, 250, 250);
        pub const TEXT_SECONDARY: Rgba = Rgba::rgb(161, 161, 170);
        pub const TEXT_MUTED: Rgba = Rgba::rgb(113, 113, 122);
        pub const ACCENT: Rgba = Rgba::rgb(250, 250, 250);
        pub const DANGER: Rgba = Rgba::rgb(239, 68, 68);
        pub const DANGER_SOFT: Rgba = Rgba::with_alpha(239, 68, 68, 31);
        pub const DANGER_HOVER: Rgba = Rgba::with_alpha(239, 68, 68, 56);
        pub const DANGER_ACTIVE: Rgba = Rgba::with_alpha(239, 68, 68, 82);
        pub const DANGER_BORDER: Rgba = Rgba::with_alpha(239, 68, 68, 90);
        pub const SUCCESS: Rgba = Rgba::rgb(34, 197, 94);
        pub const SUCCESS_BORDER: Rgba = Rgba::with_alpha(34, 197, 94, 78);
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct RectI {
        pub x: i32,
        pub y: i32,
        pub w: i32,
        pub h: i32,
    }

    impl RectI {
        pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
            Self { x, y, w, h }
        }
        pub fn contains(self, px: i32, py: i32) -> bool {
            px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
        }
        pub fn scale(self, s: f32) -> Self {
            let left = (self.x as f32 * s).round() as i32;
            let top = (self.y as f32 * s).round() as i32;
            let right = ((self.x + self.w) as f32 * s).round() as i32;
            let bottom = ((self.y + self.h) as f32 * s).round() as i32;
            Self {
                x: left,
                y: top,
                w: (right - left).max(0),
                h: (bottom - top).max(0),
            }
        }
    }

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct UiState {
        pub hover_close: bool,
        pub press_close: bool,
        pub hover_action: bool,
        pub press_action: bool,
        pub dwm_rounded: bool,
        pub anim_tick: u32,
    }

    pub struct HudLayout {
        pub header: RectI,
        pub close_btn: RectI,
        pub card: RectI,
        pub status_icon_box: RectI,
        pub status_title: RectI,
        pub status_right: RectI,
        pub bar_track: RectI,
        pub target_text: RectI,
        pub card_divider_y: i32,
        pub telemetry: RectI,
        pub action_btn: RectI,
        pub header_icon_box: RectI,
        pub header_brand: RectI,
    }

    impl HudLayout {
        pub fn scaled(scale: f32) -> Self {
            let s = |v: f32| (v * scale).round() as i32;
            let close_btn = RectI::new(386, 5, 24, 24).scale(scale);
            let card = RectI::new(10, 42, 400, 104).scale(scale);
            let action_btn = RectI::new(306, 117, 94, 23).scale(scale);
            Self {
                header: RectI::new(0, 0, LOGICAL_WIDTH, 34).scale(scale),
                close_btn,
                card,
                status_icon_box: RectI::new(22, 53, 15, 15).scale(scale),
                status_title: RectI::new(42, 51, 276, 20).scale(scale),
                status_right: RectI::new(320, 52, 78, 18).scale(scale),
                bar_track: RectI::new(22, 77, 376, 4).scale(scale),
                target_text: RectI::new(22, 87, 376, 18).scale(scale),
                card_divider_y: s(110.0),
                telemetry: RectI::new(22, 118, 276, 20).scale(scale),
                action_btn,
                header_icon_box: RectI::new(12, 10, 14, 14).scale(scale),
                header_brand: RectI::new(32, 7, 346, 20).scale(scale),
            }
        }
    }

    pub struct Canvas<'a> {
        pub pixels: &'a mut [u32],
        pub width: i32,
        pub height: i32,
    }

    impl<'a> Canvas<'a> {
        pub fn new(pixels: &'a mut [u32], width: i32, height: i32) -> Self {
            Self {
                pixels,
                width,
                height,
            }
        }

        #[inline]
        fn blend_px(&mut self, x: i32, y: i32, src: Rgba, coverage: f32) {
            if x < 0 || y < 0 || x >= self.width || y >= self.height {
                return;
            }
            let alpha = (src.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
            if alpha <= 0.001 {
                return;
            }
            let idx = (y as usize) * (self.width as usize) + (x as usize);
            if idx >= self.pixels.len() {
                return;
            }
            if alpha >= 0.999 {
                self.pixels[idx] = src.to_dib();
                return;
            }
            let dst = self.pixels[idx];
            let dr = ((dst >> 16) & 0xff) as f32;
            let dg = ((dst >> 8) & 0xff) as f32;
            let db = (dst & 0xff) as f32;
            let inv = 1.0 - alpha;
            let nr = (src.r as f32 * alpha + dr * inv).round().clamp(0.0, 255.0) as u32;
            let ng = (src.g as f32 * alpha + dg * inv).round().clamp(0.0, 255.0) as u32;
            let nb = (src.b as f32 * alpha + db * inv).round().clamp(0.0, 255.0) as u32;
            self.pixels[idx] = (nr << 16) | (ng << 8) | nb;
        }

        pub fn clear(&mut self, color: Rgba) {
            self.pixels.fill(color.to_dib());
        }

        pub fn fill_rect(&mut self, rect: RectI, color: Rgba) {
            let x0 = rect.x.max(0);
            let y0 = rect.y.max(0);
            let x1 = (rect.x + rect.w).min(self.width);
            let y1 = (rect.y + rect.h).min(self.height);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            if color.a == 255 {
                let raw = color.to_dib();
                for y in y0..y1 {
                    let row = (y as usize) * (self.width as usize);
                    self.pixels[row + x0 as usize..row + x1 as usize].fill(raw);
                }
            } else {
                for y in y0..y1 {
                    for x in x0..x1 {
                        self.blend_px(x, y, color, 1.0);
                    }
                }
            }
        }

        pub fn fill_rounded_rect(
            &mut self,
            rect: RectI,
            radius: f32,
            fill: Rgba,
            border: Option<(f32, Rgba)>,
        ) {
            if rect.w <= 0 || rect.h <= 0 {
                return;
            }
            let x0 = rect.x.max(0);
            let y0 = rect.y.max(0);
            let x1 = (rect.x + rect.w).min(self.width);
            let y1 = (rect.y + rect.h).min(self.height);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let hw = rect.w as f32 * 0.5;
            let hh = rect.h as f32 * 0.5;
            let cx = rect.x as f32 + hw;
            let cy = rect.y as f32 + hh;
            let r = radius.min(hw).min(hh).max(0.0);
            let bx = (hw - r).max(0.0);
            let by = (hh - r).max(0.0);

            for py in y0..y1 {
                let dy = (py as f32 + 0.5 - cy).abs() - by;
                for px in x0..x1 {
                    let dx = (px as f32 + 0.5 - cx).abs() - bx;
                    let ox = dx.max(0.0);
                    let oy = dy.max(0.0);
                    let dist = (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - r;
                    let fill_cov = (0.5 - dist).clamp(0.0, 1.0);
                    if fill_cov > 0.0 && fill.a > 0 {
                        self.blend_px(px, py, fill, fill_cov);
                    }
                    if let Some((bw, bcol)) = border {
                        let inner = (0.5 - (dist + bw)).clamp(0.0, 1.0);
                        let ring_cov = (fill_cov - inner).max(0.0);
                        if ring_cov > 0.0 && bcol.a > 0 {
                            self.blend_px(px, py, bcol, ring_cov);
                        }
                    }
                }
            }
        }

        pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba) {
            let x0 = ((cx - radius - 1.5).floor() as i32).max(0);
            let y0 = ((cy - radius - 1.5).floor() as i32).max(0);
            let x1 = ((cx + radius + 1.5).ceil() as i32).min(self.width);
            let y1 = ((cy + radius + 1.5).ceil() as i32).min(self.height);
            for py in y0..y1 {
                for px in x0..x1 {
                    let dx = px as f32 + 0.5 - cx;
                    let dy = py as f32 + 0.5 - cy;
                    let d = (dx * dx + dy * dy).sqrt() - radius;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend_px(px, py, color, cov);
                    }
                }
            }
        }

        pub fn draw_aa_line(
            &mut self,
            x0: f32,
            y0: f32,
            x1: f32,
            y1: f32,
            half_width: f32,
            color: Rgba,
        ) {
            let pad = half_width + 1.5;
            let min_x = (x0.min(x1) - pad).floor() as i32;
            let min_y = (y0.min(y1) - pad).floor() as i32;
            let max_x = (x0.max(x1) + pad).ceil() as i32;
            let max_y = (y0.max(y1) + pad).ceil() as i32;
            let vx = x1 - x0;
            let vy = y1 - y0;
            let len_sq = vx * vx + vy * vy;

            for py in min_y.max(0)..max_y.min(self.height) {
                for px in min_x.max(0)..max_x.min(self.width) {
                    let wx = px as f32 + 0.5 - x0;
                    let wy = py as f32 + 0.5 - y0;
                    let t = if len_sq > 1e-6 {
                        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let dx = wx - vx * t;
                    let dy = wy - vy * t;
                    let d = (dx * dx + dy * dy).sqrt() - half_width;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        self.blend_px(px, py, color, cov);
                    }
                }
            }
        }

        fn icon_pt(box_rect: RectI, vx: f32, vy: f32) -> (f32, f32) {
            (
                box_rect.x as f32 + (vx / 24.0) * box_rect.w as f32,
                box_rect.y as f32 + (vy / 24.0) * box_rect.h as f32,
            )
        }

        fn draw_icon_poly(
            &mut self,
            box_rect: RectI,
            pts: &[(f32, f32)],
            color: Rgba,
            stroke: f32,
        ) {
            for pair in pts.windows(2) {
                let (x0, y0) = Self::icon_pt(box_rect, pair[0].0, pair[0].1);
                let (x1, y1) = Self::icon_pt(box_rect, pair[1].0, pair[1].1);
                self.draw_aa_line(x0, y0, x1, y1, stroke * 0.5, color);
            }
        }

        pub fn draw_zap_icon(&mut self, box_rect: RectI, color: Rgba, scale: f32) {
            let stroke = (1.5 * scale).max(1.2);
            self.draw_icon_poly(
                box_rect,
                &[
                    (13.0, 2.0),
                    (3.0, 14.0),
                    (12.0, 14.0),
                    (11.0, 22.0),
                    (21.0, 10.0),
                    (12.0, 10.0),
                    (13.0, 2.0),
                ],
                color,
                stroke,
            );
        }

        pub fn draw_x_icon(&mut self, box_rect: RectI, color: Rgba, scale: f32) {
            let stroke = (1.6 * scale).max(1.2);
            self.draw_icon_poly(box_rect, &[(18.0, 6.0), (6.0, 18.0)], color, stroke);
            self.draw_icon_poly(box_rect, &[(6.0, 6.0), (18.0, 18.0)], color, stroke);
        }

        pub fn draw_check_icon(&mut self, box_rect: RectI, color: Rgba, scale: f32) {
            let stroke = (1.75 * scale).max(1.3);
            self.draw_icon_poly(
                box_rect,
                &[(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)],
                color,
                stroke,
            );
        }

        pub fn draw_alert_icon(&mut self, box_rect: RectI, color: Rgba, scale: f32) {
            let stroke = (1.6 * scale).max(1.2);
            self.draw_icon_poly(
                box_rect,
                &[(12.0, 3.0), (2.2, 20.0), (21.8, 20.0), (12.0, 3.0)],
                color,
                stroke,
            );
            self.draw_icon_poly(box_rect, &[(12.0, 9.2), (12.0, 13.8)], color, stroke);
            let (dx, dy) = Self::icon_pt(box_rect, 12.0, 17.2);
            self.fill_circle(dx, dy, stroke * 0.55, color);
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
    }

    pub fn build_hud_text(snap: &StatusSnapshot, lang: Language, stop_requested: bool) -> HudText {
        let ru = lang == Language::Russian;
        let running = !snap.finished;
        let brand_hint = match snap.mode {
            StatusMode::Recycle => {
                if ru {
                    "· В корзину"
                } else {
                    "· Recycle Bin"
                }
            }
            StatusMode::Shred => {
                if ru {
                    "· Затирание"
                } else {
                    "· Shred"
                }
            }
            StatusMode::Preview => {
                if ru {
                    "· Предпросмотр"
                } else {
                    "· Preview"
                }
            }
            StatusMode::Delete => {
                if ru {
                    "· Быстрое удаление"
                } else {
                    "· Quick delete"
                }
            }
        }
        .to_owned();

        let status_title = if running {
            if stop_requested {
                if ru {
                    "Останавливаем…"
                } else {
                    "Stopping…"
                }
            } else {
                match snap.mode {
                    StatusMode::Recycle => {
                        if ru {
                            "Перемещение в корзину…"
                        } else {
                            "Moving to Recycle Bin…"
                        }
                    }
                    StatusMode::Shred => {
                        if ru {
                            "Затирание…"
                        } else {
                            "Shredding…"
                        }
                    }
                    StatusMode::Preview => {
                        if ru {
                            "Подсчёт…"
                        } else {
                            "Scanning…"
                        }
                    }
                    StatusMode::Delete => {
                        if ru {
                            "Удаление…"
                        } else {
                            "Deleting…"
                        }
                    }
                }
            }
        } else if snap.cancelled {
            if ru {
                "Отменено"
            } else {
                "Cancelled"
            }
        } else if snap.failed > 0 && (snap.succeeded > 0 || snap.entries_removed > 0) {
            if ru {
                "Выполнено частично"
            } else {
                "Partially completed"
            }
        } else if snap.failed > 0 {
            if ru {
                "Завершено с ошибками"
            } else {
                "Completed with errors"
            }
        } else if ru {
            "Завершено"
        } else {
            "Completed"
        }
        .to_owned();

        let right_metric = if !running && snap.failed > 0 {
            if ru {
                format!("{} ош.", format_count(snap.failed))
            } else {
                format!("{} err", format_count(snap.failed))
            }
        } else if let Some(frac) = snap.fraction() {
            format!("{:.0}%", (frac * 100.0).clamp(0.0, 100.0))
        } else {
            format_count(snap.entries_removed)
        };

        let target_is_error = !running && (snap.failed > 0 || snap.cancelled);
        let target_line = if target_is_error && !snap.message.is_empty() {
            snap.message.clone()
        } else if !snap.target_label.is_empty() {
            snap.target_label.clone()
        } else if !snap.message.is_empty() {
            snap.message.clone()
        } else if ru {
            "Подготовка…".to_owned()
        } else {
            "Preparing…".to_owned()
        };

        let secs = snap.elapsed().as_secs_f64();
        let active_count = snap.entries_removed.max(snap.processed);
        let speed = if secs > 0.05 {
            (active_count as f64 / secs).round() as u64
        } else {
            0
        };
        let sec_unit = if ru { "с" } else { "s" };
        let telemetry = if running {
            if let Some(total) = snap.total {
                if ru {
                    format!(
                        "{}/{} · {}/с · {secs:.1}{sec_unit}",
                        format_count(snap.processed),
                        format_count(total),
                        format_count(speed)
                    )
                } else {
                    format!(
                        "{}/{} · {}/s · {secs:.1}{sec_unit}",
                        format_count(snap.processed),
                        format_count(total),
                        format_count(speed)
                    )
                }
            } else if ru {
                format!(
                    "{} эл. · {}/с · {secs:.1}{sec_unit}",
                    format_count(snap.entries_removed),
                    format_count(speed)
                )
            } else {
                format!(
                    "{} items · {}/s · {secs:.1}{sec_unit}",
                    format_count(snap.entries_removed),
                    format_count(speed)
                )
            }
        } else if snap.failed > 0 {
            if ru {
                format!(
                    "Успешно: {} · Ошибки: {} · {secs:.1}{sec_unit}",
                    format_count(snap.succeeded),
                    format_count(snap.failed)
                )
            } else {
                format!(
                    "OK: {} · Err: {} · {secs:.1}{sec_unit}",
                    format_count(snap.succeeded),
                    format_count(snap.failed)
                )
            }
        } else if snap.entries_removed > 0 {
            if ru {
                format!(
                    "{} эл. · {secs:.1}{sec_unit}",
                    format_count(snap.entries_removed)
                )
            } else {
                format!(
                    "{} items · {secs:.1}{sec_unit}",
                    format_count(snap.entries_removed)
                )
            }
        } else if ru {
            format!(
                "Объекты: {} · {secs:.1}{sec_unit}",
                format_count(snap.succeeded)
            )
        } else {
            format!(
                "Items: {} · {secs:.1}{sec_unit}",
                format_count(snap.succeeded)
            )
        };

        let (action_label, action_disabled) = if running {
            if stop_requested {
                (
                    if ru {
                        "Остановка…"
                    } else {
                        "Stopping…"
                    }
                    .to_owned(),
                    true,
                )
            } else {
                (if ru { "Остановить" } else { "Stop" }.to_owned(), false)
            }
        } else {
            (if ru { "Закрыть" } else { "Close" }.to_owned(), false)
        };

        HudText {
            brand_hint,
            status_title,
            right_metric,
            target_line,
            target_is_error,
            telemetry,
            action_label,
            action_disabled,
        }
    }

    pub fn draw_hud_background(
        canvas: &mut Canvas<'_>,
        layout: &HudLayout,
        snap: &StatusSnapshot,
        ui: UiState,
        stop_requested: bool,
        scale: f32,
    ) {
        let running = !snap.finished;
        let has_error = snap.failed > 0 || snap.cancelled;
        let radius_sm = 6.0 * scale;
        let radius_md = 8.0 * scale;
        let border_w = scale.max(1.0);

        canvas.clear(Palette::BG_BASE);

        // Titlebar background + subtle divider.
        canvas.fill_rect(layout.header, Palette::BG_BASE);
        canvas.fill_rect(
            RectI::new(0, layout.header.h.saturating_sub(1), layout.header.w, 1),
            Palette::BORDER_SUBTLE,
        );

        // Header Zap icon.
        canvas.draw_zap_icon(layout.header_icon_box, Palette::TEXT_PRIMARY, scale);

        // Header Close button.
        let (close_bg, close_fg) = if ui.press_close {
            (Some(Palette::DANGER), Palette::TEXT_PRIMARY)
        } else if ui.hover_close {
            (Some(Palette::DANGER_SOFT), Palette::TEXT_PRIMARY)
        } else {
            (None, Palette::TEXT_SECONDARY)
        };
        if let Some(bg) = close_bg {
            canvas.fill_rounded_rect(layout.close_btn, radius_sm, bg, None);
        }
        let x_pad = (5.0 * scale).round() as i32;
        let x_box = RectI::new(
            layout.close_btn.x + x_pad,
            layout.close_btn.y + x_pad,
            (layout.close_btn.w - x_pad * 2).max(6),
            (layout.close_btn.h - x_pad * 2).max(6),
        );
        canvas.draw_x_icon(x_box, close_fg, scale);

        // Main Stealth Mono surface card.
        let card_border = if running {
            Palette::BORDER_SUBTLE
        } else if has_error {
            Palette::DANGER_BORDER
        } else {
            Palette::SUCCESS_BORDER
        };
        canvas.fill_rounded_rect(
            layout.card,
            radius_md,
            Palette::BG_SURFACE,
            Some((border_w, card_border)),
        );

        // Status indicator icon / live pulse dot.
        if running {
            let phase = (ui.anim_tick as f32 * 0.14).sin() * 0.5 + 0.5;
            let dot_alpha = (145.0 + phase * 110.0).round() as u8;
            let dot_color = if stop_requested {
                Palette::DANGER
            } else {
                Rgba::with_alpha(250, 250, 250, dot_alpha)
            };
            let cx = layout.status_icon_box.x as f32 + layout.status_icon_box.w as f32 * 0.5;
            let cy = layout.status_icon_box.y as f32 + layout.status_icon_box.h as f32 * 0.5;
            canvas.fill_circle(cx, cy, (3.2 * scale).max(2.5), dot_color);
        } else if has_error {
            canvas.draw_alert_icon(layout.status_icon_box, Palette::DANGER, scale);
        } else {
            canvas.draw_check_icon(layout.status_icon_box, Palette::SUCCESS, scale);
        }

        // Sleek pill progress bar (minimum 3px tall).
        let track = RectI::new(
            layout.bar_track.x,
            layout.bar_track.y,
            layout.bar_track.w,
            layout.bar_track.h.max(3),
        );
        let pill_r = track.h as f32 * 0.5;
        canvas.fill_rounded_rect(track, pill_r, Palette::BG_ACTIVE, None);

        let fill_color = if running {
            if stop_requested {
                Palette::DANGER
            } else {
                Palette::ACCENT
            }
        } else if has_error {
            Palette::DANGER
        } else {
            Palette::SUCCESS
        };

        if let Some(frac) = snap.fraction() {
            let fill_w = ((track.w as f32) * frac.clamp(0.0, 1.0)).round() as i32;
            if fill_w > 0 {
                let fill_rect =
                    RectI::new(track.x, track.y, fill_w.max(track.h).min(track.w), track.h);
                canvas.fill_rounded_rect(fill_rect, pill_r, fill_color, None);
            }
        } else {
            // Smooth cosine ping-pong glider across the track for indeterminate folder runs.
            let t = (ui.anim_tick % 48) as f32 / 48.0;
            let ease = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
            let pill_w = ((track.w as f32) * 0.28).round() as i32;
            let max_travel = (track.w - pill_w).max(0);
            let pill_x = track.x + ((max_travel as f32) * ease).round() as i32;
            let pill_rect = RectI::new(pill_x, track.y, pill_w.max(track.h), track.h);
            canvas.fill_rounded_rect(pill_rect, pill_r, fill_color, None);
        }

        // Divider above telemetry footer inside card.
        canvas.fill_rect(
            RectI::new(
                layout.bar_track.x,
                layout.card_divider_y,
                layout.bar_track.w,
                1,
            ),
            Palette::BORDER_SUBTLE,
        );

        // Action button (Stop while running, Close when finished).
        let (btn_bg, btn_border) = if running {
            if stop_requested {
                (Palette::BG_SURFACE, Palette::BORDER_SUBTLE)
            } else if ui.press_action {
                (Palette::DANGER_ACTIVE, Palette::DANGER)
            } else if ui.hover_action {
                (Palette::DANGER_HOVER, Palette::DANGER)
            } else {
                (Palette::DANGER_SOFT, Palette::DANGER_BORDER)
            }
        } else if ui.press_action {
            (Palette::BG_ACTIVE, Palette::BORDER_STRONG)
        } else if ui.hover_action {
            (Palette::BG_HOVER, Palette::BORDER_STRONG)
        } else {
            (Palette::BG_BASE, Palette::BORDER_SUBTLE)
        };
        canvas.fill_rounded_rect(
            layout.action_btn,
            radius_sm,
            btn_bg,
            Some((border_w, btn_border)),
        );

        // Fallback outer 1px border when DWM rounded borders are unavailable (Windows 10).
        if !ui.dwm_rounded && canvas.width >= 2 && canvas.height >= 2 {
            let w = canvas.width;
            let h = canvas.height;
            canvas.fill_rect(RectI::new(0, 0, w, 1), Palette::BORDER_SUBTLE);
            canvas.fill_rect(RectI::new(0, h - 1, w, 1), Palette::BORDER_SUBTLE);
            canvas.fill_rect(RectI::new(0, 1, 1, h - 2), Palette::BORDER_SUBTLE);
            canvas.fill_rect(RectI::new(w - 1, 1, 1, h - 2), Palette::BORDER_SUBTLE);
        }
    }
}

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
    fn canvas_sdf_renders_without_panics_and_exact_colors() {
        use render::*;
        let w = LOGICAL_WIDTH;
        let h = LOGICAL_HEIGHT;
        let mut pixels = vec![0u32; (w * h) as usize];
        let layout = HudLayout::scaled(1.0);
        let mut snap = StatusSnapshot::new(StatusMode::Delete, Some(10));
        snap.processed = 5;
        snap.target_label = "dist".to_owned();

        let mut canvas = Canvas::new(&mut pixels, w, h);
        draw_hud_background(&mut canvas, &layout, &snap, UiState::default(), false, 1.0);

        // Header background inside the Win10 fallback border matches BG_BASE (#09090B).
        assert_eq!(pixels[(4 * w + 4) as usize], Palette::BG_BASE.to_dib());
        assert_eq!(Palette::DANGER.to_dib(), 0x00EF_4444);
        assert_eq!(Palette::DANGER.to_gdi(), 0x0044_44EF);

        // Card interior matches BG_SURFACE (#111114 -> 0x00111114).
        let card_px = pixels[(60 * w + 100) as usize];
        assert_eq!(card_px, Palette::BG_SURFACE.to_dib());

        // Filled half of progress bar matches ACCENT (#FAFAFA).
        let bar_y = layout.bar_track.y + layout.bar_track.h / 2;
        let bar_filled_px = pixels[(bar_y * w + layout.bar_track.x + 10) as usize];
        assert_eq!(bar_filled_px, Palette::ACCENT.to_dib());

        // With DWM rounding enabled, pixel (0, 0) is also pure BG_BASE.
        let mut canvas = Canvas::new(&mut pixels, w, h);
        draw_hud_background(
            &mut canvas,
            &layout,
            &snap,
            UiState {
                dwm_rounded: true,
                ..UiState::default()
            },
            false,
            1.0,
        );
        assert_eq!(pixels[0], Palette::BG_BASE.to_dib());
    }

    #[test]
    fn hud_text_formats_running_and_terminal_states() {
        use render::build_hud_text;
        let mut snap = StatusSnapshot::new(StatusMode::Delete, None);
        snap.entries_removed = 12_480;
        snap.target_label = "node_modules".to_owned();

        let running_ru = build_hud_text(&snap, Language::Russian, false);
        assert_eq!(running_ru.status_title, "Удаление…");
        assert_eq!(running_ru.right_metric, "12 480");
        assert_eq!(running_ru.target_line, "node_modules");
        assert_eq!(running_ru.action_label, "Остановить");
        assert!(!running_ru.action_disabled);

        snap.finished = true;
        snap.succeeded = 1;
        snap.finished_at = Some(snap.started + Duration::from_secs(2));
        let done_en = build_hud_text(&snap, Language::English, false);
        assert_eq!(done_en.status_title, "Completed");
        assert_eq!(done_en.right_metric, "100%");
        assert_eq!(done_en.action_label, "Close");
        assert!(!done_en.target_is_error);

        snap.failed = 1;
        snap.message = "locked.txt: Access is denied".to_owned();
        let err_ru = build_hud_text(&snap, Language::Russian, false);
        assert_eq!(err_ru.status_title, "Выполнено частично");
        assert_eq!(err_ru.right_metric, "1 ош.");
        assert!(err_ru.target_is_error);
        assert_eq!(err_ru.target_line, "locked.txt: Access is denied");
    }
}

#[cfg(windows)]
pub mod native {
    #![allow(clashing_extern_declarations)]

    use super::render::{
        build_hud_text, draw_hud_background, Canvas, HudLayout, Palette, RectI, Rgba, UiState,
        LOGICAL_HEIGHT, LOGICAL_WIDTH,
    };
    use super::StatusStore;
    use crate::settings::{Language, Settings, StatusPlacement};
    use std::ffi::c_void;
    use std::thread;
    use std::time::{Duration, Instant};

    type Hwnd = *mut c_void;
    type Hdc = *mut c_void;
    type Hbitmap = *mut c_void;
    type Hfont = *mut c_void;
    type Hcursor = *mut c_void;
    type Hmonitor = *mut c_void;
    type Hinstance = *mut c_void;
    type Lparam = isize;
    type Wparam = usize;
    type Lresult = isize;

    const WM_DESTROY: u32 = 0x0002;
    const WM_PAINT: u32 = 0x000F;
    const WM_CLOSE: u32 = 0x0010;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_SETCURSOR: u32 = 0x0020;
    const WM_MOUSEACTIVATE: u32 = 0x0021;
    const WM_NCCREATE: u32 = 0x0081;
    const WM_NCDESTROY: u32 = 0x0082;
    const WM_TIMER: u32 = 0x0113;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_CAPTURECHANGED: u32 = 0x0215;
    const WM_MOUSELEAVE: u32 = 0x02A3;
    const WM_DPICHANGED: u32 = 0x02E0;

    const MA_NOACTIVATE: isize = 3;
    const HTCLIENT: isize = 1;
    const GWLP_USERDATA: i32 = -21;
    const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

    const CS_HREDRAW: u32 = 0x0002;
    const CS_VREDRAW: u32 = 0x0001;
    const WS_POPUP: u32 = 0x8000_0000;
    const WS_CLIPSIBLINGS: u32 = 0x0400_0000;
    const WS_CLIPCHILDREN: u32 = 0x0200_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;

    const SW_SHOWNOACTIVATE: i32 = 4;
    const HWND_TOPMOST: Hwnd = -1isize as Hwnd;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;

    const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
    const MONITOR_DEFAULTTONEAREST: u32 = 2;
    const LOGPIXELSX: i32 = 88;
    const TME_LEAVE: u32 = 0x0000_0002;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: u32 = 2;

    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;
    const SRCCOPY: u32 = 0x00CC_0020;
    const TRANSPARENT_BK: i32 = 1;
    const CLEARTYPE_QUALITY: u32 = 5;
    const DEFAULT_CHARSET: u32 = 1;
    const OUT_DEFAULT_PRECIS: u32 = 0;
    const CLIP_DEFAULT_PRECIS: u32 = 0;
    const DEFAULT_PITCH_AND_FAMILY: u32 = 0;

    const DT_LEFT: u32 = 0x0000;
    const DT_CENTER: u32 = 0x0001;
    const DT_RIGHT: u32 = 0x0002;
    const DT_VCENTER: u32 = 0x0004;
    const DT_SINGLELINE: u32 = 0x0020;
    const DT_NOPREFIX: u32 = 0x0800;
    const DT_END_ELLIPSIS: u32 = 0x8000;

    const IDC_ARROW: *const u16 = 32512usize as *const u16;
    const IDC_HAND: *const u16 = 32649usize as *const u16;

    const CLASS_NAME: &[u16] = &[
        90, 97, 112, 83, 116, 101, 97, 108, 116, 104, 72, 117, 100, 0, // "ZapStealthHud"
    ];
    const TITLE_NAME: &[u16] = &[90, 97, 112, 0];

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct MonitorInfo {
        cb_size: u32,
        rc_monitor: Rect,
        rc_work: Rect,
        dw_flags: u32,
    }

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, Wparam, Lparam) -> Lresult>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Hwnd,
        h_cursor: Hcursor,
        hbr_background: Hwnd,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct CreateStructW {
        lp_create_params: *mut c_void,
        h_instance: Hinstance,
        h_menu: Hwnd,
        hwnd_parent: Hwnd,
        cy: i32,
        cx: i32,
        y: i32,
        x: i32,
        style: i32,
        lpsz_name: *const u16,
        lpsz_class: *const u16,
        dw_ex_style: u32,
    }

    #[repr(C)]
    struct PaintStruct {
        hdc: Hdc,
        f_erase: i32,
        rc_paint: Rect,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: Wparam,
        l_param: Lparam,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct TrackMouseEvent {
        cb_size: u32,
        dw_flags: u32,
        hwnd_track: Hwnd,
        dw_hover_time: u32,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u32; 1],
    }

    #[repr(C)]
    struct LogFontW {
        lf_height: i32,
        lf_width: i32,
        lf_escapement: i32,
        lf_orientation: i32,
        lf_weight: i32,
        lf_italic: u8,
        lf_underline: u8,
        lf_strike_out: u8,
        lf_char_set: u8,
        lf_out_precision: u8,
        lf_clip_precision: u8,
        lf_quality: u8,
        lf_pitch_and_family: u8,
        lf_face_name: [u16; 32],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn GetModuleHandleA(name: *const u8) -> Hinstance;
        fn LoadLibraryA(name: *const u8) -> Hinstance;
        fn GetProcAddress(module: Hinstance, name: *const u8) -> *const c_void;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(wc: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex: u32,
            class: *const u16,
            title: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: Hwnd,
            inst: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn UpdateWindow(hwnd: Hwnd) -> i32;
        fn SetWindowPos(
            hwnd: Hwnd,
            insert_after: Hwnd,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn SetTimer(hwnd: Hwnd, id: usize, ms: u32, proc: *mut c_void) -> usize;
        fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
        #[link_name = "GetMessageW"]
        fn get_message_status(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        #[link_name = "TranslateMessage"]
        fn translate_message_status(msg: *const Msg) -> i32;
        #[link_name = "DispatchMessageW"]
        fn dispatch_message_status(msg: *const Msg) -> Lresult;
        fn PostQuitMessage(code: i32);
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: Wparam, l: Lparam) -> Lresult;
        fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> Hdc;
        fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
        fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn DrawTextW(hdc: Hdc, text: *const u16, count: i32, rect: *mut Rect, format: u32) -> i32;
        fn GetCursorPos(pt: *mut Point) -> i32;
        fn MonitorFromPoint(pt: Point, flags: u32) -> Hmonitor;
        fn GetMonitorInfoW(mon: Hmonitor, info: *mut MonitorInfo) -> i32;
        fn LoadCursorW(inst: Hinstance, name: *const u16) -> Hcursor;
        fn SetCursor(cursor: Hcursor) -> Hcursor;
        fn SetCapture(hwnd: Hwnd) -> Hwnd;
        fn ReleaseCapture() -> i32;
        fn TrackMouseEvent(tme: *mut TrackMouseEvent) -> i32;
        fn GetDC(hwnd: Hwnd) -> Hdc;
        fn ReleaseDC(hwnd: Hwnd, hdc: Hdc) -> i32;
        #[cfg(target_pointer_width = "64")]
        fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, val: isize) -> isize;
        #[cfg(target_pointer_width = "64")]
        fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        #[cfg(target_pointer_width = "32")]
        fn SetWindowLongW(hwnd: Hwnd, index: i32, val: isize) -> isize;
        #[cfg(target_pointer_width = "32")]
        fn GetWindowLongW(hwnd: Hwnd, index: i32) -> isize;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: Hdc) -> Hdc;
        fn DeleteDC(hdc: Hdc) -> i32;
        fn CreateDIBSection(
            hdc: Hdc,
            pbmi: *const BitmapInfo,
            usage: u32,
            ppv_bits: *mut *mut c_void,
            hsection: Hwnd,
            offset: u32,
        ) -> Hbitmap;
        fn SelectObject(hdc: Hdc, obj: Hwnd) -> Hwnd;
        fn DeleteObject(obj: Hwnd) -> i32;
        fn BitBlt(
            dest: Hdc,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            src: Hdc,
            sx: i32,
            sy: i32,
            rop: u32,
        ) -> i32;
        fn SetBkMode(hdc: Hdc, mode: i32) -> i32;
        fn SetTextColor(hdc: Hdc, color: u32) -> u32;
        fn CreateFontW(
            height: i32,
            width: i32,
            esc: i32,
            ori: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strike: u32,
            charset: u32,
            out_prec: u32,
            clip_prec: u32,
            quality: u32,
            pitch_family: u32,
            face: *const u16,
        ) -> Hfont;
        fn EnumFontFamiliesExW(
            hdc: Hdc,
            lp_logfont: *const LogFontW,
            lp_proc: unsafe extern "system" fn(*const c_void, *const c_void, u32, Lparam) -> i32,
            lparam: Lparam,
            flags: u32,
        ) -> i32;
        fn GetDeviceCaps(hdc: Hdc, index: i32) -> i32;
        fn GdiFlush() -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: Hwnd,
            attr: u32,
            pv_attr: *const c_void,
            cb_attr: u32,
        ) -> i32;
    }

    unsafe fn set_user_data(hwnd: Hwnd, val: isize) -> isize {
        #[cfg(target_pointer_width = "64")]
        {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, val)
        }
        #[cfg(target_pointer_width = "32")]
        {
            SetWindowLongW(hwnd, GWLP_USERDATA, val)
        }
    }

    unsafe fn get_user_data(hwnd: Hwnd) -> isize {
        #[cfg(target_pointer_width = "64")]
        {
            GetWindowLongPtrW(hwnd, GWLP_USERDATA)
        }
        #[cfg(target_pointer_width = "32")]
        {
            GetWindowLongW(hwnd, GWLP_USERDATA)
        }
    }

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn enable_per_monitor_dpi() {
        let user32 = GetModuleHandleA(c"user32.dll".as_ptr() as *const u8);
        if user32.is_null() {
            return;
        }
        let proc = GetProcAddress(
            user32,
            c"SetProcessDpiAwarenessContext".as_ptr() as *const u8,
        );
        if proc.is_null() {
            return;
        }
        let f: unsafe extern "system" fn(*mut c_void) -> i32 = std::mem::transmute(proc);
        // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = (HANDLE)-4.
        let _ = f((-4isize) as *mut c_void);
    }

    unsafe fn monitor_dpi(mon: Hmonitor) -> u32 {
        if !mon.is_null() {
            let shcore = LoadLibraryA(c"shcore.dll".as_ptr() as *const u8);
            if !shcore.is_null() {
                let proc = GetProcAddress(shcore, c"GetDpiForMonitor".as_ptr() as *const u8);
                if !proc.is_null() {
                    let f: unsafe extern "system" fn(Hmonitor, i32, *mut u32, *mut u32) -> i32 =
                        std::mem::transmute(proc);
                    let (mut dx, mut dy) = (0u32, 0u32);
                    if f(mon, 0, &mut dx, &mut dy) >= 0 && dx >= 96 {
                        return dx;
                    }
                }
            }
        }
        let hdc = GetDC(std::ptr::null_mut());
        if hdc.is_null() {
            96
        } else {
            let v = GetDeviceCaps(hdc, LOGPIXELSX);
            ReleaseDC(std::ptr::null_mut(), hdc);
            v.max(96) as u32
        }
    }

    unsafe fn target_monitor(settings: &Settings) -> Hmonitor {
        if settings.status.monitor.eq_ignore_ascii_case("primary") {
            let mon = MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            if !mon.is_null() {
                return mon;
            }
        }
        let mut pt = Point { x: 0, y: 0 };
        if GetCursorPos(&mut pt) != 0 {
            let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            if !mon.is_null() {
                return mon;
            }
        }
        MonitorFromPoint(Point { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY)
    }

    unsafe fn compute_window_rect(settings: &Settings) -> (i32, i32, u32) {
        let mon = target_monitor(settings);
        let dpi = monitor_dpi(mon);
        let mut info = MonitorInfo {
            cb_size: std::mem::size_of::<MonitorInfo>() as u32,
            rc_monitor: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            rc_work: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            dw_flags: 0,
        };
        if !mon.is_null() {
            let _ = GetMonitorInfoW(mon, &mut info);
        }
        let placement = if settings.status.placement == StatusPlacement::Custom {
            StatusPlacement::Custom
        } else {
            settings.status.placement
        };
        let (x, y) = super::placement_origin(
            placement,
            info.rc_work.left,
            info.rc_work.top,
            info.rc_work.right,
            info.rc_work.bottom,
            LOGICAL_WIDTH,
            LOGICAL_HEIGHT,
            settings.status.x,
            settings.status.y,
            dpi,
        );
        (x, y, dpi)
    }

    unsafe extern "system" fn font_enum_cb(
        _: *const c_void,
        _: *const c_void,
        _: u32,
        lparam: Lparam,
    ) -> i32 {
        *(lparam as *mut bool) = true;
        0
    }

    unsafe fn font_exists(hdc: Hdc, family: &str) -> bool {
        let mut lf = LogFontW {
            lf_height: 0,
            lf_width: 0,
            lf_escapement: 0,
            lf_orientation: 0,
            lf_weight: 0,
            lf_italic: 0,
            lf_underline: 0,
            lf_strike_out: 0,
            lf_char_set: DEFAULT_CHARSET as u8,
            lf_out_precision: 0,
            lf_clip_precision: 0,
            lf_quality: 0,
            lf_pitch_and_family: 0,
            lf_face_name: [0; 32],
        };
        for (i, u) in family.encode_utf16().take(31).enumerate() {
            lf.lf_face_name[i] = u;
        }
        let mut found = false;
        EnumFontFamiliesExW(hdc, &lf, font_enum_cb, &mut found as *mut bool as Lparam, 0);
        found
    }

    unsafe fn make_font(px_height: f32, weight: i32, face: &[u16]) -> Hfont {
        CreateFontW(
            -(px_height.round() as i32).max(10),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            DEFAULT_PITCH_AND_FAMILY,
            face.as_ptr(),
        )
    }

    struct FontSet {
        brand: Hfont,
        title: Hfont,
        body: Hfont,
        mono_sm: Hfont,
        mono_md: Hfont,
        button: Hfont,
    }

    impl FontSet {
        unsafe fn create(hdc: Hdc, scale: f32) -> Self {
            let sans_name = if font_exists(hdc, "Segoe UI Variable Text") {
                "Segoe UI Variable Text"
            } else {
                "Segoe UI"
            };
            let mono_name = if font_exists(hdc, "Cascadia Mono") {
                "Cascadia Mono"
            } else {
                "Consolas"
            };
            let sans_w = wide_z(sans_name);
            let mono_w = wide_z(mono_name);
            Self {
                brand: make_font(15.0 * scale, 600, &sans_w),
                title: make_font(16.0 * scale, 600, &sans_w),
                body: make_font(14.5 * scale, 400, &sans_w),
                mono_sm: make_font(13.0 * scale, 400, &mono_w),
                mono_md: make_font(14.5 * scale, 600, &mono_w),
                button: make_font(14.0 * scale, 500, &sans_w),
            }
        }

        unsafe fn destroy(&mut self) {
            for f in [
                &mut self.brand,
                &mut self.title,
                &mut self.body,
                &mut self.mono_sm,
                &mut self.mono_md,
                &mut self.button,
            ] {
                if !f.is_null() {
                    DeleteObject(*f);
                    *f = std::ptr::null_mut();
                }
            }
        }
    }

    struct BackBuffer {
        mem_dc: Hdc,
        bitmap: Hbitmap,
        old_bitmap: Hwnd,
        bits: *mut u32,
        width: i32,
        height: i32,
    }

    impl BackBuffer {
        unsafe fn create(ref_dc: Hdc, width: i32, height: i32) -> Option<Self> {
            let mem_dc = CreateCompatibleDC(ref_dc);
            if mem_dc.is_null() {
                return None;
            }
            let bmi = BitmapInfo {
                bmi_header: BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: width,
                    bi_height: -height, // top-down DIB
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: BI_RGB,
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(mem_dc);
                return None;
            }
            let old_bitmap = SelectObject(mem_dc, bitmap);
            Some(Self {
                mem_dc,
                bitmap,
                old_bitmap,
                bits: bits as *mut u32,
                width,
                height,
            })
        }

        unsafe fn destroy(&mut self) {
            if !self.mem_dc.is_null() {
                if !self.old_bitmap.is_null() {
                    SelectObject(self.mem_dc, self.old_bitmap);
                    self.old_bitmap = std::ptr::null_mut();
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                    self.bitmap = std::ptr::null_mut();
                }
                DeleteDC(self.mem_dc);
                self.mem_dc = std::ptr::null_mut();
            }
            self.bits = std::ptr::null_mut();
        }
    }

    struct WindowState {
        store: StatusStore,
        lang: Language,
        dpi: u32,
        width: i32,
        height: i32,
        layout: HudLayout,
        ui: UiState,
        tracking_mouse: bool,
        mouse_inside: bool,
        dragging: bool,
        drag_offset_x: i32,
        drag_offset_y: i32,
        dwell: Duration,
        finished_visible_since: Option<Instant>,
        arrow_cursor: Hcursor,
        hand_cursor: Hcursor,
        fonts: Option<FontSet>,
        back: Option<BackBuffer>,
    }

    impl WindowState {
        fn scale(&self) -> f32 {
            self.dpi.max(96) as f32 / 96.0
        }

        unsafe fn ensure_resources(&mut self, hdc: Hdc) {
            if self.fonts.is_none() {
                self.fonts = Some(FontSet::create(hdc, self.scale()));
            }
            let need_back = match &self.back {
                Some(b) => b.width != self.width || b.height != self.height,
                None => true,
            };
            if need_back {
                if let Some(mut old) = self.back.take() {
                    old.destroy();
                }
                self.back = BackBuffer::create(hdc, self.width, self.height);
            }
        }

        unsafe fn destroy_resources(&mut self) {
            if let Some(mut back) = self.back.take() {
                back.destroy();
            }
            if let Some(mut fonts) = self.fonts.take() {
                fonts.destroy();
            }
        }
    }

    unsafe fn draw_gdi_text(
        hdc: Hdc,
        font: Hfont,
        color: Rgba,
        rect: RectI,
        text: &str,
        flags: u32,
    ) {
        if text.is_empty() || rect.w <= 0 || rect.h <= 0 {
            return;
        }
        let prev_font = SelectObject(hdc, font);
        SetTextColor(hdc, color.to_gdi());
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut r = Rect {
            left: rect.x,
            top: rect.y,
            right: rect.x + rect.w,
            bottom: rect.y + rect.h,
        };
        DrawTextW(hdc, wide.as_ptr(), wide.len() as i32, &mut r, flags);
        if !prev_font.is_null() {
            SelectObject(hdc, prev_font);
        }
    }

    unsafe fn paint_window(hwnd: Hwnd, state: &mut WindowState, paint_hdc: Hdc) {
        state.ensure_resources(paint_hdc);
        let scale = state.scale();
        let (Some(back), Some(fonts)) = (&mut state.back, &state.fonts) else {
            return;
        };
        let snap = state.store.snapshot();
        let stop_req = crate::stop::is_stop_requested();
        let len = (back.width as usize) * (back.height as usize);
        let pixels = std::slice::from_raw_parts_mut(back.bits, len);
        let mut canvas = Canvas::new(pixels, back.width, back.height);
        draw_hud_background(&mut canvas, &state.layout, &snap, state.ui, stop_req, scale);

        let text = build_hud_text(&snap, state.lang, stop_req);
        let dc = back.mem_dc;
        SetBkMode(dc, TRANSPARENT_BK);

        // Header: "Zap" + muted mode hint.
        let brand_x = state.layout.header_brand.x;
        let brand_y = state.layout.header_brand.y;
        let zap_w = (32.0 * scale).round() as i32;
        draw_gdi_text(
            dc,
            fonts.brand,
            Palette::TEXT_PRIMARY,
            RectI::new(brand_x, brand_y, zap_w, state.layout.header_brand.h),
            "Zap",
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let hint_x = brand_x + zap_w;
        draw_gdi_text(
            dc,
            fonts.body,
            Palette::TEXT_MUTED,
            RectI::new(
                hint_x,
                brand_y,
                (state.layout.close_btn.x - hint_x - (6.0 * scale).round() as i32).max(0),
                state.layout.header_brand.h,
            ),
            &text.brand_hint,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // Card Row 1: status title + right metric.
        draw_gdi_text(
            dc,
            fonts.title,
            Palette::TEXT_PRIMARY,
            state.layout.status_title,
            &text.status_title,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let metric_color = if snap.finished && snap.failed > 0 {
            Palette::DANGER
        } else {
            Palette::TEXT_SECONDARY
        };
        draw_gdi_text(
            dc,
            fonts.mono_md,
            metric_color,
            state.layout.status_right,
            &text.right_metric,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        // Card Row 3: target summary or error text.
        draw_gdi_text(
            dc,
            fonts.body,
            if text.target_is_error {
                Palette::DANGER
            } else {
                Palette::TEXT_SECONDARY
            },
            state.layout.target_text,
            &text.target_line,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );

        // Card Row 4: telemetry + action button label.
        draw_gdi_text(
            dc,
            fonts.mono_sm,
            Palette::TEXT_MUTED,
            state.layout.telemetry,
            &text.telemetry,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        let btn_fg = if !snap.finished {
            if text.action_disabled {
                Palette::TEXT_MUTED
            } else if state.ui.press_action {
                Palette::TEXT_PRIMARY
            } else {
                Palette::DANGER
            }
        } else {
            Palette::TEXT_PRIMARY
        };
        draw_gdi_text(
            dc,
            fonts.button,
            btn_fg,
            state.layout.action_btn,
            &text.action_label,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let _ = GdiFlush();
        BitBlt(paint_hdc, 0, 0, back.width, back.height, dc, 0, 0, SRCCOPY);
        let _ = hwnd;
    }

    fn client_pos(l: Lparam) -> (i32, i32) {
        (
            (l & 0xffff) as i16 as i32,
            ((l >> 16) & 0xffff) as i16 as i32,
        )
    }

    unsafe fn wnd_proc(hwnd: Hwnd, msg: u32, w: Wparam, l: Lparam) -> Lresult {
        if msg == WM_NCCREATE {
            let cs = &*(l as *const CreateStructW);
            set_user_data(hwnd, cs.lp_create_params as isize);
            return DefWindowProcW(hwnd, msg, w, l);
        }

        let ptr = get_user_data(hwnd) as *mut WindowState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, w, l);
        }
        let state = &mut *ptr;

        match msg {
            WM_ERASEBKGND => 1,
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            WM_PAINT => {
                let mut ps = PaintStruct {
                    hdc: std::ptr::null_mut(),
                    f_erase: 0,
                    rc_paint: Rect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    f_restore: 0,
                    f_inc_update: 0,
                    rgb_reserved: [0; 32],
                };
                let hdc = BeginPaint(hwnd, &mut ps);
                if !hdc.is_null() {
                    paint_window(hwnd, state, hdc);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_SETCURSOR => {
                if (l & 0xffff) == HTCLIENT {
                    let over_interactive = state.ui.hover_close
                        || (state.ui.hover_action
                            && (state.store.snapshot().finished
                                || !crate::stop::is_stop_requested()));
                    SetCursor(if over_interactive {
                        state.hand_cursor
                    } else {
                        state.arrow_cursor
                    });
                    return 1;
                }
                DefWindowProcW(hwnd, msg, w, l)
            }
            WM_MOUSEMOVE => {
                let (px, py) = client_pos(l);
                if state.dragging {
                    let mut pt = Point { x: 0, y: 0 };
                    if GetCursorPos(&mut pt) != 0 {
                        SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            pt.x - state.drag_offset_x,
                            pt.y - state.drag_offset_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                    return 0;
                }
                if !state.tracking_mouse {
                    let mut tme = TrackMouseEvent {
                        cb_size: std::mem::size_of::<TrackMouseEvent>() as u32,
                        dw_flags: TME_LEAVE,
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    state.tracking_mouse = TrackMouseEvent(&mut tme) != 0;
                }
                state.mouse_inside = true;
                let hc = state.layout.close_btn.contains(px, py);
                let ha = state.layout.action_btn.contains(px, py);
                if hc != state.ui.hover_close || ha != state.ui.hover_action {
                    state.ui.hover_close = hc;
                    state.ui.hover_action = ha;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                0
            }
            WM_MOUSELEAVE => {
                state.tracking_mouse = false;
                state.mouse_inside = false;
                if state.ui.hover_close
                    || state.ui.hover_action
                    || state.ui.press_close
                    || state.ui.press_action
                {
                    state.ui.hover_close = false;
                    state.ui.hover_action = false;
                    state.ui.press_close = false;
                    state.ui.press_action = false;
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                0
            }
            WM_LBUTTONDOWN => {
                let (px, py) = client_pos(l);
                if state.layout.close_btn.contains(px, py) {
                    state.ui.press_close = true;
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                } else if state.layout.action_btn.contains(px, py) {
                    state.ui.press_action = true;
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                } else if state.layout.header.contains(px, py) {
                    let mut pt = Point { x: 0, y: 0 };
                    let mut wr = Rect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    if GetCursorPos(&mut pt) != 0 && GetWindowRect(hwnd, &mut wr) != 0 {
                        state.dragging = true;
                        state.drag_offset_x = pt.x - wr.left;
                        state.drag_offset_y = pt.y - wr.top;
                        SetCapture(hwnd);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                let (px, py) = client_pos(l);
                let was_close = state.ui.press_close;
                let was_action = state.ui.press_action;
                let was_drag = state.dragging;
                state.ui.press_close = false;
                state.ui.press_action = false;
                state.dragging = false;
                if was_close || was_action || was_drag {
                    ReleaseCapture();
                }
                if was_close && state.layout.close_btn.contains(px, py) {
                    DestroyWindow(hwnd);
                    return 0;
                }
                if was_action && state.layout.action_btn.contains(px, py) {
                    let snap = state.store.snapshot();
                    if snap.finished {
                        DestroyWindow(hwnd);
                        return 0;
                    } else if !crate::stop::is_stop_requested() {
                        crate::stop::request_stop();
                    }
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
                0
            }
            WM_CAPTURECHANGED => {
                state.ui.press_close = false;
                state.ui.press_action = false;
                state.dragging = false;
                InvalidateRect(hwnd, std::ptr::null(), 0);
                0
            }
            WM_DPICHANGED => {
                let new_dpi = (w & 0xffff) as u32;
                if new_dpi >= 96 {
                    state.dpi = new_dpi;
                    let scale = state.scale();
                    state.width = (LOGICAL_WIDTH as f32 * scale).round() as i32;
                    state.height = (LOGICAL_HEIGHT as f32 * scale).round() as i32;
                    state.layout = HudLayout::scaled(scale);
                    if let Some(mut fonts) = state.fonts.take() {
                        fonts.destroy();
                    }
                    let suggested = &*(l as *const Rect);
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        suggested.left,
                        suggested.top,
                        state.width,
                        state.height,
                        SWP_NOACTIVATE,
                    );
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                0
            }
            WM_TIMER => {
                state.ui.anim_tick = state.ui.anim_tick.wrapping_add(1);
                let snap = state.store.snapshot();
                if snap.finished {
                    if state.mouse_inside || state.dragging {
                        state.finished_visible_since = Some(Instant::now());
                    } else {
                        let visible_since = *state
                            .finished_visible_since
                            .get_or_insert_with(Instant::now);
                        if visible_since.elapsed() >= state.dwell {
                            KillTimer(hwnd, 1);
                            DestroyWindow(hwnd);
                            return 0;
                        }
                    }
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, 1);
                state.destroy_resources();
                PostQuitMessage(0);
                0
            }
            WM_NCDESTROY => {
                set_user_data(hwnd, 0);
                drop(Box::from_raw(ptr));
                DefWindowProcW(hwnd, msg, w, l)
            }
            _ => DefWindowProcW(hwnd, msg, w, l),
        }
    }

    unsafe extern "system" fn wnd_proc_trampoline(
        hwnd: Hwnd,
        msg: u32,
        w: Wparam,
        l: Lparam,
    ) -> Lresult {
        wnd_proc(hwnd, msg, w, l)
    }

    pub fn spawn(store: StatusStore, settings: &Settings) -> thread::JoinHandle<()> {
        let settings = settings.clone();
        thread::spawn(move || unsafe {
            enable_per_monitor_dpi();
            let inst = GetModuleHandleW(std::ptr::null());
            let arrow_cursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            let hand_cursor = LoadCursorW(std::ptr::null_mut(), IDC_HAND);
            let wc = WndClassW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfn_wnd_proc: Some(wnd_proc_trampoline),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: inst,
                h_icon: std::ptr::null_mut(),
                h_cursor: arrow_cursor,
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: CLASS_NAME.as_ptr(),
            };
            if RegisterClassW(&wc) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return;
            }

            let (origin_x, origin_y, dpi) = compute_window_rect(&settings);
            let scale = dpi.max(96) as f32 / 96.0;
            let width = (LOGICAL_WIDTH as f32 * scale).round() as i32;
            let height = (LOGICAL_HEIGHT as f32 * scale).round() as i32;
            let lang = settings.language.resolve();

            let state = Box::new(WindowState {
                store,
                lang,
                dpi,
                width,
                height,
                layout: HudLayout::scaled(scale),
                ui: UiState::default(),
                tracking_mouse: false,
                mouse_inside: false,
                dragging: false,
                drag_offset_x: 0,
                drag_offset_y: 0,
                dwell: Duration::from_secs(settings.status.dwell_seconds.into()),
                finished_visible_since: None,
                arrow_cursor,
                hand_cursor,
                fonts: None,
                back: None,
            });
            let state_ptr = Box::into_raw(state);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS_NAME.as_ptr(),
                TITLE_NAME.as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                origin_x,
                origin_y,
                width,
                height,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                inst,
                state_ptr as *mut c_void,
            );
            if hwnd.is_null() {
                drop(Box::from_raw(state_ptr));
                return;
            }

            let dark_mode: u32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_mode as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let corner_pref: u32 = DWMWCP_ROUND;
            let rounded_hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner_pref as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let border_color: u32 = Rgba::rgb(39, 39, 43).to_gdi();
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                &border_color as *const u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            );
            (*state_ptr).ui.dwm_rounded = rounded_hr >= 0;

            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                origin_x,
                origin_y,
                width,
                height,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            UpdateWindow(hwnd);
            SetTimer(hwnd, 1, 33, std::ptr::null_mut());

            let mut m = Msg {
                hwnd: std::ptr::null_mut(),
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: Point { x: 0, y: 0 },
            };
            while get_message_status(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
                translate_message_status(&m);
                dispatch_message_status(&m);
            }
        })
    }
}
