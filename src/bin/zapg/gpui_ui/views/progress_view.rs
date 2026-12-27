use gpui::{div, prelude::*, px, AnyElement, ClipboardItem, Context};
use zap::{parallelism, stop};

use crate::app::ItemState;
use crate::gpui_ui::components::{Button, ButtonVariant, KbdBadge};
use crate::gpui_ui::controls::outcome::{cancelled as was_cancelled, page_range, Outcome, PAGE};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n::{files_word, folders_word, links_word, localize_error};

impl ZapRootView {
    pub fn render_progress(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let running = self.app.is_running();
        let counts = self.app.status_counts();
        let total = self.app.items.len().max(1);
        let cancelled = if counts.failed == 0 {
            0
        } else {
            self.app
                .items
                .iter()
                .filter(|item| matches!(&item.state, ItemState::Failed(msg) if was_cancelled(msg)))
                .count()
        };
        let outcome = Outcome::from_counts(
            self.app.items.len(),
            counts.done,
            counts.failed,
            cancelled,
            running,
        );
        let failures = outcome.failed;
        let skipped = outcome.skipped;
        let complete = outcome.complete;
        let done_total = counts.done.saturating_add(failures);
        let fraction = if running && cancelled == 0 {
            self.app.progress_fraction().unwrap_or(0.)
        } else {
            outcome.success_fraction
        };
        let removed = if self.app.dry_run || self.app.recycle {
            0
        } else {
            self.app.removed_entries()
        };
        let elapsed = self.app.active_elapsed().unwrap_or_default();
        let secs = elapsed.as_secs_f64();
        let speed = if secs > 0.05 && done_total > 0 {
            let rate = done_total as f64 / secs;
            if rate < 0.1 {
                self.tr("<0.1", "<0,1").to_owned()
            } else if rate < 10. {
                let label = format!("{rate:.1}");
                if self.app.lang == zap::settings::Language::Russian {
                    label.replace('.', ",")
                } else {
                    label
                }
            } else {
                format!("{rate:.0}")
            }
        } else {
            "—".to_owned()
        };
        let workers = parallelism::worker_count_for(self.app.parsed_threads(), self.app.impact);

        let current_index = running
            .then(|| {
                self.app
                    .items
                    .iter()
                    .position(|item| matches!(item.state, ItemState::Running))
            })
            .flatten();
        let current_name = current_index
            .and_then(|ix| self.app.items.get(ix))
            .map(|item| {
                item.path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| item.path.display().to_string())
            })
            .unwrap_or_else(|| {
                if running {
                    self.tr("Preparing…", "Подготовка…").to_owned()
                } else if complete {
                    if self.app.dry_run {
                        self.tr("No files were deleted", "Ничего не удалено")
                    } else {
                        self.tr("All items processed", "Все объекты обработаны")
                    }
                    .to_owned()
                } else {
                    format!(
                        "{}: {} · {}: {} · {}: {}",
                        self.tr("Completed", "Выполнено"),
                        counts.done,
                        self.tr("Failed", "Не выполнено"),
                        failures,
                        self.tr("Skipped", "Пропущено"),
                        skipped
                    )
                }
            });

