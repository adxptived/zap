//! Read-only disk tree. Keep one name per directory, never one path per file.
use super::{
    root::{FolderPurpose, ZapRootView},
    storage_scan::{self, open, Progress, Totals as Stats},
};
use crate::gpui_ui::{
    components::{Button, ButtonVariant},
    theme::Theme,
};
use gpui::{div, prelude::*, px, relative, svg, uniform_list, AnyElement, Context, FontWeight};
use std::{
    cmp::Reverse,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
};
use zap::winapi::DirHandle;

#[link(name = "kernel32")]
extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetDiskFreeSpaceExW(
        root: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
}
pub(super) struct Drive {
    pub(super) path: PathBuf,
    pub(super) space: Option<(u64, u64)>,
}
pub(super) fn drives() -> Vec<Drive> {
    // SAFETY: no arguments. Only probe mounted fixed disks, not remote shares.
    let mask = unsafe { GetLogicalDrives() };
    let mut drives = Vec::new();
    for i in 0..26 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let name = format!("{}:\\", char::from(b'A' + i));
        let wide: Vec<_> = name.encode_utf16().chain([0]).collect();
        // SAFETY: wide holds a NUL-terminated drive root for both calls.
        if unsafe { GetDriveTypeW(wide.as_ptr()) } != 3 {
            continue;
        }
        let (mut available, mut total) = (0, 0);
        // SAFETY: both output pointers are live u64 values; free is optional.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut available,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        drives.push(Drive {
            path: name.into(),
            space: (ok != 0).then_some((available, total)),
        });
    }
    drives
}

// Lock-free subtree built per worker thread, then flattened into Inventory
// once after the scan finishes (zero Mutex contention across 600k+ folders).
struct SubTree {
    name: OsString,
    stats: Stats,
    direct: Stats,
    children: Vec<SubTree>,
}

fn visit(dir: &DirHandle, depth: usize, p: &Progress) -> SubTree {
    let mut children = Vec::new();
    let direct = if depth >= 96 {
        Stats {
            skipped: 1,
            ..Default::default()
        }
    } else {
        storage_scan::list(
            dir,
            p,
            depth,
            |_, _| {},
            |sub| visit(sub, depth + 1, p),
            |name, child| {
                let mut sub = child.unwrap_or_else(|| SubTree {
                    name: OsString::new(),
                    stats: Stats {
                        skipped: 1,
                        ..Default::default()
                    },
                    direct: Stats::default(),
                    children: Vec::new(),
                });
                sub.name = OsString::from_wide(name);
                children.push(sub);
            },
        )
        .unwrap_or(Stats {
            skipped: 1,
            ..Default::default()
        })
    };
    let mut stats = direct;
    for child in &children {
        stats.merge(child.stats);
    }
    SubTree {
        name: OsString::new(),
        stats,
        direct,
        children,
    }
}

#[derive(Default)]
struct Node {
    name: OsString,
    parent: usize,
    children: Vec<usize>,
    stats: Stats,
    expanded: bool,
    files_only: bool,
}

#[derive(Default)]
pub(super) struct Inventory {
    nodes: Vec<Node>,
    visible: Vec<(usize, usize)>,
    selected: usize,
}

impl Inventory {
    fn flatten(&mut self, parent: usize, mut sub: SubTree, expand: bool) -> usize {
        let id = self.insert(parent, sub.name);
        self.nodes[id].stats = sub.stats;
        self.nodes[id].expanded = expand;
        if sub.direct.files > 0 && !sub.children.is_empty() {
            let group = self.insert(id, OsString::new());
            self.nodes[group].files_only = true;
            self.nodes[group].stats = Stats {
                skipped: 0,
                ..sub.direct
            };
        }
        sub.children
            .sort_unstable_by_key(|c| Reverse(c.stats.bytes));
        for child in sub.children {
            self.flatten(id, child, false);
        }
        if self.nodes[id].children.len() > 1 {
            self.sort(id);
        }
        id
    }

