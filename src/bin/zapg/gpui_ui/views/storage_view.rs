use super::{
    root::ZapRootView,
    storage_scan::{self, Progress, Report, Target},
};
use crate::gpui_ui::{
    components::{Button, ButtonVariant, SegmentedControl},
    theme::Theme,
};
use gpui::{div, prelude::*, px, relative, svg, AnyElement, Context, FontWeight, ScrollHandle};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Storage {
    pub projects: bool,
    quick: bool,
    pub(super) tree: super::storage_tree::Tree,
    loading: bool,
    links: Vec<storage_scan::Shortcut>,
    stack: Vec<(Target, Arc<Report>)>,
    recent: VecDeque<(Target, Instant, Arc<Report>)>,
    refreshed: Option<Instant>,
    quick_scroll: gpui::UniformListScrollHandle,
    pub(super) running: Option<Arc<Progress>>,
    error: Option<String>,
    page: usize,
    selected: Option<usize>,
    hovered: Option<usize>,
    map_drives_visible: bool,
}
impl Storage {
    pub fn new(projects: bool) -> Self {
        Self {
            projects,
            quick: !projects,
            tree: Default::default(),
            loading: false,
            links: Vec::new(),
            stack: Vec::new(),
            recent: Default::default(),
            refreshed: None,
            quick_scroll: Default::default(),
            running: None,
            error: None,
            page: 0,
            selected: None,
            hovered: None,
            map_drives_visible: false,
        }
    }
    fn show_report(&mut self, target: Target, report: Arc<Report>, child: bool) {
        if !child {
            self.stack.clear()
        } else if self.stack.last().is_some_and(|(t, _)| *t == target) {
            self.stack.pop();
        }
        self.selected = None;
        self.hovered = None;
        self.map_drives_visible = false;
        self.stack.push((target, report));
    }
    fn cached(&self, target: &Target) -> Option<Arc<Report>> {
        self.recent
            .iter()
            .find(|(t, at, _)| t == target && at.elapsed() < Duration::from_secs(600))
            .map(|(_, _, r)| r.clone())
    }
    pub(super) fn shortcuts_stale(&self) -> bool {
        self.refreshed
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(600))
    }
    pub(super) fn scroll_handle(&self, normal: &ScrollHandle) -> ScrollHandle {
        if !self.projects && self.quick {
            self.quick_scroll.0.borrow().base_handle.clone()
        } else if !self.projects && self.tree.active {
            self.tree.scroll.0.borrow().base_handle.clone()
        } else {
            normal.clone()
        }
    }
    pub(super) fn cancel(&mut self) {
        self.tree.scanning = false;
        if let Some(p) = self.running.take() {
            p.stop.store(true, Ordering::Relaxed)
        }
    }
}
impl Drop for Storage {
    fn drop(&mut self) {
        self.cancel()
    }
}

