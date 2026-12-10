use gpui::{div, prelude::*, px, svg, AnyElement, ClipboardItem, Context};
use zap::{parallelism, size as stats, stop};

use crate::app::ItemState;
use crate::gpui_ui::components::{Button, ButtonVariant, KbdBadge};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n::{files_word, folders_word, links_word, localize_error};

impl ZapRootView {
    pub fn render_progress(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let running = self.app.is_running();
        let counts = self.app.status_counts();
        let total = self.app.items.len().max(1);
        let done_total = counts.done.saturating_add(counts.failed);
        let fraction = if running {
            self.app.progress_fraction().unwrap_or(0.0)
        } else {
            1.0
        };

        let elapsed = self.app.active_elapsed().unwrap_or_default();
        let secs = elapsed.as_secs_f64();
        let speed = if secs > 0.05 {
            (done_total as f64 / secs).round() as u64
        } else {
            0
        };
        let workers = parallelism::worker_count_for(self.app.parsed_threads(), self.app.impact);

        let current_name = self
            .app
            .items
            .iter()
            .find(|item| matches!(item.state, ItemState::Running))
            .map(|item| {
                item.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.path.display().to_string())
            })
            .unwrap_or_else(|| {
                if running {
                    self.tr("Preparing…", "Подготовка…").to_owned()
                } else if counts.failed == 0 {
                    self.tr("All items processed", "Все объекты обработаны")
                        .to_owned()
                } else {
                    format!(
                        "{}: {} · {}: {}",
                        self.tr("Completed", "Выполнено"),
                        counts.done,
                        self.tr("Failed", "Не выполнено"),
                        counts.failed
                    )
                }
            });

        let bar_color = if running {
            theme.accent_bg
        } else if counts.failed == 0 {
            theme.success
        } else if counts.done > 0 {
            theme.text_secondary
        } else {
            theme.danger
        };

        let status_title = if running {
            if stop::is_stop_requested() {
                self.tr("Stopping…", "Останавливаем…")
            } else if self.app.is_paused() {
                self.tr("Paused", "Пауза")
            } else {
                self.tr("Deleting…", "Удаление…")
            }
        } else if counts.failed == 0 {
            self.tr("Completed", "Завершено")
        } else {
            if counts.done > 0 {
                self.tr("Partially completed", "Выполнено частично")
            } else {
                self.tr("Could not complete", "Не удалось выполнить")
            }
        };