    fn scan(paths: Vec<PathBuf>, p: &Progress) -> Self {
        use rayon::prelude::*;
        let mut data = Self::default();
        data.nodes.push(Node {
            expanded: true,
            ..Default::default()
        });
        if p.stop.load(Ordering::Relaxed) {
            data.rebuild();
            return data;
        }
        let roots: Vec<(PathBuf, Option<SubTree>)> = if paths.len() > 1 {
            paths
                .into_par_iter()
                .map(|path| {
                    let sub = (!p.stop.load(Ordering::Relaxed))
                        .then(|| open(&path).ok().map(|dir| visit(&dir, 0, p)))
                        .flatten();
                    (path, sub)
                })
                .collect()
        } else {
            paths
                .into_iter()
                .map(|path| {
                    let sub = (!p.stop.load(Ordering::Relaxed))
                        .then(|| open(&path).ok().map(|dir| visit(&dir, 0, p)))
                        .flatten();
                    (path, sub)
                })
                .collect()
        };
        for (path, sub) in roots {
            let id = match sub {
                Some(mut tree) => {
                    tree.name = path.into_os_string();
                    data.flatten(0, tree, true)
                }
                None => {
                    let id = data.insert(0, path.into_os_string());
                    data.nodes[id].stats.skipped = 1;
                    data.nodes[id].expanded = true;
                    id
                }
            };
            let stats = data.nodes[id].stats;
            data.nodes[0].stats.merge(stats);
        }
        if data.nodes[0].children.len() > 1 {
            data.sort(0);
        }
        data.rebuild();
        data
    }
    fn insert(&mut self, parent: usize, name: OsString) -> usize {
        let id = self.nodes.len();
        self.nodes.push(Node {
            name,
            parent,
            ..Default::default()
        });
        self.nodes[parent].children.push(id);
        id
    }
    fn sort(&mut self, id: usize) {
        let mut children = std::mem::take(&mut self.nodes[id].children);
        children.sort_unstable_by_key(|&n| Reverse(self.nodes[n].stats.bytes));
        self.nodes[id].children = children;
    }
    fn append(nodes: &[Node], id: usize, depth: usize, out: &mut Vec<(usize, usize)>) {
        out.push((id, depth));
        if nodes[id].expanded {
            for &child in &nodes[id].children {
                Self::append(nodes, child, depth + 1, out);
            }
        }
    }
    fn rebuild(&mut self) {
        self.visible.clear();
        Self::append(&self.nodes, 0, 0, &mut self.visible);
    }
    // Only visit descendants of the changed row. Keep expansion state for
    // hidden descendants, so reopening a branch restores the previous view.
    fn toggle_row(&mut self, index: usize) {
        let Some(&(id, depth)) = self.visible.get(index) else {
            return;
        };
        self.selected = id;
        if self.nodes[id].children.is_empty() {
            return;
        }
        let start = index + 1;
        self.nodes[id].expanded ^= true;
        if self.nodes[id].expanded {
            let mut added = Vec::with_capacity(self.nodes[id].children.len());
            for &child in &self.nodes[id].children {
                Self::append(&self.nodes, child, depth + 1, &mut added);
            }
            self.visible.splice(start..start, added);
        } else {
            let n = self.visible[start..]
                .iter()
                .take_while(|(_, d)| *d > depth)
                .count();
            self.visible.drain(start..start + n);
        }
    }
    pub(super) fn report_for_path(
        &self,
        target: &std::path::Path,
        files_label: &str,
    ) -> Option<storage_scan::Report> {
        if self.nodes.is_empty() {
            return None;
        }
        for &root_id in &self.nodes[0].children {
            let root_path = std::path::Path::new(&self.nodes[root_id].name);
            let Ok(rel) = target.strip_prefix(root_path) else {
                continue;
            };
            let mut cur = root_id;
            let mut matched = true;
            for comp in rel.components() {
                let std::path::Component::Normal(part) = comp else {
                    matched = false;
                    break;
                };
                if let Some(&next) = self.nodes[cur].children.iter().find(|&&cid| {
                    !self.nodes[cid].files_only && self.nodes[cid].name.eq_ignore_ascii_case(part)
                }) {
                    cur = next;
                } else {
                    matched = false;
                    break;
                }
            }
            if matched && !self.nodes[cur].children.is_empty() {
                let node = &self.nodes[cur];
                let rows = node
                    .children
                    .iter()
                    .take(storage_scan::LIMIT)
                    .map(|&id| {
                        let child = &self.nodes[id];
                        let child_path = (!child.files_only).then(|| target.join(&child.name));
                        let grandchildren = child
                            .children
                            .iter()
                            .take(16)
                            .map(|&gid| {
                                let g = &self.nodes[gid];
                                storage_scan::Entry {
                                    name: if g.files_only {
                                        files_label.to_owned()
                                    } else {
                                        g.name.to_string_lossy().into_owned()
                                    },
                                    path: (!g.files_only)
                                        .then(|| child_path.as_ref().map(|p| p.join(&g.name)))
                                        .flatten(),
                                    stats: g.stats,
                                    children: Vec::new(),
                                }
                            })
                            .collect();
                        storage_scan::Entry {
                            name: if child.files_only {
                                files_label.to_owned()
                            } else {
                                child.name.to_string_lossy().into_owned()
                            },
                            path: child_path,
                            stats: child.stats,
                            children: grandchildren,
                        }
                    })
                    .collect();
                return Some(storage_scan::Report {
                    path: Some(target.to_path_buf()),
                    rows,
                    total: node.stats,
                    omitted: node.children.len().saturating_sub(storage_scan::LIMIT),
                });
            }
        }
        None
    }