const COLORS: [u32; 10] = [
    0x60a5fa, 0x34d399, 0xfbbf24, 0xa78bfa, 0xf87171, 0x38bdf8, 0x86efac, 0xf472b6, 0x818cf8,
    0xeab308,
];
const PAGE: usize = 16;
#[derive(Clone, Copy)]
struct Area {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

// Binary partition along the longer axis, preserving exact byte proportions.
fn partition(weights: &[u64], a: Area, out: &mut Vec<Area>) {
    if weights.len() <= 1 {
        if !weights.is_empty() {
            out.push(a)
        }
        return;
    }
    let sum = weights.iter().map(|&n| n as f64).sum::<f64>();
    let mut left = weights[0] as f64;
    let mut i = 1;
    while i < weights.len() - 1 && left < sum / 2. {
        left += weights[i] as f64;
        i += 1
    }
    let fraction = (left / sum) as f32;
    let (mut first, mut second) = (a, a);
    if a.w * 3. > a.h {
        first.w *= fraction;
        second.x += first.w;
        second.w -= first.w
    } else {
        first.h *= fraction;
        second.y += first.h;
        second.h -= first.h
    }
    partition(&weights[..i], first, out);
    partition(&weights[i..], second, out);
}

impl ZapRootView {
    pub(super) fn storage_workers(&self) -> usize {
        let settings = &self.app.settings;
        let impact =
            zap::parallelism::effective_impact(settings.impact, settings.auto_yield_on_battery);
        zap::parallelism::worker_count_for(settings.threads, impact).min(12)
    }
    pub(super) fn scan_status(
        &self,
        p: &Progress,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let files = p.files.load(Ordering::Relaxed);
        let folders = p.folders.load(Ordering::Relaxed);
        let size = self.size_label(p.bytes.load(Ordering::Relaxed));
        let elapsed = p.started.elapsed().as_secs_f64();
        let rate = (files as f64 / elapsed.max(0.1)) as u64;
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                svg()
                    .path("icons/folder.svg")
                    .size(px(34.))
                    .text_color(theme.success),
            )
            .child(
                div()
                    .text_size(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(size),
            )
            .child(div().text_size(px(14.)).child(format!(
                "{} {files}    ·    {} {folders}",
                self.tr("Files", "Файлов"),
                self.tr("Folders", "Папок")
            )))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.text_secondary)
                    .child(format!(
                        "{rate} {}    ·    {:02}:{:02}",
                        self.tr("files/s", "файлов/с"),
                        elapsed as u64 / 60,
                        elapsed as u64 % 60
                    )),
            )
            .child(
                Button::new("stop-storage", self.tr("Stop", "Остановить"))
                    .icon("icons/x.svg")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.storage.cancel();
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
    pub(super) fn show_tree_map(&mut self, report: Report, cx: &mut Context<Self>) {
        let Some(path) = report.path.clone() else {
            return;
        };
        self.storage.cancel();
        self.storage.tree.active = false;
        self.storage.error = None;
        self.storage.page = 0;
        self.sweep_scroll = Default::default();
        self.storage
            .show_report(Target::Folder(path), Arc::new(report), false);
        cx.notify();
    }
    pub(super) fn inspect_directory(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.analyze(Target::Folder(path), false, cx)
    }
    fn analyze(&mut self, target: Target, child: bool, cx: &mut Context<Self>) {
        self.analyze_with_refresh(target, child, false, cx)
    }
    fn analyze_with_refresh(
        &mut self,
        target: Target,
        child: bool,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        self.storage.quick = false;
        self.storage.tree.active = false;
        self.storage.cancel();
        self.storage.error = None;
        self.storage.page = 0;
        self.sweep_scroll = ScrollHandle::new();
        if !force {
            if let Some(report) = self.storage.cached(&target) {
                self.storage.show_report(target, report, child);
                cx.notify();
                return;
            }
            // Reuse an already-scanned Tree snapshot in memory (zero disk reads!).
            if let Target::Folder(ref path) = target {
                if let Some(report) = self
                    .storage
                    .tree
                    .data
                    .report_for_path(path, self.tr("Loose files", "Файлы в папке"))
                {
                    let report = Arc::new(report);
                    self.storage.show_report(target, report, child);
                    cx.notify();
                    return;
                }
            }
        }
        let progress = Arc::new(Progress::default());
        self.storage.running = Some(progress.clone());
        let workers = self.storage_workers();
        let worker = progress.clone();
        let scan_target = target.clone();
        let task = cx.background_executor().spawn(async move {
            storage_scan::run(workers, || storage_scan::scan(scan_target, &worker))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if !this
                    .storage
                    .running
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &progress))
                {
                    return;
                }
                this.storage.running = None;
                match result {
                    Ok(report) => {
                        let report = Arc::new(report);
                        this.storage.recent.retain(|(key, _, _)| *key != target);
                        this.storage.recent.push_front((
                            target.clone(),
                            Instant::now(),
                            report.clone(),
                        ));
                        this.storage.recent.truncate(32);
                        this.storage.show_report(target, report, child);
                    }
                    Err(e) => this.storage.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_cleanup(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let projects = self.storage.projects;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div().flex_none().px_6().py_2().child(
                    SegmentedControl::new(
                        "cleanup-view",
                        vec![
                            self.tr("Shortcuts", "Ярлыки").into(),
                            self.tr("Space map", "Карта").into(),
                            self.tr("Tree", "Дерево").into(),
                            self.tr("Build files", "Сборки").into(),
                        ],
                        if projects {
                            3
                        } else if self.storage.tree.active {
                            2
                        } else {
                            usize::from(!self.storage.quick)
                        },
                    )
                    .icons(vec![
                        "icons/shortcuts.svg",
                        "icons/treemap.svg",
                        "icons/tree.svg",
                        "icons/package.svg",
                    ])
                    .tabs()
                    .on_select(cx.listener(|this, idx, _, cx| {
                        this.storage.projects = *idx == 3;
                        this.storage.tree.active = *idx == 2;
                        this.storage.quick = *idx == 0;
                        if *idx == 0 && this.storage.shortcuts_stale() {
                            this.load_shortcuts(cx);
                        }
                        this.sweep_scroll = Default::default();
                        cx.notify();
                    })),
                ),
            )
            .child(if projects {
                self.render_sweep(theme, cx).into_any_element()
            } else if self.storage.tree.active {
                self.render_tree(theme, cx)
            } else if self.storage.quick {
                self.render_shortcuts(theme, cx)
            } else {
                self.render_storage(theme, cx)
            })
            .into_any_element()
    }

    pub(super) fn load_shortcuts(&mut self, cx: &mut Context<Self>) {
        if self.storage.loading {
            return;
        }
        self.storage.loading = true;
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async { (storage_scan::shortcuts(), super::storage_tree::drives()) });
        cx.spawn(async move |view, cx| {
            let (links, drives) = task.await;
            let _ = view.update(cx, |this, cx| {
                this.storage.refreshed = Some(Instant::now());
                this.storage.links = links;
                this.storage.tree.drives = drives;
                this.storage.loading = false;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_location(&self, path: PathBuf, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { storage_scan::open(&path).map(|_| path) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| match result {
                Ok(path) => cx.open_with_system(&path),
                Err(err) => {
                    this.action_error = Some(err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_shortcuts(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let toolbar = div().child(
            div()
                .flex_none()
                .flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("quick-select", self.tr("Choose folder", "Выбрать папку"))
                        .icon("icons/plus.svg")
                        .compact(true)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.pick_sweep_folder(super::root::FolderPurpose::Map, window, cx)
                        })),
                )
                .child(
                    Button::new("quick-all", self.tr("Browser caches", "Кэши браузеров"))
                        .icon("icons/globe.svg")
                        .compact(true)
                        .on_click(
                            cx.listener(|this, _, _, cx| this.analyze(Target::Browsers, false, cx)),
                        ),
                )
                .child(
                    Button::new("quick-refresh", self.tr("Refresh", "Обновить"))
                        .compact(true)
                        .icon("icons/refresh.svg")
                        .disabled(self.storage.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.load_shortcuts(cx))),
                ),
        );
        let palette = theme.clone();
        let rows = self.storage.links.len().div_ceil(2);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_6()
            .pt_3()
            .pb_3()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.tr("Quick access", "Быстрый доступ")),
                    )
                    .child(div().text_size(px(12.)).text_color(theme.text_muted).child(
                        if self.storage.loading {
                            self.tr("Updating…", "Обновление…")
                        } else {
                            self.tr(
                                "Click a folder to open it",
                                "Нажмите на папку, чтобы открыть",
                            )
                        },
                    )),
            )
            .child(toolbar)
            .child(
                div().flex_1().min_h_0().child(
                    gpui::uniform_list(
                        "quick-folders",
                        rows,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|row| this.shortcut_row(row, &palette, cx))
                                .collect()
                        }),
                    )
                    .track_scroll(self.storage.quick_scroll.clone())
                    .size_full(),
                ),
            )
            .into_any_element()
    }