        let mut root = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .justify_between()
            .p_4()
            .gap_3()
            // Top progress card
            .child(
                div()
                    .p_3()
                    .rounded(theme.radius_md)
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .when(!running, |el| {
                                        el.child(
                                            svg()
                                                .path(if counts.failed == 0 {
                                                    "icons/check.svg"
                                                } else {
                                                    "icons/alert-triangle.svg"
                                                })
                                                .size(px(15.))
                                                .text_color(bar_color),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text_primary)
                                            .child(status_title),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(theme.font_mono.clone())
                                    .text_size(px(12.5))
                                    .text_color(theme.text_secondary)
                                    .child(format!("{:.0}%", fraction * 100.0)),
                            ),
                    )
                    // 3px monochrome progress bar
                    .child(
                        div()
                            .w_full()
                            .h(px(3.))
                            .rounded_full()
                            .bg(theme.bg_active)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .bg(bar_color)
                                    .w(gpui::relative(fraction)),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(current_name),
                    )
                    // Monospace telemetry strip
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(11.5))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{}: {done_total}/{total}",
                                self.tr("Items", "Объекты")
                            ))
                            .child(format!("{}: {speed}/s", self.tr("Speed", "Скорость")))
                            .child(format!("{}: {workers}", self.tr("Thr", "Пот.")))
                            .child(format!("{secs:.1}s")),
                    ),
            );

        // Preview summary if dry run finished
        if self.app.dry_run && self.app.finished.is_some() {
            let s = self.app.preview_total;
            root = root.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(theme.radius_sm)
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .font_family(theme.font_mono.clone())
                    .text_size(px(12.))
                    .text_color(theme.text_primary)
                    .child(format!(
                        "{}: {} {} · {} {} · {} {} · {}",
                        self.tr("Preview", "Предпросмотр"),
                        s.files,
                        files_word(self.app.lang, s.files),
                        s.dirs,
                        folders_word(self.app.lang, s.dirs),
                        s.links,
                        links_word(self.app.lang, s.links),
                        stats::format_size(s.bytes)
                    )),
            );
        }

        // A recycle operation moves items; it does not free disk space.
        if !running && !self.app.dry_run && counts.failed == 0 && !self.app.recycle {
            let freed = self
                .app
                .total_size
                .lock()
                .ok()
                .and_then(|v| *v)
                .map(stats::format_size)
                .unwrap_or_else(|| "—".to_owned());
            let mut summary = div()
                .px(px(12.))
                .py(px(10.))
                .rounded(theme.radius_md)
                .bg(theme.success_soft)
                .border_1()
                .border_color(theme.success.opacity(0.3))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(theme.success)
                        .child(self.tr("Space freed", "Освобождено места")),
                )
                .child(
                    div()
                        .font_family(theme.font_mono.clone())
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(freed),
                );
            if self.app.settings.auto_close {
                summary = summary.child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.text_muted)
                        .child(self.tr("Closing…", "Закрытие…")),
                );
            }
            root = root.child(summary);
        }

        // Partial-success summary keeps the overall result separate from the
        // individual objects that could not be removed.
        if !running && counts.failed > 0 && counts.done > 0 {
            root = root.child(
                div()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(theme.radius_md)
                    .bg(theme.danger.opacity(0.10))
                    .border_1()
                    .border_color(theme.danger.opacity(0.30))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.danger)
                            .child(self.tr(
                                "Completed with skipped items",
                                "Выполнено с пропущенными объектами",
                            )),
                    )
                    .child(
                        div()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(12.))
                            .text_color(theme.text_primary)
                            .child(format!(
                                "{} OK · {} {}",
                                counts.done,
                                counts.failed,
                                self.tr("failed", "ошибок")
                            )),
                    ),
            );
        }

        // Error list
        if counts.failed > 0 {
            let failures: Vec<_> = self
                .app
                .items
                .iter()
                .filter_map(|item| match &item.state {
                    ItemState::Failed(err) => Some((
                        item.path.display().to_string(),
                        localize_error(err, self.app.lang),
                    )),
                    _ => None,
                })
                .take(50)
                .collect();

            root = root.child(
                div()
                    .id("error-list")
                    .flex_1()
                    .min_h(px(80.))
                    .overflow_y_scroll()
                    .rounded(theme.radius_md)
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.danger.opacity(0.35))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(failures.into_iter().map(|(path, err)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .pb_1()
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(path),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.danger)
                                    .child(err),
                            )
                    })),
            );
        }

        // Footer controls
        if running {
            let pause_label = if self.app.is_paused() {
                self.tr("Resume", "Продолжить")
            } else {
                self.tr("Pause", "Пауза")
            };
            root = root.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("pause-btn", pause_label)
                            .variant(ButtonVariant::Secondary)
                            .disabled(stop::is_stop_requested())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.app.toggle_pause();
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(KbdBadge::new("Esc"))
                            .child(
                                Button::new("cancel-btn", self.tr("Cancel", "Отменить"))
                                    .variant(ButtonVariant::Danger)
                                    .disabled(stop::is_stop_requested())
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        stop::request_stop();
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        } else {
            let mut footer = div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_2();
            if counts.failed > 0 {
                let mut left = div().flex().flex_wrap().items_center().gap(px(6.)).child(
                    Button::new("retry-btn", self.tr("Retry", "Повторить"))
                        .variant(ButtonVariant::Secondary)
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.app.retry_failed_in_place();
                            cx.notify();
                        })),
                );
                #[cfg(windows)]
                if !self.app.dry_run
                    && !self.app.failed_paths().is_empty()
                    && !crate::app::elevation::is_elevated()
                {
                    left = left.child(
                        Button::new("retry-admin-btn", self.tr("As Admin", "От админа"))
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Err(err) = this.app.retry_failed_elevated() {
                                    this.action_error = Some(err.to_string());
                                    cx.notify();
                                } else {
                                    window.remove_window();
                                }
                            })),
                    );
                }
                left = left
                    .child(
                        Button::new("copy-report-btn", self.tr("Copy", "Копировать"))
                            .variant(ButtonVariant::Ghost)
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.app.failure_report(),
                                ));
                            })),
                    )
                    .child(
                        Button::new("open-log-btn", self.tr("Journal", "Журнал"))
                            .variant(ButtonVariant::Ghost)
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.app.open_journal(this.app.lang);
                                cx.notify();
                            })),
                    );
                footer = footer.child(left);
            } else {
                footer = footer.child(div());
            }

            footer = footer.child(
                Button::new("done-btn", self.tr("Done", "Готово"))
                    .variant(ButtonVariant::Primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.app.clear_items();
                        this.selected_index = None;
                        #[cfg(windows)]
                        this.app.update_taskbar(0.0, &this.app.status_counts());
                        cx.notify();
                    })),
            );
            root = root.child(footer);
        }

        root.into_any_element()
    }
}