    fn selected_map(&self, files_label: &str) -> Option<storage_scan::Report> {
        let path = self.path()?;
        let node = &self.nodes[self.selected];
        if node.files_only || node.children.is_empty() {
            return None;
        }
        let rows = node
            .children
            .iter()
            .take(storage_scan::LIMIT)
            .map(|&id| {
                let child = &self.nodes[id];
                let child_path = (!child.files_only).then(|| path.join(&child.name));
                let grandchildren = child
                    .children
                    .iter()
                    .take(16)
                    .map(|&gid| {
                        let g = &self.nodes[gid];
                        storage_scan::Entry {
                            name: if g.files_only {
                                files_label.to_owned()
                            } else {
                                g.name.to_string_lossy().into_owned()
                            },
                            path: (!g.files_only)
                                .then(|| child_path.as_ref().map(|p| p.join(&g.name)))
                                .flatten(),
                            stats: g.stats,
                            children: Vec::new(),
                        }
                    })
                    .collect();
                storage_scan::Entry {
                    name: if child.files_only {
                        files_label.to_owned()
                    } else {
                        child.name.to_string_lossy().into_owned()
                    },
                    path: child_path,
                    stats: child.stats,
                    children: grandchildren,
                }
            })
            .collect();
        Some(storage_scan::Report {
            path: Some(path),
            rows,
            total: node.stats,
            omitted: node.children.len().saturating_sub(storage_scan::LIMIT),
        })
    }
    fn select_child_by_index(&mut self, child_pos: usize) {
        let parent = self.selected;
        if let Some(&child_id) = self
            .nodes
            .get(parent)
            .and_then(|n| n.children.get(child_pos))
        {
            if !self.nodes[parent].expanded {
                self.nodes[parent].expanded = true;
                self.rebuild();
            }
            self.selected = child_id;
            if !self.nodes[child_id].children.is_empty() && !self.nodes[child_id].expanded {
                self.nodes[child_id].expanded = true;
                self.rebuild();
            }
        }
    }
    fn selected_node_map(&self, files_label: &str) -> Option<(usize, storage_scan::Report)> {
        let id =
            if self.selected < self.nodes.len() && !self.nodes[self.selected].children.is_empty() {
                self.selected
            } else if !self.nodes.is_empty() && !self.nodes[0].children.is_empty() {
                0
            } else {
                return None;
            };
        let node = &self.nodes[id];
        let rows = node
            .children
            .iter()
            .take(16)
            .map(|&cid| {
                let child = &self.nodes[cid];
                let grandchildren = child
                    .children
                    .iter()
                    .take(12)
                    .map(|&gid| {
                        let g = &self.nodes[gid];
                        storage_scan::Entry {
                            name: if g.files_only {
                                files_label.to_owned()
                            } else {
                                g.name.to_string_lossy().into_owned()
                            },
                            path: None,
                            stats: g.stats,
                            children: Vec::new(),
                        }
                    })
                    .collect();
                storage_scan::Entry {
                    name: if child.files_only {
                        files_label.to_owned()
                    } else {
                        child.name.to_string_lossy().into_owned()
                    },
                    path: None,
                    stats: child.stats,
                    children: grandchildren,
                }
            })
            .collect();
        Some((
            id,
            storage_scan::Report {
                path: None,
                rows,
                total: node.stats,
                omitted: node.children.len().saturating_sub(16),
            },
        ))
    }
    fn roots(&self) -> Vec<PathBuf> {
        self.nodes
            .iter()
            .take(1)
            .flat_map(|n| n.children.iter())
            .map(|&i| PathBuf::from(&self.nodes[i].name))
            .collect()
    }
    #[cfg(test)]
    fn toggle(&mut self, id: usize) {
        let row = self.visible.iter().position(|&(i, _)| i == id).unwrap();
        self.toggle_row(row);
    }
    fn path(&self) -> Option<PathBuf> {
        let mut id = self.selected;
        let mut parts = Vec::new();
        while id != 0 {
            let node = &self.nodes[id];
            if !node.files_only {
                parts.push(&node.name)
            }
            id = node.parent;
        }
        (!parts.is_empty()).then(|| parts.into_iter().rev().collect())
    }
}