        let bar_color = if running {
            theme.accent_bg
        } else if complete {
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
            } else if self.app.dry_run {
                self.tr("Scanning…", "Проверка…")
            } else if self.app.recycle {
                self.tr("Moving to Recycle Bin…", "Перемещение в корзину…")
            } else if self.app.shred {
                self.tr("Overwriting…", "Перезапись…")
            } else {
                self.tr("Deleting…", "Удаление…")
            }
        } else if complete && self.app.dry_run {
            self.tr("Preview complete", "Проверка завершена")
        } else if complete {
            self.tr("Completed", "Завершено")
        } else if failures == 0 {
            self.tr("Stopped", "Остановлено")
        } else if counts.done > 0 {
            self.tr("Partially completed", "Выполнено частично")
        } else {
            self.tr("Could not complete", "Не удалось выполнить")
        };

        let heading = if !running && failures > 0 && counts.done > 0 {
            format!(
                "{} {} · {} {}",
                counts.done,
                if self.app.dry_run {
                    self.tr("checked", "проверено")
                } else if self.app.recycle {
                    self.tr("recycled", "в корзине")
                } else {
                    self.tr("deleted", "удалено")
                },
                failures,
                self.tr("failed", "не удалось")
            )
        } else {
            status_title.to_owned()
        };

        let mut root = div()
            .id("results-scroll")
            .track_scroll(&self.result_scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_6()
            .pt_4()
            .pb_2()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(
                                gpui::svg()
                                    .path(if running {
                                        "icons/zap.svg"
                                    } else {
                                        "icons/report.svg"
                                    })
                                    .size(px(15.))
                                    .text_color(theme.success),
                            )
                            .child(if running {
                                self.tr("Activity", "Ход операции")
                            } else {
                                self.tr("Result", "Результат")
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(26.))
                            .line_height(px(32.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(heading),
                    ),
            )
            // Top progress card
            .child(
                div()
                    .flex_none()
                    .p_4()
                    .rounded(px(14.))
                    .bg(theme.bg_surface)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.text_secondary)
                                    .child(if self.app.dry_run {
                                        self.tr(
                                            "No files are deleted in this mode.",
                                            "В этом режиме ничего не удаляется.",
                                        )
                                    } else if self.app.recycle {
                                        self.tr("Windows Recycle Bin", "Корзина Windows")
                                    } else {
                                        self.tr("Permanent removal", "Безвозвратное удаление")
                                    }),
                            )
                            .child(
                                div()
                                    .font_family(theme.font_mono.clone())
                                    .text_size(px(22.))
                                    .text_color(theme.text_primary)
                                    .child(if running && fraction == 0. && removed > 0 {
                                        // No size estimate: a count is honest, "0%" is not.
                                        removed.to_string()
                                    } else if running {
                                        format!("{:.0}%", fraction * 100.)
                                    } else {
                                        format!("{}/{total}", counts.done)
                                    }),
                            ),
                    )
                    // Final fraction counts successes only: a failed run must never show 100%.
                    .child(
                        div()
                            .w_full()
                            .h(px(7.))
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
                    // Compact telemetry strip
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{}: {done_total}/{total}",
                                self.tr("Items", "Объекты")
                            ))
                            .flex_wrap()
                            .gap_2()
                            .when(removed > 0, |el| {
                                el.child(format!(
                                    "{}: {removed}",
                                    self.tr("Removed inside folders", "Удалено в папках")
                                ))
                            })
                            .child(format!(
                                "{}: {speed}/{}",
                                self.tr("Speed", "Скорость"),
                                self.tr("s", "с")
                            ))
                            .child(format!("{}: {workers}", self.tr("Workers", "Потоки")))
                            .child(if self.app.lang == zap::settings::Language::Russian {
                                format!("{secs:.1} с").replace('.', ",")
                            } else {
                                format!("{secs:.1} s")
                            }),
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
                        self.size_label(s.bytes)
                    )),
            );
        }

        // A recycle operation moves items; it does not free disk space.
        if !running && !self.app.dry_run && complete && !self.app.recycle {
            let freed = self
                .app
                .total_size
                .lock()
                .ok()
                .and_then(|v| *v)
                .map(|bytes| self.size_label(bytes))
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
                        .child(self.tr("Estimated data removed", "Объём данных (оценка)")),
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

        // Show a bounded window of the actual queue rather than an empty
        // progress page. Never enumerate the tree or open paths while rendering.
        if failures == 0 && !self.app.items.is_empty() {
            let start = current_index
                .unwrap_or(0)
                .saturating_sub(2)
                .min(self.app.items.len().saturating_sub(5));
            let end = (start + 5).min(self.app.items.len());
            let mut rows = div().flex_none().flex().flex_col().child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pb_2()
                    .text_size(px(13.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.tr("Queue", "Очередь"))
                    .when(self.app.items.len() > 5, |el| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .child(format!("{}–{end} / {total}", start + 1)),
                        )
                    }),
            );
            for item in &self.app.items[start..end] {
                let (icon, tint, label) = match &item.state {
                    ItemState::Done => (
                        "icons/check.svg",
                        theme.success,
                        if self.app.dry_run {
                            self.tr("Checked", "Проверено")
                        } else {
                            self.tr("Done", "Готово")
                        },
                    ),
                    ItemState::Running if running => (
                        "icons/zap.svg",
                        theme.text_primary,
                        if self.app.is_paused() {
                            self.tr("Paused", "Пауза")
                        } else {
                            self.tr("In progress", "В работе")
                        },
                    ),
                    ItemState::Pending if running => (
                        "icons/file.svg",
                        theme.text_muted,
                        self.tr("Pending", "В очереди"),
                    ),
                    ItemState::Failed(_) if item.started && !self.app.dry_run => (
                        "icons/minus.svg",
                        theme.danger,
                        self.tr(
                            "Interrupted, may be partly removed",
                            "Прервано, часть могла удалиться",
                        ),
                    ),
                    _ => (
                        "icons/minus.svg",
                        theme.text_muted,
                        self.tr("Skipped", "Пропущено"),
                    ),
                };
                let name = crate::gpui_ui::controls::file_caption(&zap::path_utils::progress_name(
                    &item.path,
                ));
                rows = rows.child(
                    div()
                        .h(px(38.))
                        .flex_none()
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(gpui::svg().path(icon).size(px(15.)).text_color(tint))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(13.))
                                .child(name),
                        )
                        .child(div().text_size(px(12.)).text_color(tint).child(label)),
                );
            }
            root = root.child(rows);
        }

        // Error list
        if failures > 0 {
            let range = page_range(self.error_page, failures);
            let messages: Vec<_> = self
                .app
                .items
                .iter()
                .filter_map(|item| match &item.state {
                    ItemState::Failed(err) if !was_cancelled(err) => Some((
                        item.path.display().to_string(),
                        localize_error(err, self.app.lang),
                    )),
                    _ => None,
                })
                .skip(range.start)
                .take(range.len())
                .collect();

            root = root.child(
                div()
                    .id("error-list")
                    .flex_none()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("{}: {failures}", self.tr("Errors", "Ошибки"))),
                    )
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(messages.into_iter().map(|(path, err)| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .pb_1()
                            .border_b_1()
                            .border_color(theme.border_subtle)
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(crate::gpui_ui::controls::full_path_display(&path)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.danger)
                                    .child(crate::gpui_ui::controls::full_path_display(&err)),
                            )
                    })),
            );
        }

        // Actions stay outside the scroll region at the minimum window height.
        let mut footer = div()
            .flex_none()
            .px_6()
            .pt_2()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2();
        if running {
            let label = if self.app.is_paused() {
                self.tr("Resume", "Продолжить")
            } else {
                self.tr("Pause", "Пауза")
            };
            let stopping = stop::is_stop_requested();
            footer = footer
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("pause-btn", label)
                                .icon(if self.app.is_paused() {
                                    "icons/play.svg"
                                } else {
                                    "icons/pause.svg"
                                })
                                .equal()
                                .disabled(stopping)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.app.is_running() && !stop::is_stop_requested() {
                                        this.app.toggle_pause();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Button::new(
                                "cancel-btn",
                                if stopping {
                                    self.tr("Stopping…", "Останавливаем…")
                                } else {
                                    self.tr("Stop", "Остановить")
                                },
                            )
                            .icon("icons/x.svg")
                            .equal()
                            .variant(ButtonVariant::Danger)
                            .disabled(stopping)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.app.is_running() && !stop::is_stop_requested() {
                                    stop::request_stop();
                                    cx.notify();
                                }
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_size(px(12.)).text_color(theme.text_muted).child(
                            if self.app.dry_run {
                                self.tr(
                                    "Stopping a preview leaves files unchanged.",
                                    "При остановке проверки файлы не меняются.",
                                )
                            } else {
                                self.tr(
                                    "Stopping does not undo completed actions.",
                                    "Уже выполненные действия не отменяются.",
                                )
                            },
                        ))
                        .child(KbdBadge::new("Esc")),
                );
        } else {
            let mut actions = div().flex().items_center().gap_2();
            if failures > PAGE {
                let range = page_range(self.error_page, failures);
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            Button::new("errors-prev", self.tr("Previous", "Назад"))
                                .icon("icons/arrow-left.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .disabled(range.start == 0)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.error_page = this.error_page.saturating_sub(1);
                                    this.result_scroll = gpui::ScrollHandle::new();
                                    this.focus.focus(window);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .child(format!("{}–{} / {failures}", range.start + 1, range.end)),
                        )
                        .child(
                            Button::new("errors-next", self.tr("Next", "Далее"))
                                .icon("icons/next.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .disabled(range.end == failures)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.error_page = this.error_page.saturating_add(1);
                                    this.result_scroll = gpui::ScrollHandle::new();
                                    this.focus.focus(window);
                                    cx.notify();
                                })),
                        ),
                );
            }
            if failures > 0 {
                let can_retry = self.app.has_retry_candidates();
                if !can_retry && !self.app.dry_run {
                    footer = footer.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.text_muted)
                            .child(self.tr(
                                "Folders and changed files cannot be retried here. Fix the cause and select them again.",
                                "Папки и изменённые файлы нельзя повторить отсюда. Устраните причину и выберите их заново.",
                            )),
                    );
                }
                let mut tools = div().flex().items_center().flex_wrap().gap_1();
                #[cfg(windows)]
                if !self.app.dry_run
                    && !self.app.report_locked()
                    && !self.app.preview_locked
                    && !crate::app::elevation::is_elevated()
                {
                    tools = tools.child(
                        Button::new(
                            "retry-admin-btn",
                            self.tr("Request admin…", "Запросить права…"),
                        )
                        .icon("icons/shield.svg")
                        .variant(ButtonVariant::Ghost)
                        .compact(true)
                        .disabled(self.app.checking_retry() || !can_retry)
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
                tools = tools
                    .child(
                        Button::new(
                            "copy-report-btn",
                            self.tr("Copy report", "Копировать отчёт"),
                        )
                        .icon("icons/copy.svg")
                        .variant(ButtonVariant::Ghost)
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                this.app.failure_report(),
                            ));
                            this.notice =
                                Some(this.tr("Report copied", "Отчёт скопирован").to_owned());
                            cx.notify();
                        })),
                    )
                    .child(
                        Button::new("open-log-btn", self.tr("History", "История"))
                            .icon("icons/history.svg")
                            .variant(ButtonVariant::Ghost)
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.app.settings_status = None;
                                this.app.open_journal(this.app.lang);
                                if let Some((message, error)) = this.app.settings_status.take() {
                                    if error {
                                        this.action_error = Some(message);
                                    } else {
                                        this.notice = Some(message);
                                    }
                                }
                                cx.notify();
                            })),
                    );
                footer = footer.child(tools);
                actions = actions.child(
                    Button::new(
                        "retry-btn",
                        if self.app.checking_retry() {
                            self.tr("Checking failed files…", "Проверка файлов…")
                        } else {
                            self.tr("Review failed items", "Проверить для повтора")
                        },
                    )
                    .icon("icons/refresh.svg")
                    .equal()
                    .disabled(self.app.checking_retry() || !can_retry)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus.focus(window);
                        if this.app.retry_failed_in_place() {
                            this.selected_index = Some(0);
                            this.queue_scroll = gpui::UniformListScrollHandle::new();
                            this.review_scroll = gpui::ScrollHandle::new();
                            this.notice = Some(
                                this.tr(
                                    "Review the failed items before starting again.",
                                    "В очереди только объекты с ошибкой. Проверьте список.",
                                )
                                .to_owned(),
                            );
                            this.action_error = None;
                            #[cfg(windows)]
                            this.app.update_taskbar(
                                0.0,
                                &crate::app::StatusCounts {
                                    pending: this.app.items.len(),
                                    ..Default::default()
                                },
                            );
                        } else {
                            this.notice = None;
                            this.action_error = this.app.report_status.clone().or_else(|| {
                                Some(
                                    this.tr(
                                        "No unchanged files are available for retry.",
                                        "Нет неизменённых файлов для повтора.",
                                    )
                                    .to_owned(),
                                )
                            });
                        }
                        cx.notify();
                    })),
                );
            }
            let review = self.app.dry_run;
            actions = actions.child(
                Button::new(
                    "done-btn",
                    if review {
                        self.tr("Review selection", "К списку")
                    } else {
                        self.tr("Done", "Готово")
                    },
                )
                .icon(if review {
                    "icons/arrow-left.svg"
                } else {
                    "icons/check.svg"
                })
                .equal()
                .variant(ButtonVariant::Primary)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window);
                    this.notice = None;
                    this.action_error = None;
                    if review {
                        this.app.review_preview();
                        this.selected_index = Some(0);
                    } else {
                        this.app.clear_items();
                        this.selected_index = None;
                    }
                    this.queue_scroll = gpui::UniformListScrollHandle::new();
                    this.review_scroll = gpui::ScrollHandle::new();
                    #[cfg(windows)]
                    this.app.update_taskbar(0.0, &this.app.status_counts());
                    cx.notify();
                })),
            );
            footer = footer.child(actions);
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(root)
            .child(footer)
            .into_any_element()
    }
}
