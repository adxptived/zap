use gpui::{div, prelude::*, px, svg, uniform_list, AnyElement, Context, FontWeight};
use zap::path_utils;
use zap::risk::RiskBadge;

use crate::gpui_ui::components::{Button, ButtonVariant, KbdBadge, Switch};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n::{self, items_word};

impl ZapRootView {
    pub fn render_queue(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let len = self.app.items.len();
        let size_text = self
            .app
            .total_size
            .lock()
            .ok()
            .and_then(|v| *v)
            .map(|bytes| self.size_label(bytes))
            .unwrap_or_else(|| {
                if self.app.total_size_calculating {
                    self.tr("Estimating…", "Подсчёт…")
                } else {
                    self.tr("Size unavailable", "Размер неизвестен")
                }
                .to_owned()
            });

        let locked = self.app.report_locked();
        let irreversible = !self.mode().plain_enter();
        let busy = self.app.batch_collecting.is_some();
        let have_selection = self.selected_index.is_some_and(|i| i < len);

        let mut body = div()
            .id("review-scroll")
            .track_scroll(&self.review_scroll)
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
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(26.))
                                    .line_height(px(32.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(if locked {
                                        self.tr("Review retry", "Проверка повтора")
                                    } else if self.app.dry_run {
                                        self.tr("Preview queue", "Очередь проверки")
                                    } else {
                                        self.tr("Review queue", "Проверьте очередь")
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_size(px(13.))
                                    .text_color(theme.text_secondary)
                                    .child(
                                        svg()
                                            .path("icons/files.svg")
                                            .size(px(15.))
                                            .text_color(theme.success),
                                    )
                                    .child(format!(
                                        "{len} {}  ·  {size_text}",
                                        items_word(self.app.lang, len as u64)
                                    )),
                            ),
                    )
                    .when(!locked, |el| {
                        el.child(
                            Button::new("queue-settings", self.tr("Settings", "Настройки"))
                                .icon("icons/settings.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.show_settings(window, cx)
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .child(self.mode_control(theme, cx))
                    .when(locked, |el| {
                        el.child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.success)
                                .child(self.tr("Original mode · retry", "Повтор · исходный режим")),
                        )
                    })
                    .when(!locked, |el| {
                        el.child(
                            div()
                                .flex()
                                .gap_1()
                                .flex_wrap()
                                .child(
                                    Button::new("queue-add-path", self.tr("Path", "Путь"))
                                        .icon("icons/path.svg")
                                        .compact(true)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_manual(false, window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("queue-add-files", self.tr("Files", "Файлы"))
                                        .icon("icons/files.svg")
                                        .compact(true)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.pick_paths(false, window, cx)
                                        })),
                                )
                                .child(
                                    Button::new("queue-add-folders", self.tr("Folders", "Папки"))
                                        .icon("icons/folder.svg")
                                        .compact(true)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.pick_paths(true, window, cx)
                                        })),
                                ),
                        )
                    }),
            );

        if locked {
            let info = self.app.report_status.clone().unwrap_or_default();
            body=body.child(div().flex_none().rounded(px(14.)).p_2().bg(theme.success_soft)
                .text_color(theme.success).text_size(px(12.5))
                .child(format!("{} {}",info,self.tr("Remove unwanted rows. Only the remaining items will be retried.","Лишние строки можно убрать. Повтор затронет только оставшиеся объекты."))));
        }
        if self.app.selection_changed && !self.app.dry_run {
            body = body.child(
                div()
                    .flex_none()
                    .rounded(px(14.))
                    .p_2()
                    .bg(theme.danger_soft)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(theme.danger)
                            .child(self.tr(
                                "Explorer added items. Review the list.",
                                "Проводник добавил объекты. Проверьте список.",
                            )),
                    )
                    .child(
                        Button::new("review-changes", self.tr("Reviewed", "Проверено"))
                            .compact(true)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.verify_queue_click() {
                                    this.app.selection_changed = false;
                                    this.focus.focus(window);
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        if self.app.batch_collecting.is_some() {
            body = body.child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(theme.radius_sm)
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .text_size(px(12.))
                    .text_color(theme.text_secondary)
                    .child(self.tr(
                        "Collecting Explorer selection…",
                        "Собираем выделение Проводника…",
                    )),
            );
        }

        // Only visible rows are measured, even for a full Explorer selection.
        let selected_idx = self.selected_index;
        let divider = theme.border_subtle;
        let bg_hover = theme.bg_active;
        let bg_active = theme.bg_surface;
        let text_primary = theme.text_primary;
        let text_secondary = theme.text_secondary;
        let selected_icon = theme.success;
        let text_muted = theme.text_muted;
        let danger = theme.danger;
        let danger_soft = theme.danger_soft;

        body = body.child(
            div()
                .flex_1()
                .min_h(px(116.))
                .border_t_1()
                .border_color(divider)
                .child(
                    uniform_list(
                        "queue-list",
                        len,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            let sizes = this.app.item_sizes.try_lock().ok();
                            range
                                .filter_map(|ix| {
                                    let item = this.app.items.get(ix)?;
                                    let is_sel = selected_idx == Some(ix);
                                    let base = path_utils::progress_name(&item.path);
                                    let name = crate::gpui_ui::controls::file_caption(&base);
                                    let parent = item
                                        .path
                                        .parent()
                                        .map(|path| {
                                            crate::gpui_ui::controls::folder_caption(path, 42)
                                        })
                                        .unwrap_or_default();
                                    let stats = sizes
                                        .as_ref()
                                        .and_then(|snapshot| snapshot.as_ref())
                                        .and_then(|v| v.by_path.get(&item.path));
                                    let item_icon = if stats.is_some_and(|s| s.dirs > 0) {
                                        "icons/folder.svg"
                                    } else {
                                        "icons/file.svg"
                                    };
                                    let size_label = stats.map(|s| this.size_label(s.bytes));
                                    let risk_badges: Vec<(String, bool)> = this
                                        .app
                                        .path_risks
                                        .get(&item.path)
                                        .map(|badges| {
                                            badges
                                                .iter()
                                                .map(|b| {
                                                    let severe = matches!(
                                                        b,
                                                        RiskBadge::CustomProtectedBlock { .. }
                                                            | RiskBadge::CustomProtectedConfirm { .. }
                                                            | RiskBadge::GitRepo
                                                    );
                                                    (i18n::risk_badge_label(b, this.app.lang), severe)
                                                })
                                                .collect()
                                        })
                                        .unwrap_or_default();
                                    let mut badges_row = (!risk_badges.is_empty()).then(|| {
                                        let mut row = div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap_1();
                                        let extra = risk_badges.len().saturating_sub(2);
                                        for (label, severe) in risk_badges.into_iter().take(2) {
                                            row = row.child(
                                                div()
                                                    .px(px(6.))
                                                    .py(px(1.5))
                                                    .rounded_full()
                                                    .bg(if severe { danger_soft } else { bg_hover })
                                                    .text_color(if severe {
                                                        danger
                                                    } else {
                                                        text_secondary
                                                    })
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .child(label),
                                            );
                                        }
                                        if extra > 0 {
                                            row = row.child(
                                                div()
                                                    .px(px(5.))
                                                    .py(px(1.5))
                                                    .rounded_full()
                                                    .bg(bg_hover)
                                                    .text_color(text_muted)
                                                    .text_size(px(10.5))
                                                    .child(format!("+{extra}")),
                                            );
                                        }
                                        row
                                    });
                                    Some(
                                        div()
                                            .id(("q-row", ix))
                                            .w_full()
                                            .h(px(53.))
                                            .px(px(8.))
                                            .border_b_1()
                                            .border_color(divider)
                                            .when(is_sel, |el| el.rounded(px(10.)))
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .bg(if is_sel {
                                                bg_active
                                            } else {
                                                gpui::transparent_black()
                                            })
                                            .hover(move |s| s.bg(bg_hover))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.focus.focus(window);
                                                this.selected_index = Some(ix);
                                                cx.notify();
                                            }))
                                            .child(
                                                svg()
                                                    .path(item_icon)
                                                    .size(px(18.))
                                                    .flex_none()
                                                    .text_color(if is_sel {
                                                        selected_icon
                                                    } else {
                                                        text_muted
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_size(px(13.5))
                                                            .text_color(text_primary)
                                                            .child(name),
                                                    )
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(11.5))
                                                            .text_color(text_secondary)
                                                            .child(parent),
                                                    ),
                                            )
                                            .children(badges_row.take())
                                            .when_some(size_label, |el, label| {
                                                el.child(
                                                    div()
                                                        .text_size(px(11.5))
                                                        .flex_none()
                                                        .text_color(text_muted)
                                                        .child(label),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id(("q-rm", ix))
                                                    .size(px(30.))
                                                    .rounded_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(bg_hover))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.remove_queue_item(ix);
                                                        cx.notify();
                                                    }))
                                                    .child(
                                                        svg()
                                                            .path("icons/x.svg")
                                                            .size(px(12.))
                                                            .text_color(text_muted),
                                                    ),
                                            ),
                                    )
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(self.queue_scroll.clone())
                    .size_full(),
                ),
        );

        let clear = || {
            Button::new("clear-queue", self.tr("Clear list", "Очистить список"))
                .disabled(busy || len == 0)
                .on_click(cx.listener(|this, _, window, cx| {
                    if !this.verify_queue_click() {
                        return;
                    }
                    this.focus.focus(window);
                    this.app.clear_items();
                    this.selected_index = None;
                    this.notice = None;
                    this.action_error = None;
                    cx.notify();
                }))
        };
        body = body.child(
            div()
                .flex_none()
                .flex()
                .justify_between()
                .items_center()
                .gap_2()
                .child(
                    Button::new(
                        "queue-details",
                        self.tr("Full path   ·   F2", "Полный путь   ·   F2"),
                    )
                    .icon("icons/eye.svg")
                    .compact(true)
                    .variant(ButtonVariant::Ghost)
                    .disabled(!have_selection)
                    .on_click(cx.listener(|this, _, window, cx| this.show_path(window, cx))),
                )
                .when(!self.app.dry_run && !locked, |el| {
                    el.child(clear().compact(true).variant(ButtonVariant::Ghost))
                })
                .when(self.app.dry_run, |el| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.success)
                            .child(self.tr("No files will be deleted", "Ничего не будет удалено")),
                    )
                }),
        );

        let lang = self.app.lang;
        let all_dirs = !self.app.items.is_empty()
            && (self.app.contents_only
                || self
                    .app
                    .item_sizes
                    .try_lock()
                    .ok()
                    .and_then(|g| {
                        g.as_ref().map(|snap| {
                            self.app.items.iter().all(|item| {
                                snap.by_path.get(&item.path).is_some_and(|s| s.dirs > 0)
                            })
                        })
                    })
                    .unwrap_or(false));

        if !locked && all_dirs {
            body = body.child(
                div()
                    .flex_none()
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(10.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_primary)
                            .child(i18n::contents_only_label(lang)),
                    )
                    .child(
                        Switch::new("queue-contents-only", self.app.contents_only)
                            .disabled(busy)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.contents_only ^= true;
                                this.app.filter_preview = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        if !locked {
            let has_filters = self.app.has_active_filters();
            let expanded = self.filters_expanded;
            let mut filter_box = div()
                .flex_none()
                .rounded(px(10.))
                .bg(theme.bg_surface)
                .border_1()
                .border_color(theme.border_subtle)
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("queue-filters-toggle")
                        .px(px(10.))
                        .py(px(7.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.filters_expanded ^= true;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.text_primary)
                                        .child(i18n::filters_title(lang)),
                                )
                                .when(has_filters, |el| {
                                    el.child(div().size(px(6.)).rounded_full().bg(theme.accent_bg))
                                }),
                        )
                        .child(
                            svg()
                                .path(if expanded {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/next.svg"
                                })
                                .size(px(13.))
                                .text_color(theme.text_muted),
                        ),
                );

            if expanded {
                let mut include_chips = div().flex().items_center().gap_1().flex_wrap().child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child(format!("{}:", i18n::filter_include_label(lang))),
                );
                for (idx, preset) in ["*.log", "*.tmp", "*.bak"].into_iter().enumerate() {
                    let active = self.app.filter_include.trim() == preset;
                    include_chips = include_chips.child(
                        Button::new(("flt-inc", idx), preset)
                            .compact(true)
                            .variant(if active {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Ghost
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.app.filter_include.trim() == preset {
                                    this.app.filter_include.clear();
                                } else {
                                    this.app.filter_include = preset.to_owned();
                                }
                                this.app.filter_preview = None;
                                cx.notify();
                            })),
                    );
                }

                let mut age_chips = div().flex().items_center().gap_1().flex_wrap().child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child(format!("{}:", i18n::filter_older_than_label(lang))),
                );
                for (idx, preset) in ["7d", "30d", "90d"].into_iter().enumerate() {
                    let active = self.app.filter_older_than.trim() == preset;
                    age_chips = age_chips.child(
                        Button::new(("flt-age", idx), preset)
                            .compact(true)
                            .variant(if active {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Ghost
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.app.filter_older_than.trim() == preset {
                                    this.app.filter_older_than.clear();
                                } else {
                                    this.app.filter_older_than = preset.to_owned();
                                }
                                this.app.filter_preview = None;
                                cx.notify();
                            })),
                    );
                }

                let mut size_chips = div().flex().items_center().gap_1().flex_wrap().child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme.text_muted)
                        .child(format!("{}:", i18n::filter_min_size_label(lang))),
                );
                for (idx, preset) in ["10MB", "100MB", "1GB"].into_iter().enumerate() {
                    let active = self.app.filter_min_size.trim() == preset;
                    size_chips = size_chips.child(
                        Button::new(("flt-size", idx), preset)
                            .compact(true)
                            .variant(if active {
                                ButtonVariant::Primary
                            } else {
                                ButtonVariant::Ghost
                            })
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.app.filter_min_size.trim() == preset {
                                    this.app.filter_min_size.clear();
                                } else {
                                    this.app.filter_min_size = preset.to_owned();
                                }
                                this.app.filter_preview = None;
                                cx.notify();
                            })),
                    );
                }

                let preview_summary = if self.app.filter_preview_busy {
                    Some(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(self.tr("Checking filter…", "Проверка фильтра…"))
                            .into_any_element(),
                    )
                } else if let Some(ref preview) = self.app.filter_preview {
                    if let Some(ref err) = preview.error {
                        Some(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.danger)
                                .child(err.clone())
                                .into_any_element(),
                        )
                    } else {
                        let summary = format!(
                            "{}: {} {} ({})  ·  {}: {}",
                            self.tr("Will delete", "Будет удалено"),
                            preview.will_delete_files,
                            i18n::files_word(lang, preview.will_delete_files),
                            self.size_label(preview.will_delete_bytes),
                            self.tr("Keep", "Останется"),
                            preview.will_keep_files,
                        );
                        Some(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .child(summary)
                                .into_any_element(),
                        )
                    }
                } else {
                    None
                };

                let has_string_filters = !self.app.filter_include.trim().is_empty()
                    || !self.app.filter_exclude.trim().is_empty()
                    || !self.app.filter_min_size.trim().is_empty()
                    || !self.app.filter_max_size.trim().is_empty()
                    || !self.app.filter_older_than.trim().is_empty();

                filter_box = filter_box.child(
                    div()
                        .px(px(10.))
                        .pb(px(10.))
                        .pt_1()
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(include_chips)
                        .child(age_chips)
                        .child(size_chips)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.text_primary)
                                        .child(i18n::prune_empty_label(lang)),
                                )
                                .child(
                                    Switch::new("filter-prune-empty", self.app.prune_empty)
                                        .disabled(busy)
                                        .on_toggle(cx.listener(|this, _, _, cx| {
                                            this.app.prune_empty ^= true;
                                            this.app.filter_preview = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    Button::new(
                                        "filter-preview-btn",
                                        i18n::filter_preview_button(lang),
                                    )
                                    .icon("icons/eye.svg")
                                    .compact(true)
                                    .disabled(busy || self.app.filter_preview_busy || len == 0)
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.app.run_filter_preview();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .when(has_string_filters || self.app.prune_empty, |el| {
                                    el.child(
                                        Button::new(
                                            "filter-clear-btn",
                                            self.tr("Reset", "Сбросить"),
                                        )
                                        .compact(true)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(busy)
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.app.filter_include.clear();
                                                this.app.filter_exclude.clear();
                                                this.app.filter_min_size.clear();
                                                this.app.filter_max_size.clear();
                                                this.app.filter_older_than.clear();
                                                this.app.prune_empty = false;
                                                this.app.filter_preview = None;
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                }),
                        )
                        .children(preview_summary),
                );
            }

            body = body.child(filter_box);
        }

        if !self.app.dry_run && self.app.has_custom_blocked_paths {
            body = body.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(theme.danger_soft)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        svg()
                            .path("icons/shield.svg")
                            .size(px(14.))
                            .text_color(theme.danger),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(theme.danger)
                            .child(self.tr(
                                "Blocked by custom protection rules. Remove blocked items to continue.",
                                "Заблокировано пользовательскими правилами защиты. Уберите эти элементы, чтобы продолжить.",
                            )),
                    ),
            );
        }
        // Irreversible warning banner
        if irreversible {
            body = body.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(theme.danger_soft)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        svg()
                            .path("icons/alert-triangle.svg")
                            .size(px(14.))
                            .text_color(theme.danger),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(theme.danger)
                            .child(if self.app.shred {
                                self.tr(
                                    "Overwrite and delete. Secure erasure is not guaranteed on SSDs.",
                                    "Перезапись и удаление. На SSD полное стирание не гарантируется.",
                                )
                            } else {
                                self.tr(
                                    "Permanent delete: files bypass the Recycle Bin.",
                                    "Безвозвратное удаление: файлы не попадут в корзину.",
                                )
                            }),
                    ),
            );
        }

        if self.app.thread_error().is_some() {
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(self.tr(
                        "Set 1–64 workers or enable Auto in Settings.",
                        "Укажите от 1 до 64 потоков или выберите «Авто» в настройках.",
                    )),
            );
        }
        // Protected-path confirmation
        if !self.app.dry_run && self.app.has_dangerous_paths {
            body = body.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(theme.radius_sm)
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.danger.opacity(0.45))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                svg()
                                    .path("icons/shield.svg")
                                    .size(px(14.))
                                    .text_color(theme.danger),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_primary)
                                    .child(if self.app.danger_confirmed {
                                        self.tr(
                                            "Protected paths approved",
                                            "Защищённые пути подтверждены",
                                        )
                                    } else {
                                        self.tr("Includes protected paths", "Есть защищённые пути")
                                    }),
                            ),
                    )
                    .child(
                        Button::new(
                            "danger-confirm",
                            if self.app.danger_confirmed {
                                self.tr("✓ Revoke", "✓ Отозвать")
                            } else {
                                self.tr("Confirm", "Подтвердить")
                            },
                        )
                        .compact(true)
                        .variant(ButtonVariant::Danger)
                        .disabled(busy || self.app.selection_changed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.verify_queue_click() && !this.app.selection_changed {
                                this.app.danger_confirmed ^= true;
                                cx.notify();
                            }
                        })),
                    ),
            );
        }

        let primary_label = if self.app.dry_run {
            self.tr("Run preview", "Запустить предпросмотр")
        } else if self.app.recycle {
            self.tr("Move to Recycle Bin", "Переместить в корзину")
        } else if self.app.shred {
            self.tr("Shred permanently", "Затереть навсегда")
        } else {
            self.tr("Delete permanently", "Удалить навсегда")
        };

        let primary = Button::new("start-deletion", primary_label)
            .icon(if self.app.dry_run {
                "icons/eye.svg"
            } else if self.app.recycle {
                "icons/folder.svg"
            } else if self.app.shred {
                "icons/flame.svg"
            } else {
                "icons/trash.svg"
            })
            .equal()
            .variant(ButtonVariant::Primary)
            .disabled(!self.can_start())
            .on_click(cx.listener(|this, _, window, cx| {
                this.activate_review(window, cx);
            }));
        let actions = div()
            .flex_none()
            .px_6()
            .pt_2()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(if self.app.dry_run || locked {
                        clear().equal()
                    } else {
                        Button::new(
                            "queue-preview",
                            self.tr("Preview  ·  Ctrl+P", "Проверка  ·  Ctrl+P"),
                        )
                        .equal()
                        .disabled(
                            busy || len == 0
                                || self.app.dry_run
                                || self.app.thread_error().is_some(),
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.on_preview_click(window, cx)),
                        )
                    })
                    .child(if irreversible || locked {
                        primary.pointer_only()
                    } else {
                        primary
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(11.)).text_color(theme.text_muted).child(
                        if locked || self.app.preview_locked {
                            self.tr(
                                "↑ ↓ Select   ·   Del Remove row",
                                "↑ ↓ Строка   ·   Del Убрать",
                            )
                        } else {
                            self.tr(
                                "↑ ↓ Select   ·   Del Remove   ·   M Mode",
                                "↑ ↓ Строка   ·   Del Убрать   ·   M Режим",
                            )
                        },
                    ))
                    .child(KbdBadge::new(if irreversible || locked {
                        "Ctrl+Enter"
                    } else {
                        "Enter"
                    })),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(body)
            .child(actions)
            .into_any_element()
    }
}