    fn shortcut_row(&self, row: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let from = row * 2;
        let links = &self.storage.links[from..(from + 2).min(self.storage.links.len())];
        let mut pair = div().flex().flex_none().w_full().gap_3().pb_2().h(px(82.));
        for (col, link) in links.iter().enumerate() {
            let i = row * 2 + col;
            let path = link.path.clone();
            let scan = path.clone();
            let label = if link.label.is_empty() {
                match link.name.as_str() {
                    "%TEMP%" => self.tr("Temporary files", "Временные файлы").to_owned(),
                    "Windows Temp" => self.tr("System files", "Системные файлы").to_owned(),
                    "CrashDumps" => self.tr("Crash reports", "Отчёты о сбоях").to_owned(),
                    _ => link.path.display().to_string(),
                }
            } else {
                link.label.clone()
            };
            let hover = theme.bg_hover;
            pair = pair.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .rounded(px(14.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .pr_2()
                    .child(
                        div()
                            .id(("quick-open", i))
                            .flex_1()
                            .min_w_0()
                            .h(px(72.))
                            .rounded(px(13.))
                            .px_3()
                            .flex()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .tab_index(0)
                            .hover(move |el| el.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_location(path.clone(), cx)
                            }))
                            .child(
                                svg()
                                    .path(if link.name.contains(" · ") {
                                        "icons/globe.svg"
                                    } else if link.name == "Windows Temp" {
                                        "icons/windows.svg"
                                    } else if matches!(
                                        link.name.as_str(),
                                        "DirectX" | "NVIDIA" | "AMD"
                                    ) {
                                        "icons/gpu.svg"
                                    } else if link.name == "CrashDumps" {
                                        "icons/report.svg"
                                    } else {
                                        "icons/folder.svg"
                                    })
                                    .size(px(21.))
                                    .flex_none()
                                    .text_color(theme.success),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(link.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(theme.text_secondary)
                                            .child(label),
                                    ),
                            ),
                    )
                    .child(
                        Button::new(("quick-map", i), self.tr("Map", "Карта"))
                            .icon("icons/treemap.svg")
                            .compact(true)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.inspect_directory(scan.clone(), cx)
                            })),
                    ),
            );
        }
        if links.len() == 1 {
            pair = pair.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pr_2()
                    .border_1()
                    .border_color(gpui::transparent_black()),
            );
        }
        pair.into_any_element()
    }

    fn render_storage(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let pick = |id, label, target: Target| {
            Button::new(id, label).compact(true).on_click(
                cx.listener(move |this, _, _, cx| this.analyze(target.clone(), false, cx)),
            )
        };
        let mut body = div()
            .id("storage-view")
            .track_scroll(&self.sweep_scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(13.));
        let buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(pick("user-temp", "%TEMP%", Target::Temp).icon("icons/folder.svg"))
            .child(pick("windows-temp", "Windows Temp", Target::Windows).icon("icons/windows.svg"))
            .child(
                pick(
                    "browser-cache",
                    self.tr("Browser cache", "Кэш браузеров"),
                    Target::Browsers,
                )
                .icon("icons/globe.svg"),
            )
            .child(
                Button::new("map-folder", self.tr("Choose folder", "Выбрать папку"))
                    .compact(true)
                    .icon("icons/plus.svg")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.pick_sweep_folder(super::root::FolderPurpose::Map, window, cx)
                    })),
            );
        let mut layout = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().flex_none().px_6().py_2().child(buttons));
        if let Some(msg) = &self.storage.error {
            layout = layout.child(
                div()
                    .px_6()
                    .text_size(px(13.))
                    .text_color(theme.danger)
                    .child(msg.clone()),
            );
        }
        if let Some(p) = self
            .storage
            .running
            .as_ref()
            .filter(|_| !self.storage.tree.scanning)
        {
            body = body.child(self.scan_status(p, theme, cx));
        } else if self.storage.map_drives_visible || self.storage.stack.is_empty() {
            body = body.child(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.tr("Local drives", "Локальные диски")),
                    )
                    .when(!self.storage.stack.is_empty(), |el| {
                        el.child(
                            Button::new(
                                "map-return-last",
                                self.tr("Return to map", "Вернуться к карте"),
                            )
                            .icon("icons/arrow-left.svg")
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.storage.map_drives_visible = false;
                                cx.notify();
                            })),
                        )
                    }),
            );
            for (i, drive) in self.storage.tree.drives.iter().enumerate() {
                let path = drive.path.clone();
                let hover = theme.bg_hover;
                body =
                    body.child(
                        div()
                            .id(("map-drive", i))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_3()
                            .bg(theme.bg_surface)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .rounded(px(10.))
                            .p_4()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.analyze(Target::Folder(path.clone()), false, cx)
                            }))
                            .child(
                                svg()
                                    .path("icons/drive.svg")
                                    .size(px(19.))
                                    .text_color(theme.success),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(drive.path.display().to_string()),
                            )
                            .child(div().flex_1().mx_2().when_some(
                                drive.space,
                                |el, (free, total)| {
                                    let used =
                                        total.saturating_sub(free) as f32 / total.max(1) as f32;
                                    el.h(px(7.)).rounded_full().bg(theme.border_subtle).child(
                                        div().h_full().rounded_full().w(relative(used)).bg(
                                            if used > 0.9 {
                                                theme.danger
                                            } else {
                                                theme.success
                                            },
                                        ),
                                    )
                                },
                            ))
                            .when_some(drive.space, |el, (free, total)| {
                                el.child(format!(
                                    "{} {} {}",
                                    self.size_label(free),
                                    self.tr("free of", "свободно из"),
                                    self.size_label(total)
                                ))
                            })
                            .child(svg().path("icons/next.svg").size(px(14.))),
                    );
            }
            if self.storage.tree.drives.is_empty() {
                body = body.child(div().py_6().text_color(theme.text_secondary).child(self.tr(
                    "Choose a location above to see its largest folders.",
                    "Выберите диск или папку выше, чтобы увидеть, что занимает место.",
                )));
            }
        } else if let Some((target, report)) = self.storage.stack.last() {
            let name = report
                .path
                .as_ref()
                .map(|p| {
                    p.file_name()
                        .unwrap_or(p.as_os_str())
                        .to_string_lossy()
                        .into_owned()
                })
                .unwrap_or_else(|| self.tr("Browser cache", "Кэш браузеров").to_owned());
            let again = target.clone();
            let total = report.total;
            body = body
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new("map-drives-btn", self.tr("Drives", "Диски"))
                                .compact(true)
                                .icon("icons/drive.svg")
                                .variant(ButtonVariant::Ghost)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.storage.map_drives_visible = true;
                                    cx.notify();
                                })),
                        )
                        .when(self.storage.stack.len() > 1, |el| {
                            el.child(
                                Button::new("map-back", self.tr("Back", "Назад"))
                                    .compact(true)
                                    .icon("icons/arrow-left.svg")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.storage.stack.pop();
                                        this.storage.page = 0;
                                        this.storage.selected = None;
                                        this.storage.hovered = None;
                                        this.sweep_scroll = Default::default();
                                        this.storage.error = None;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child({
                            let mut crumbs = div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .overflow_hidden();
                            let depth = self.storage.stack.len();
                            for (idx, (_, rep)) in self.storage.stack.iter().enumerate() {
                                let is_last = idx + 1 == depth;
                                let label = rep
                                    .path
                                    .as_ref()
                                    .map(|p| {
                                        p.file_name()
                                            .unwrap_or(p.as_os_str())
                                            .to_string_lossy()
                                            .into_owned()
                                    })
                                    .unwrap_or_else(|| {
                                        self.tr("Browser cache", "Кэш браузеров").to_owned()
                                    });
                                if idx > 0 {
                                    crumbs = crumbs.child(
                                        svg()
                                            .path("icons/next.svg")
                                            .size(px(12.))
                                            .flex_none()
                                            .text_color(theme.text_muted),
                                    );
                                }
                                let hover = theme.bg_hover;
                                crumbs = crumbs.child(
                                    div()
                                        .id(("crumb", idx))
                                        .truncate()
                                        .px(px(5.))
                                        .py(px(2.))
                                        .rounded(px(5.))
                                        .text_color(if is_last {
                                            theme.text_primary
                                        } else {
                                            theme.text_secondary
                                        })
                                        .when(is_last, |el| el.font_weight(FontWeight::SEMIBOLD))
                                        .when(!is_last, |el| {
                                            el.cursor_pointer()
                                                .hover(move |s| s.bg(hover))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.storage.stack.truncate(idx + 1);
                                                    this.storage.page = 0;
                                                    this.storage.selected = None;
                                                    this.storage.hovered = None;
                                                    this.sweep_scroll = Default::default();
                                                    cx.notify();
                                                }))
                                        })
                                        .child(label),
                                );
                            }
                            if depth == 0 {
                                crumbs = crumbs.child(name);
                            }
                            crumbs
                        })
                        .when_some(report.path.clone(), |el, path| {
                            el.child(
                                Button::new("map-explorer", self.tr("Open", "Открыть"))
                                    .compact(true)
                                    .icon("icons/folder.svg")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_location(path.clone(), cx)
                                    })),
                            )
                        })
                        .child(
                            Button::new("map-refresh", self.tr("Refresh", "Обновить"))
                                .icon("icons/refresh.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let child = this.storage.stack.len() > 1;
                                    this.storage.recent.clear();
                                    this.analyze_with_refresh(again.clone(), child, true, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .text_size(px(23.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(self.size_label(total.bytes)),
                        )
                        .child(format!("{} {}", self.tr("Files", "Файлов"), total.files))
                        .when(total.skipped > 0, |el| {
                            el.child(div().text_color(theme.danger).child(format!(
                                "{} {}",
                                self.tr("Skipped", "Пропущено"),
                                total.skipped
                            )))
                        }),
                );
            if total.bytes > 0 {
                body = body.child(self.space_map(report, theme, cx));
            }
            if report.rows.is_empty() {
                body = body.child(div().py_4().child(self.tr(
                    "No matching files or folders found.",
                    "Подходящих файлов или папок нет.",
                )))
            }
            let active_tile = self.storage.hovered.or(self.storage.selected);
            for (i, row) in report
                .rows
                .iter()
                .enumerate()
                .skip(self.storage.page * PAGE)
                .take(PAGE)
            {
                let pct = 100. * row.stats.bytes as f64 / total.bytes.max(1) as f64;
                let hover = theme.bg_hover;
                let tile_color = if i < COLORS.len() {
                    COLORS[i]
                } else {
                    0x9097a2
                };
                let is_active = active_tile == Some(i);
                body = body.child(
                    div()
                        .id(("space-row", i))
                        .flex_none()
                        .flex()
                        .items_center()
                        .h(px(38.))
                        .gap_2()
                        .px_2()
                        .rounded(px(8.))
                        .border_1()
                        .border_color(if is_active {
                            gpui::Hsla::from(gpui::rgb(tile_color))
                        } else {
                            gpui::transparent_black()
                        })
                        .when(is_active, |el| el.bg(theme.bg_active))
                        .on_hover(cx.listener(move |this, &entering, _, cx| {
                            if entering {
                                this.storage.hovered = Some(i);
                            } else if this.storage.hovered == Some(i) {
                                this.storage.hovered = None;
                            }
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .path(if row.path.is_some() {
                                    "icons/folder.svg"
                                } else {
                                    "icons/file.svg"
                                })
                                .size(px(17.))
                                .flex_none()
                                .text_color(gpui::rgb(tile_color)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .when(is_active, |el| el.font_weight(FontWeight::SEMIBOLD))
                                .child(row.name.clone()),
                        )
                        .child(
                            div()
                                .w(px(72.))
                                .text_right()
                                .text_color(theme.text_muted)
                                .child(format!("{pct:.1}%")),
                        )
                        .child(
                            div()
                                .w(px(92.))
                                .text_right()
                                .font_weight(if is_active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .child(self.size_label(row.stats.bytes)),
                        )
                        .child(div().w(px(16.)).when(row.path.is_some(), |el| {
                            el.child(
                                svg()
                                    .path("icons/next.svg")
                                    .size(px(14.))
                                    .text_color(theme.text_muted),
                            )
                        }))
                        .when_some(row.path.clone(), |el, path| {
                            let explorer_path = path.clone();
                            el.child(
                                div()
                                    .id(("space-row-open", i))
                                    .size(px(26.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .hover(move |s| s.bg(hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_location(explorer_path.clone(), cx);
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/external.svg")
                                            .size(px(13.))
                                            .text_color(theme.text_muted),
                                    ),
                            )
                            .cursor_pointer()
                            .tab_index(0)
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.analyze(Target::Folder(path.clone()), true, cx)
                                },
                            ))
                        })
                        .when(row.path.is_none(), |el| {
                            el.cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.storage.selected = Some(i);
                                    cx.notify();
                                }))
                        }),
                );
            }
            if report.rows.len() > PAGE {
                let page = self.storage.page;
                let pages = report.rows.len().div_ceil(PAGE);
                body = body.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .child(
                            Button::new("space-prev", self.tr("Previous", "Назад"))
                                .icon("icons/arrow-left.svg")
                                .compact(true)
                                .disabled(page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.storage.page = this.storage.page.saturating_sub(1);
                                    this.sweep_scroll = Default::default();
                                    cx.notify();
                                })),
                        )
                        .child(format!("{} / {}", page + 1, pages))
                        .child(
                            Button::new("space-next", self.tr("Next", "Далее"))
                                .icon("icons/next.svg")
                                .compact(true)
                                .disabled(page + 1 >= pages)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.storage.page += 1;
                                    this.sweep_scroll = Default::default();
                                    cx.notify();
                                })),
                        ),
                )
            }
            if report.omitted > 0 {
                body = body.child(format!(
                    "{} {}",
                    self.tr("Smaller entries not shown:", "Мелких объектов вне списка:"),
                    report.omitted
                ))
            }
        }
        let footer_text = self
            .storage
            .stack
            .last()
            .filter(|_| !self.storage.map_drives_visible)
            .and_then(|(_, report)| {
                let idx = self.storage.hovered.or(self.storage.selected)?;
                let row = report.rows.get(idx)?;
                let pct = 100. * row.stats.bytes as f64 / report.total.bytes.max(1) as f64;
                Some(format!(
                    "{}  ·  {} ({pct:.1}%)  ·  {} {}",
                    row.name,
                    self.size_label(row.stats.bytes),
                    self.tr("Files", "Файлов"),
                    row.stats.files
                ))
            })
            .unwrap_or_else(|| {
                self.tr(
                    "Read only. Click a folder block to open it. Links are skipped.",
                    "Только просмотр. Нажмите на папку на карте, чтобы открыть её. Ссылки пропускаются.",
                )
                .to_owned()
            });
        layout
            .child(body)
            .child(
                div()
                    .flex_none()
                    .px_6()
                    .py_2()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .truncate()
                    .text_size(px(12.))
                    .text_color(theme.text_secondary)
                    .child(footer_text),
            )
            .into_any_element()
    }

    pub(super) fn render_treemap_canvas(
        &self,
        id_prefix: &'static str,
        report: &Report,
        height: f32,
        theme: &Theme,
        cx: &mut Context<Self>,
        on_activate: impl Fn(&mut Self, usize, &gpui::ClickEvent, &mut Context<Self>) + Clone + 'static,
    ) -> AnyElement {
        let mut weights: Vec<_> = report
            .rows
            .iter()
            .take(COLORS.len())
            .map(|row| row.stats.bytes)
            .take_while(|&n| n > 0)
            .collect();
        let shown = weights.len();
        let rest = report
            .total
            .bytes
            .saturating_sub(weights.iter().copied().fold(0u64, u64::saturating_add));
        if rest > 0 {
            weights.push(rest)
        }
        let mut areas = vec![];
        partition(
            &weights,
            Area {
                x: 0.,
                y: 0.,
                w: 1.,
                h: 1.,
            },
            &mut areas,
        );
        let active = self.storage.hovered.or(self.storage.selected);
        let total_bytes = report.total.bytes.max(1) as f64;
        let mut map = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(height))
            .rounded(px(14.))
            .bg(theme.bg_surface)
            .border_1()
            .border_color(theme.border_subtle)
            .p(px(4.))
            .overflow_hidden();
        let mut canvas = div().relative().size_full();
        for (i, a) in areas.into_iter().enumerate() {
            let row = report.rows.get(i).filter(|_| i < shown);
            let label = row
                .map(|r| r.name.clone())
                .unwrap_or_else(|| self.tr("Other", "Остальное").to_owned());
            let is_dir = row.is_some_and(|r| r.path.is_some() || !r.children.is_empty());
            let accent = gpui::Hsla::from(gpui::rgb(COLORS.get(i).copied().unwrap_or(0x9097a2)));
            let is_active = active == Some(i);
            let pct = 100. * weights[i] as f64 / total_bytes;
            let on_activate = on_activate.clone();

            let show_nested =
                a.w > 0.24 && a.h > 0.40 && row.is_some_and(|r| !r.children.is_empty());

            let fill = if is_active {
                accent.opacity(0.24)
            } else if show_nested {
                accent.opacity(0.08)
            } else {
                accent.opacity(0.14)
            };
            let border = if is_active {
                accent
            } else {
                accent.opacity(0.38)
            };

            let mut tile = div()
                .size_full()
                .bg(fill)
                .rounded(px(8.))
                .border_1()
                .border_color(border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .text_color(theme.text_primary);

            if show_nested {
                let children = &row.unwrap().children;
                let mut sub_weights: Vec<u64> = children
                    .iter()
                    .take(6)
                    .map(|c| c.stats.bytes)
                    .take_while(|&n| n > 0)
                    .collect();
                let sub_shown = sub_weights.len();
                let sub_sum: u64 = sub_weights.iter().copied().fold(0u64, u64::saturating_add);
                let sub_rest = weights[i].saturating_sub(sub_sum);
                if sub_rest > 0 {
                    sub_weights.push(sub_rest);
                }
                let mut sub_areas = Vec::new();
                partition(
                    &sub_weights,
                    Area {
                        x: 0.,
                        y: 0.,
                        w: 1.,
                        h: 1.,
                    },
                    &mut sub_areas,
                );
                let mut inner = div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden();
                for (j, sa) in sub_areas.into_iter().enumerate() {
                    let sub_row = children.get(j).filter(|_| j < sub_shown);
                    let sub_label = sub_row
                        .map(|r| r.name.clone())
                        .unwrap_or_else(|| self.tr("Other", "Остальное").to_owned());
                    let sub_is_dir = sub_row.is_some_and(|r| r.path.is_some());
                    let shade = if j % 2 == 0 { 0.16 } else { 0.10 };
                    inner = inner.child(
                        div()
                            .absolute()
                            .left(relative(sa.x))
                            .top(relative(sa.y))
                            .w(relative(sa.w))
                            .h(relative(sa.h))
                            .p(px(2.))
                            .child(
                                div()
                                    .size_full()
                                    .rounded(px(6.))
                                    .bg(accent.opacity(shade))
                                    .border_1()
                                    .border_color(accent.opacity(0.28))
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .justify_center()
                                    .px(px(8.))
                                    .when(sa.w * a.w > 0.15 && sa.h * a.h > 0.18, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(5.))
                                                .min_w_0()
                                                .child(
                                                    svg()
                                                        .path(if sub_is_dir {
                                                            "icons/folder.svg"
                                                        } else {
                                                            "icons/file.svg"
                                                        })
                                                        .size(px(12.))
                                                        .flex_none()
                                                        .text_color(accent),
                                                )
                                                .child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(12.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(theme.text_primary)
                                                        .child(sub_label),
                                                ),
                                        )
                                    })
                                    .when(sa.w * a.w > 0.16 && sa.h * a.h > 0.28, |el| {
                                        el.child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_size(px(11.))
                                                .text_color(theme.text_secondary)
                                                .child(self.size_label(sub_weights[j])),
                                        )
                                    }),
                            ),
                    );
                }
                tile = tile
                    .p(px(4.))
                    .gap(px(3.))
                    .child(
                        div()
                            .flex_none()
                            .px(px(4.))
                            .py(px(1.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .child(
                                        svg()
                                            .path("icons/folder.svg")
                                            .size(px(13.))
                                            .flex_none()
                                            .text_color(accent),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(12.))
                                            .text_color(theme.text_primary)
                                            .child(label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme.text_secondary)
                                    .child(format!("{} · {pct:.1}%", self.size_label(weights[i]))),
                            ),
                    )
                    .child(inner);
            } else {
                let show_text = a.w > 0.16 && a.h > 0.20;
                tile = tile
                    .justify_center()
                    .gap(px(2.))
                    .when(show_text, |el| {
                        el.child(
                            div()
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .min_w_0()
                                .child(
                                    svg()
                                        .path(if is_dir {
                                            "icons/folder.svg"
                                        } else {
                                            "icons/file.svg"
                                        })
                                        .size(px(13.))
                                        .flex_none()
                                        .text_color(accent),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(12.))
                                        .text_color(theme.text_primary)
                                        .child(label),
                                ),
                        )
                    })
                    .when(show_text && a.h > 0.30, |el| {
                        el.child(
                            div()
                                .px(px(8.))
                                .whitespace_nowrap()
                                .text_size(px(11.))
                                .text_color(theme.text_secondary)
                                .child(format!("{} · {pct:.1}%", self.size_label(weights[i]))),
                        )
                    })
                    .when(!show_text && a.w > 0.06 && a.h > 0.16, |el| {
                        el.items_center().child(
                            svg()
                                .path(if is_dir {
                                    "icons/folder.svg"
                                } else {
                                    "icons/file.svg"
                                })
                                .size(px(13.))
                                .text_color(accent),
                        )
                    });
            }

            canvas = canvas.child(
                div()
                    .id((id_prefix, i))
                    .absolute()
                    .left(relative(a.x))
                    .top(relative(a.y))
                    .w(relative(a.w))
                    .h(relative(a.h))
                    .p(px(2.5))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, &entering, _, cx| {
                        if entering {
                            this.storage.hovered = Some(i);
                        } else if this.storage.hovered == Some(i) {
                            this.storage.hovered = None;
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                        on_activate(this, i, ev, cx);
                    }))
                    .child(tile),
            );
        }
        map = map.child(canvas);
        map.into_any_element()
    }

    fn space_map(&self, report: &Report, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let paths: Vec<Option<PathBuf>> = report.rows.iter().map(|r| r.path.clone()).collect();
        self.render_treemap_canvas(
            "map-tile",
            report,
            215.,
            theme,
            cx,
            move |this, idx, _ev, cx| {
                if let Some(Some(path)) = paths.get(idx) {
                    this.analyze(Target::Folder(path.clone()), true, cx);
                } else {
                    this.storage.selected = Some(idx);
                    cx.notify();
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn map_cache_expires_and_never_substitutes_a_different_root() {
        let mut state = Storage::default();
        let entry = Arc::new(Report::default());
        state
            .recent
            .push_front((Target::Temp, Instant::now(), entry.clone()));
        assert!(Arc::ptr_eq(&entry, &state.cached(&Target::Temp).unwrap()));
        assert!(state.cached(&Target::Windows).is_none());
        state.recent[0].1 -= Duration::from_secs(601);
        assert!(state.cached(&Target::Temp).is_none());
    }
    #[test]
    fn map_preserves_sizes() {
        let mut areas = Vec::new();
        partition(
            &[60, 25, 10, 5],
            Area {
                x: 0.,
                y: 0.,
                w: 1.,
                h: 1.,
            },
            &mut areas,
        );
        assert_eq!(areas.len(), 4);
        for (a, fraction) in areas.iter().zip([0.60, 0.25, 0.10, 0.05]) {
            assert!((a.w * a.h - fraction).abs() < 0.0001);
            assert!(a.x >= 0. && a.y >= 0. && a.x + a.w <= 1.001 && a.y + a.h <= 1.001);
        }
    }
}