#[derive(Default)]
pub(super) struct Tree {
    pub active: bool,
    pub scanning: bool,
    pub drives: Vec<Drive>,
    pub(super) data: Inventory,
    pub(super) scroll: gpui::UniformListScrollHandle,
    drives_visible: bool,
}

fn cell(text: String, width: f32) -> gpui::Div {
    div()
        .flex_none()
        .w(px(width))
        .text_right()
        .truncate()
        .child(text)
}

impl ZapRootView {
    pub(super) fn scan_tree(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        self.storage.cancel();
        self.storage.tree.drives_visible = false;
        self.storage.tree.scanning = true;
        let progress = Arc::new(Progress::default());
        self.storage.running = Some(progress.clone());
        let workers = self.storage_workers();
        let worker = progress.clone();
        let task = cx
            .background_executor()
            .spawn(async move { storage_scan::run(workers, || Inventory::scan(paths, &worker)) });
        cx.spawn(async move |view, cx| {
            let data = task.await;
            let mut retired = data;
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
                this.storage.tree.scanning = false;
                std::mem::swap(&mut this.storage.tree.data, &mut retired);
                this.storage.tree.scroll = Default::default();
                cx.notify();
            });
            // Releasing a large inventory can take many frames on the UI thread.
            cx.background_executor()
                .spawn(async move { drop(retired) })
                .detach();
        })
        .detach();
        cx.notify();
    }

    fn tree_row(&self, index: usize, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let data = &self.storage.tree.data;
        let (id, depth) = data.visible[index];
        let node = &data.nodes[id];
        let name = if id == 0 {
            self.tr("Total", "Всего").into()
        } else if depth == 1 {
            let path = std::path::Path::new(&node.name);
            if let Some((free, total)) = self
                .storage
                .tree
                .drives
                .iter()
                .find(|d| d.path == path)
                .and_then(|d| d.space)
            {
                format!(
                    "{}  {} / {}",
                    path.display(),
                    self.size_label(free),
                    self.size_label(total)
                )
            } else {
                path.file_name()
                    .unwrap_or(&node.name)
                    .to_string_lossy()
                    .into_owned()
            }
        } else if node.files_only {
            self.tr("Loose files", "Файлы в папке").into()
        } else {
            node.name.to_string_lossy().into_owned()
        };
        let pct = node.stats.bytes as f64 / data.nodes[0].stats.bytes.max(1) as f64;
        let share = node.stats.bytes as f32 / data.nodes[node.parent].stats.bytes.max(1) as f32;
        let hover = theme.bg_hover;
        let color =
            gpui::rgb([0xa6adbc, 0x8bb6e9, 0x6cc9ad, 0xe4ba72, 0xb097e2, 0xe18f82][depth % 6]);
        let selected = data.selected == id;
        div()
            .id(("tree-node", id))
            .h(px(35.))
            .w_full()
            .px_2()
            .flex()
            .items_center()
            .rounded(px(6.))
            .text_size(px(12.5))
            .when(selected, |el| el.bg(theme.bg_active))
            .when(!selected, |el| el.hover(move |s| s.bg(hover)))
            .cursor_pointer()
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                if ev.click_count() >= 2 {
                    this.storage.tree.data.toggle_row(index);
                } else {
                    this.storage.tree.data.selected = id;
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl(px(depth.min(7) as f32 * 10.))
                    .child(
                        div()
                            .id(("tree-chevron", id))
                            .w(px(20.))
                            .h(px(24.))
                            .rounded(px(4.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!node.children.is_empty(), |el| {
                                el.hover(move |s| s.bg(hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.storage.tree.data.toggle_row(index);
                                        cx.notify();
                                    }))
                                    .child(
                                        svg()
                                            .path(if node.expanded {
                                                "icons/chevron-down.svg"
                                            } else {
                                                "icons/next.svg"
                                            })
                                            .size(px(13.))
                                            .text_color(theme.text_secondary),
                                    )
                            }),
                    )
                    .child(
                        svg()
                            .path(if node.files_only {
                                "icons/files.svg"
                            } else {
                                "icons/folder.svg"
                            })
                            .size(px(15.))
                            .flex_none()
                            .text_color(color),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .when(depth < 2, |el| el.font_weight(FontWeight::SEMIBOLD))
                            .child(name),
                    )
                    .when(node.stats.skipped > 0, |el| {
                        el.child(
                            svg()
                                .path("icons/alert-triangle.svg")
                                .size(px(13.))
                                .flex_none()
                                .text_color(theme.danger),
                        )
                    }),
            )
            .child(
                div()
                    .w(px(55.))
                    .h(px(7.))
                    .flex_none()
                    .rounded_full()
                    .bg(theme.border_subtle)
                    .child(div().w(relative(share)).h_full().rounded_full().bg(color)),
            )
            .child(cell(format!("{:.2}%", 100. * pct), 62.))
            .child(cell(self.size_label(node.stats.allocated), 83.))
            .child(cell(self.size_label(node.stats.bytes), 83.))
            .child(cell(node.stats.files.to_string(), 68.))
            .into_any_element()
    }

    pub(super) fn render_tree(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let tree = &self.storage.tree;
        let data = &tree.data;
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_4()
            .py_2()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("tree-pc", self.tr("This PC", "Этот компьютер"))
                            .icon("icons/monitor.svg")
                            .compact(true)
                            .disabled(tree.drives.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let paths = this
                                    .storage
                                    .tree
                                    .drives
                                    .iter()
                                    .map(|d| d.path.clone())
                                    .collect();
                                this.scan_tree(paths, cx)
                            })),
                    )
                    .child(
                        Button::new("tree-temp", "%TEMP%")
                            .icon("icons/folder.svg")
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(path) = std::env::var_os("TEMP") {
                                    this.scan_tree(vec![path.into()], cx)
                                }
                            })),
                    )
                    .child(
                        Button::new("tree-select", self.tr("Choose folder", "Выбрать папку"))
                            .icon("icons/plus.svg")
                            .compact(true)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_sweep_folder(FolderPurpose::Tree, window, cx)
                            })),
                    ),
            )
            .text_size(px(13.));
        if let Some(p) = self.storage.running.as_ref().filter(|_| tree.scanning) {
            return body
                .child(self.scan_status(p, theme, cx))
                .into_any_element();
        }
        if data.nodes.is_empty() || tree.drives_visible {
            body = body.child(
                div()
                    .mt_4()
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.tr("Local drives", "Локальные диски")),
            );
            if !data.nodes.is_empty() {
                body = body.child(
                    div().flex_none().flex().child(
                        Button::new(
                            "tree-last",
                            self.tr("Return to results", "Вернуться к результатам"),
                        )
                        .icon("icons/arrow-left.svg")
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.storage.tree.drives_visible = false;
                            cx.notify();
                        })),
                    ),
                );
            }
            let mut list = div()
                .id("tree-drives")
                .overflow_y_scroll()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap_2();
            for (i, drive) in tree.drives.iter().enumerate() {
                let path = drive.path.clone();
                let hover = theme.bg_hover;
                list =
                    list.child(
                        div()
                            .id(("drive", i))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_3()
                            .bg(theme.bg_surface)
                            .rounded(px(10.))
                            .p_4()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.scan_tree(vec![path.clone()], cx)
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
            return body
                .child(list)
                .child(div().text_color(theme.text_muted).child(self.tr(
                    "Select a drive or a folder to start a read-only scan.",
                    "Выберите диск или папку для просмотра. Файлы не изменятся.",
                )))
                .into_any_element();
        }
        let selected = data.path();
        let palette = theme.clone();
        let skipped = data.nodes[0].stats.skipped;
        body.child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("tree-drives-back", self.tr("Drives", "Диски"))
                        .compact(true)
                        .icon("icons/arrow-left.svg")
                        .variant(ButtonVariant::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.storage.tree.drives_visible = true;
                            cx.notify();
                        })),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.text_secondary)
                        .child(
                            selected
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_default(),
                        ),
                )
                .child(
                    Button::new("tree-update", self.tr("Refresh", "Обновить"))
                        .compact(true)
                        .icon("icons/refresh.svg")
                        .variant(ButtonVariant::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scan_tree(this.storage.tree.data.roots(), cx);
                        })),
                )
                .when(
                    data.selected != 0 && !data.nodes[data.selected].children.is_empty(),
                    |el| {
                        el.child(
                            Button::new("tree-map", self.tr("Map", "Карта"))
                                .compact(true)
                                .icon("icons/treemap.svg")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(report) = this
                                        .storage
                                        .tree
                                        .data
                                        .selected_map(this.tr("Loose files", "Файлы в папке"))
                                    {
                                        this.show_tree_map(report, cx);
                                    }
                                })),
                        )
                    },
                )
                .when_some(selected, |el, path| {
                    el.child(
                        Button::new("tree-open", self.tr("Open", "Открыть"))
                            .compact(true)
                            .icon("icons/folder.svg")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_location(path.clone(), cx)
                            })),
                    )
                }),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(30.))
                .px_2()
                .text_size(px(12.))
                .text_color(theme.text_muted)
                .rounded(px(7.))
                .bg(theme.bg_surface)
                .child(div().flex_1().child(self.tr("Folder", "Папка")))
                .child(cell(self.tr("Parent", "В папке").into(), 55.))
                .child(cell(self.tr("Share", "Доля").into(), 62.))
                .child(cell(self.tr("On disk", "На диске").into(), 83.))
                .child(cell(self.tr("Size", "Размер").into(), 83.))
                .child(cell(self.tr("Files", "Файлов").into(), 68.)),
        )
        .child(
            div().flex_1().min_h(px(140.)).child(
                uniform_list(
                    "space-tree",
                    data.visible.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| this.tree_row(index, &palette, cx))
                            .collect()
                    }),
                )
                .track_scroll(tree.scroll.clone())
                .size_full(),
            ),
        )
        .when_some(
            data.selected_node_map(self.tr("Loose files", "Файлы в папке"))
                .filter(|(_, rep)| rep.total.bytes > 0 && !rep.rows.is_empty()),
            |el, (owner_id, rep)| el.child(self.tree_minimap(owner_id, &rep, theme, cx)),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.))
                .text_color(theme.text_muted)
                .child(format!(
                    "{}  ·  {} {}",
                    self.tr(
                        "Bar: share of parent. %: share of total.",
                        "Полоса — доля в папке, процент — от общего размера"
                    ),
                    self.tr("Skipped", "Пропущено"),
                    skipped
                )),
        )
        .into_any_element()
    }

    fn tree_minimap(
        &self,
        owner_id: usize,
        report: &storage_scan::Report,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.render_treemap_canvas(
            "tree-tile",
            report,
            138.,
            theme,
            cx,
            move |this, idx, _ev, cx| {
                this.storage.tree.data.selected = owner_id;
                this.storage.tree.data.select_child_by_index(idx);
                cx.notify();
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn tree_counts_direct_files_once_and_expands_from_memory() {
        let path = std::env::temp_dir().join(format!(
            "zap-tree-ui-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&path).unwrap();
        let nested = path.join("Папка").join("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("sample"), vec![17u8; 16384]).unwrap();
        fs::write(path.join("other"), b"abc").unwrap();
        fs::create_dir(path.join("empty")).unwrap();
        let progress = Progress::default();
        let mut tree = storage_scan::run(4, || Inventory::scan(vec![path.clone()], &progress));
        let serial = storage_scan::run(1, || {
            Inventory::scan(vec![path.clone()], &Progress::default())
        });
        assert_eq!(tree.nodes[0].stats, serial.nodes[0].stats);
        fs::remove_dir_all(&path).unwrap();
        let root = tree.nodes[0].stats;
        assert_eq!((root.files, root.bytes, root.skipped), (2, 16387, 0));
        assert_eq!(
            tree.nodes[tree.nodes[0].children[0]].stats.allocated,
            root.allocated
        );
        let branch = tree.nodes[tree.nodes[0].children[0]].children[0];
        assert_eq!(tree.nodes[branch].name, "Папка");
        assert_eq!(tree.visible.len(), 5);
        tree.toggle(branch);
        let report = tree.selected_map("Files").unwrap();
        assert_eq!(report.rows[0].name, "nested");
        assert_eq!(report.total.bytes, 16384);
        assert_eq!(tree.visible.len(), 6);
        tree.toggle(tree.nodes[branch].children[0]);
        assert_eq!(tree.path(), Some(nested));
        tree.toggle(branch);
        assert_eq!(tree.visible.len(), 5);
        tree.toggle(branch);
        assert_eq!(tree.visible.len(), 6);
        tree.toggle(0);
        assert_eq!(tree.visible.len(), 1);
        tree.toggle(0);
        let restored = tree.visible.clone();
        tree.rebuild();
        assert_eq!(tree.visible, restored);
        assert_eq!(tree.roots(), [path]);
        assert_eq!(progress.files.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn missing_roots_are_reported_and_cancelled_scans_do_no_work() {
        let p = Progress::default();
        let t = Inventory::scan(vec![PathBuf::from("relative")], &p);
        assert_eq!(t.nodes[0].stats.skipped, 1);
        p.stop.store(true, Ordering::Relaxed);
        let t = Inventory::scan(vec![std::env::temp_dir()], &p);
        assert_eq!(t.nodes.len(), 1);
        assert_eq!(p.files.load(Ordering::Relaxed), 0);
    }
}
