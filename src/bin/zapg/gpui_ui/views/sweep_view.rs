use gpui::{div, prelude::*, px, svg, Context, FontWeight};
use zap::settings::Language;

use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n;

fn age_label(days: u64, lang: Language) -> String {
    if lang == Language::Russian {
        format!("{days} дн.")
    } else {
        format!("{days}d")
    }
}

impl ZapRootView {
    pub fn render_sweep(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.app.lang;
        let busy = self.app.sweep_busy;
        let root_display = self.app.sweep_root.display().to_string();

        let (selected_count, selected_bytes) = self
            .app
            .sweep_report
            .as_ref()
            .map(|report| {
                report
                    .candidates
                    .iter()
                    .filter(|c| self.app.sweep_selected.contains(&c.path))
                    .fold((0usize, 0u64), |(cnt, bytes), c| {
                        (cnt + 1, bytes.saturating_add(c.size_bytes))
                    })
            })
            .unwrap_or((0, 0));

        let mut list = div()
            .id("sweep-scroll")
            .track_scroll(&self.sweep_scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_6()
            .pb_2()
            .gap_2();

        if busy {
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_8()
                    .text_size(px(13.))
                    .text_color(theme.text_secondary)
                    .child(i18n::sweep_scanning(lang)),
            );
        } else if let Some(ref err) = self.app.sweep_error {
            list = list.child(
                div()
                    .px_3()
                    .py_2()
                    .rounded(px(12.))
                    .bg(theme.danger_soft)
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(err.clone()),
            );
        } else if let Some(ref report) = self.app.sweep_report {
            if report.candidates.is_empty() {
                list = list.child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .py_8()
                        .text_size(px(13.))
                        .text_color(theme.text_secondary)
                        .child(i18n::sweep_empty(lang)),
                );
            } else {
                let total_count = report.candidates.len();
                let all_selected = selected_count == total_count;
                let all_paths: Vec<_> = report.candidates.iter().map(|c| c.path.clone()).collect();

                list = list.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .child(format!(
                                    "{selected_count}/{total_count}  ·  {}",
                                    self.size_label(selected_bytes)
                                )),
                        )
                        .child(
                            Button::new(
                                "sweep-toggle-all",
                                if all_selected {
                                    self.tr("Clear selection", "Снять выделение")
                                } else {
                                    self.tr("Select all", "Выбрать все")
                                },
                            )
                            .icon(if all_selected {
                                "icons/x.svg"
                            } else {
                                "icons/check.svg"
                            })
                            .compact(true)
                            .variant(ButtonVariant::Ghost)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    if all_selected {
                                        this.app.sweep_selected.clear();
                                    } else {
                                        this.app.sweep_selected =
                                            all_paths.iter().cloned().collect();
                                    }
                                    cx.notify();
                                },
                            )),
                        ),
                );

                for (idx, candidate) in report.candidates.iter().enumerate() {
                    let checked = self.app.sweep_selected.contains(&candidate.path);
                    let toggle_path = candidate.path.clone();
                    let size_text = self.size_label(candidate.size_bytes);
                    let age_text = age_label(candidate.project_age_days, lang);
                    let path_text = candidate.path.display().to_string();
                    let kind_text = candidate.kind.clone();
                    let hover_bg = theme.bg_hover;

                    list = list.child(
                        div()
                            .id(("sweep-row", idx))
                            .flex_none()
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(px(12.))
                            .bg(if checked {
                                theme.bg_surface
                            } else {
                                gpui::transparent_black()
                            })
                            .border_1()
                            .border_color(if checked {
                                theme.border_strong
                            } else {
                                theme.border_subtle
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.app.sweep_selected.remove(&toggle_path) {
                                    this.app.sweep_selected.insert(toggle_path.clone());
                                }
                                cx.notify();
                            }))
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(18.))
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(if checked {
                                        theme.accent_bg
                                    } else {
                                        theme.border_strong
                                    })
                                    .bg(if checked {
                                        theme.accent_bg
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(checked, |el| {
                                        el.child(
                                            svg()
                                                .path("icons/check.svg")
                                                .size(px(12.))
                                                .text_color(theme.accent_fg),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded_full()
                                                    .bg(theme.bg_active)
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.text_primary)
                                                    .child(kind_text),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(theme.text_muted)
                                                    .child(age_text),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(theme.font_mono.clone())
                                            .text_size(px(11.5))
                                            .text_color(theme.text_secondary)
                                            .child(path_text),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(size_text),
                            ),
                    );
                }
            }
        } else {
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_8()
                    .text_size(px(13.))
                    .text_color(theme.text_secondary)
                    .child(self.tr(
                        "Choose a folder to scan for build and dependency folders.",
                        "Выберите папку для поиска артефактов сборки и зависимостей.",
                    )),
            );
        }

        let queue_label = if selected_count > 0 {
            format!(
                "{} ({selected_count} · {})",
                i18n::sweep_queue_selected(lang),
                self.size_label(selected_bytes)
            )
        } else {
            i18n::sweep_queue_selected(lang).to_owned()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .pt_3()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .px_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(18.))
                            .line_height(px(24.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(i18n::nav_sweep(lang)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.text_muted)
                            .child(self.tr(
                                "Read-only scan for build artifacts",
                                "Безопасный поиск артефактов сборки",
                            )),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .mx_6()
                    .px_3()
                    .py_2()
                    .rounded(px(12.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(root_display),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(
                                    "sweep-pick-folder",
                                    self.tr("Choose folder", "Выбрать папку"),
                                )
                                .icon("icons/folder.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .disabled(busy)
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.pick_sweep_folder(
                                            super::root::FolderPurpose::Projects,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(
                                Button::new("sweep-scan", i18n::sweep_scan(lang))
                                    .icon("icons/search.svg")
                                    .compact(true)
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let root = this.app.sweep_root.clone();
                                        this.app.start_sweep_scan(root);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(list)
            .child(
                div()
                    .flex_none()
                    .px_6()
                    .pt_2()
                    .pb_4()
                    .flex()
                    .items_center()
                    .child(
                        Button::new("sweep-queue-selected", queue_label)
                            .icon("icons/next.svg")
                            .equal()
                            .variant(ButtonVariant::Primary)
                            .disabled(busy || selected_count == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.app.queue_selected_sweep_candidates();
                                this.close_extra_screen(cx);
                            })),
                    ),
            )
    }
}
