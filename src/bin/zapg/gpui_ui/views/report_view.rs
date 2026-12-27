//! Windowless-worker result. Only the explicit review action may create a queue.
//! This view cannot delete files, elevate the process or change Explorer settings.
use crate::gpui_ui::components::{Button, ButtonVariant, Select};
use crate::gpui_ui::controls::{file_caption, full_path_display};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::{AppScreen, OpenSelect, ZapRootView};
use crate::i18n;
use gpui::{
    div, prelude::*, px, svg, uniform_list, AnyElement, ClipboardItem, Context, FontWeight,
    ScrollHandle, UniformListScrollHandle, Window,
};
use zap::{
    failure_report::{classify_access_denied_hint, Method, Reason},
    lock_inspector::LockingProcess,
    settings::Language,
};

fn format_locking_process(p: &LockingProcess) -> String {
    if !p.app_name.is_empty() && !p.app_name.eq_ignore_ascii_case(&p.name) && !p.name.is_empty() {
        format!("{} ({}, PID {})", p.app_name, p.name, p.pid)
    } else if !p.name.is_empty() {
        format!("{} (PID {})", p.name, p.pid)
    } else if !p.app_name.is_empty() {
        format!("{} (PID {})", p.app_name, p.pid)
    } else {
        format!("PID {}", p.pid)
    }
}
fn short_reason(reason: Reason, lang: Language) -> &'static str {
    let (en, ru) = match reason {
        Reason::Locked => ("In use", "Заняты"),
        Reason::Denied => ("Denied", "Нет доступа"),
        Reason::Partial => ("Folders", "Папки"),
        Reason::Missing => ("Missing", "Отсутствуют"),
        Reason::Protected => ("Protected", "Защищены"),
        Reason::Other => ("Other", "Прочие"),
    };
    crate::i18n::pick(lang, en, ru)
}
fn reason_icon(reason: Reason) -> &'static str {
    match reason {
        Reason::Locked => "icons/locked.svg",
        Reason::Denied | Reason::Protected => "icons/shield.svg",
        Reason::Partial => "icons/folder.svg",
        Reason::Missing | Reason::Other => "icons/info.svg",
    }
}

impl ZapRootView {
    pub(super) fn change_report_group(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.app.failure_report.is_none() || self.path_detail.is_some() {
            return;
        }
        self.report_rows.next_group(delta);
        self.reset_report_list(window, cx);
    }
    fn reset_report_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.report_scroll = UniformListScrollHandle::new();
        self.open_select = None;
        self.notice = None;
        self.focus.focus(window);
        cx.notify();
    }
    pub(super) fn step_report(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_select == Some(OpenSelect::Failure) {
            self.change_report_group(delta, window, cx);
            return;
        }
        self.report_rows.step(delta);
        self.report_scroll
            .scroll_to_item(self.report_rows.cursor, gpui::ScrollStrategy::Center);
        self.focus.focus(window);
        cx.notify();
    }
    pub(super) fn open_report_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((report, idx)) = self
            .app
            .failure_report
            .as_ref()
            .zip(self.report_rows.selected())
        else {
            return;
        };
        let Some(entry) = report.entries.get(idx) else {
            return;
        };
        self.path_scroll = ScrollHandle::new();
        self.sheet_scroll = ScrollHandle::new();
        self.open_select = None;
        self.path_detail = Some(entry.path_text());
        self.path_copied = false;
        self.focus.focus(window);
        cx.notify();
    }
    pub(super) fn copy_report_selection(&mut self, cx: &mut Context<Self>) {
        let Some(report) = self.app.failure_report.as_ref() else {
            return;
        };
        if self.path_detail.is_some() {
            let Some(path) = self
                .report_rows
                .selected()
                .and_then(|idx| report.entries.get(idx))
                .and_then(|e| e.path.to_str().filter(|p| *p == e.path_text()))
            else {
                return;
            };
            cx.write_to_clipboard(ClipboardItem::new_string(path.to_owned()));
            self.path_copied = true;
        } else {
            let text = if let Some(reason) = self.report_rows.reason() {
                let total = self.report_rows.group_count(report.failed_count());
                let mut out = format!("{}: {total}\n", reason.title(self.app.lang));
                if report.omitted_count() > 0 {
                    out.push_str(&format!(
                        "{}: {} / {total}. {}\n",
                        self.tr("Paths shown", "Подробных записей"),
                        self.report_rows.visible.len(),
                        self.tr(
                            "Limited report. Retry disabled.",
                            "Неполный отчёт. Повтор отключён."
                        )
                    ));
                }
                for &i in &self.report_rows.visible {
                    if let Some(e) = report.entries.get(i) {
                        out.push_str(&format!(
                            "\n{}\n{}\n",
                            e.path_text(),
                            e.description(self.app.lang)
                        ));
                    }
                }
                out
            } else {
                report.text(self.app.lang)
            };
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.notice = Some(self.tr("Report copied", "Отчёт скопирован").to_owned());
        }
        cx.notify();
    }
    pub(super) fn render_report_detail(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self
            .app
            .failure_report
            .as_ref()
            .and_then(|r| self.report_rows.selected().and_then(|i| r.entries.get(i)))
        else {
            return div().into_any_element();
        };
        let reason = entry.reason();
        let lang = self.app.lang;
        let copyable = entry.path.to_str().is_some_and(|p| p == entry.path_text());
        let hint_text = if reason == Reason::Denied {
            classify_access_denied_hint(&entry.path).hint(lang)
        } else {
            reason.hint(lang)
        };
        let lock_section = (!entry.locked_by.is_empty()).then(|| {
            let mut box_el = div()
                .rounded(px(12.))
                .bg(theme.danger_soft)
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.danger)
                        .child(i18n::locked_by_label(lang)),
                );
            for proc_info in &entry.locked_by {
                box_el = box_el.child(
                    div()
                        .font_family(theme.font_mono.clone())
                        .text_size(px(11.5))
                        .text_color(theme.text_primary)
                        .child(format_locking_process(proc_info)),
                );
            }
            box_el
        });
        self.dialog_card(
            theme,
            reason.title(lang),
            div()
                .flex()
                .flex_col()
                .gap_3()
                .child(
                    div()
                        .min_h(px(44.))
                        .text_size(px(13.))
                        .line_height(px(21.))
                        .text_color(theme.text_secondary)
                        .child(hint_text),
                )
                .children(lock_section)
                .child(
                    div()
                        .id("reported-entry")
                        .track_scroll(&self.path_scroll)
                        .max_h(px(226.))
                        .overflow_y_scroll()
                        .rounded(px(15.))
                        .bg(theme.bg_active)
                        .p_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex_none()
                                .font_family(theme.font_mono.clone())
                                .text_size(px(12.5))
                                .child(full_path_display(&entry.path_text())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.5))
                                .text_color(theme.danger)
                                .child(full_path_display(&entry.description(self.app.lang))),
                        ),
                )
                .child(
                    Button::new(
                        "worker-detail-copy",
                        if !copyable {
                            self.tr(
                                "Cannot copy this path losslessly",
                                "Нельзя скопировать без потерь",
                            )
                        } else if self.path_copied {
                            self.tr("✓ Path copied", "✓ Путь скопирован")
                        } else {
                            self.tr("Copy path  ·  Ctrl+C", "Копировать путь  ·  Ctrl+C")
                        },
                    )
                    .disabled(!copyable)
                    .icon("icons/copy.svg")
                    .variant(ButtonVariant::Primary)
                    .on_click(cx.listener(|this, _, _, cx| this.copy_report_selection(cx))),
                )
                .into_any_element(),
            cx,
        )
    }
    pub(super) fn close_report(&mut self, window: &mut Window) {
        self.app.dismiss_report();
        window.remove_window();
    }
    pub(super) fn render_worker_report(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let Some(report) = self.app.failure_report.as_ref() else {
            return div().into_any_element();
        };
        let n = report.failed_count();
        let limited = report.omitted_count() != 0;
        let lang = self.app.lang;
        let method = report.method.title(lang);
        let done = report.succeeded;
        let heading = if done > 0 {
            let verb = match report.method {
                Method::Delete => self.tr("deleted", "удалено"),
                Method::Recycle => self.tr("recycled", "в корзине"),
                Method::Shred => self.tr("overwritten", "затёрто"),
            };
            if lang == Language::Russian {
                format!("{done} {verb} · {n} не удалось")
            } else {
                format!("{done} {verb} · {n} failed")
            }
        } else {
            let title = match report.method {
                Method::Recycle => self.tr("Could not recycle", "Не удалось переместить"),
                Method::Delete => self.tr("Could not delete", "Не удалось удалить"),
                Method::Shred => self.tr("Could not overwrite", "Не удалось затереть"),
            };
            format!("{title} · {n}")
        };
        let summary = if report.skipped == 0 {
            format!("{}: {}", self.tr("Total", "Всего"), report.total)
        } else {
            format!(
                "{}: {}   ·   {}: {}",
                self.tr("Total", "Всего"),
                report.total,
                self.tr("Skipped", "Пропущено"),
                report.skipped
            )
        };
        let mut options = vec![format!("{} · {n}", self.tr("All issues", "Все причины")).into()];
        options.extend(self.report_rows.groups.iter().map(|(reason, count)| {
            gpui::SharedString::from(format!("{} · {count}", reason.title(lang)))
        }));
        let filter = self.report_rows.filter;
        let selected = self.report_rows.selected();
        let group = self
            .report_rows
            .reason()
            .or_else(|| (self.report_rows.groups.len() == 1).then(|| self.report_rows.groups[0].0));
        let advice = group.map_or_else(
            || {
                self.tr(
                    "Select a file to see its full path and what to do next.",
                    "Выберите строку, чтобы увидеть полный путь и решение.",
                )
            },
            |reason| reason.hint(lang),
        );
        let surface = theme.bg_base;
        let active = theme.bg_surface;
        let hover = theme.bg_active;
        let muted = theme.text_secondary;
        let emphasis = theme.danger;
        let danger_soft = theme.danger_soft;
        let divider = theme.border_subtle;
        let list = uniform_list(
            "worker-issues",
            self.report_rows.visible.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|slot| {
                        let &idx = this.report_rows.visible.get(slot)?;
                        let entry = this.app.failure_report.as_ref()?.entries.get(idx)?;
                        let name = file_caption(&entry.name());
                        let shown = entry.path_text();
                        let parent = std::path::Path::new(&shown)
                            .parent()
                            .map(|p| crate::gpui_ui::controls::folder_caption(p, 34))
                            .unwrap_or_default();
                        let reason = this.report_rows.reason_at(idx)?;
                        let caption = reason.title(lang);
                        let is_selected = Some(idx) == selected;
                        let lock_badge = (!entry.locked_by.is_empty()).then(|| {
                            let first = format_locking_process(&entry.locked_by[0]);
                            let extra = entry.locked_by.len().saturating_sub(1);
                            if extra > 0 {
                                format!("{}: {first} +{extra}", i18n::locked_by_label(lang))
                            } else {
                                format!("{}: {first}", i18n::locked_by_label(lang))
                            }
                        });
                        let denied_hint = (reason == Reason::Denied)
                            .then(|| classify_access_denied_hint(&entry.path).hint(lang));
                        Some(
                            div()
                                .id(("worker-issue", idx))
                                .w_full()
                                .h(px(62.))
                                .border_b_1()
                                .border_color(divider)
                                .when(is_selected, |el| el.rounded(px(10.)))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_2()
                                .bg(if is_selected { active } else { surface })
                                .hover(move |s| s.bg(hover))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if this.open_select.take().is_some() {
                                        cx.notify();
                                        return;
                                    }
                                    if this.report_rows.visible.get(slot) == Some(&idx) {
                                        this.report_rows.cursor = slot;
                                        this.open_report_entry(window, cx);
                                    }
                                }))
                                .child(
                                    svg()
                                        .path(reason_icon(reason))
                                        .size(px(16.))
                                        .flex_none()
                                        .text_color(if is_selected { emphasis } else { muted }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(13.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(11.5))
                                                .text_color(muted)
                                                .child(parent),
                                        )
                                        .when_some(lock_badge, |el, badge| {
                                            el.child(
                                                div()
                                                    .mt(px(1.))
                                                    .px(px(6.))
                                                    .py(px(1.))
                                                    .rounded_full()
                                                    .bg(danger_soft)
                                                    .truncate()
                                                    .text_size(px(10.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(emphasis)
                                                    .child(badge),
                                            )
                                        })
                                        .when_some(denied_hint, |el, hint| {
                                            el.child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(10.5))
                                                    .text_color(emphasis)
                                                    .child(hint),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .w(px(136.))
                                        .flex_none()
                                        .text_right()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(if is_selected { emphasis } else { muted })
                                        .child(caption),
                                )
                                .child(
                                    svg().path("icons/next.svg").size(px(14.)).text_color(muted),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(self.report_scroll.clone())
        .size_full();
        let mut bar = div()
            .flex_none()
            .w_full()
            .flex()
            .h(px(5.))
            .rounded_full()
            .overflow_hidden()
            .bg(theme.bg_active);
        for (value, color) in [
            (done, theme.success),
            (n, theme.danger),
            (report.skipped, theme.text_muted),
        ] {
            if value > 0 {
                let share = (value as f64 / report.total.max(1) as f64).clamp(0., 1.) as f32;
                bar = bar.child(
                    div()
                        .flex_none()
                        .h_full()
                        .w(gpui::relative(share))
                        .bg(color.opacity(0.76)),
                );
            }
        }
        let mut filters = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Select::new(
                    "worker-reasons",
                    options,
                    filter,
                    self.open_select == Some(OpenSelect::Failure),
                )
                .on_toggle(cx.listener(|this, _, _, cx| {
                    this.open_select = if this.open_select == Some(OpenSelect::Failure) {
                        None
                    } else {
                        Some(OpenSelect::Failure)
                    };
                    cx.notify();
                }))
                .on_select(cx.listener(|this, idx, window, cx| {
                    this.report_rows.select_group(*idx);
                    this.reset_report_list(window, cx);
                })),
            );
        if filter == 0 {
            // Show the most frequent reasons without hiding the remaining groups
            // or changing their keyboard/dropdown order.
            let mut top = self
                .report_rows
                .groups
                .iter()
                .copied()
                .enumerate()
                .collect::<Vec<_>>();
            top.sort_by_key(|(_, (_, n))| std::cmp::Reverse(*n));
            for (position, (group_index, (reason, count))) in top.into_iter().take(2).enumerate() {
                filters = filters.child(
                    Button::new(
                        ("worker-quick", position),
                        format!("{} · {count}", short_reason(reason, lang)),
                    )
                    .compact(true)
                    .icon(reason_icon(reason))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.report_rows.select_group(group_index + 1);
                        this.reset_report_list(window, cx);
                    })),
                );
            }
        } else {
            filters = filters.child(
                Button::new("worker-all", self.tr("Clear filter", "Сбросить фильтр"))
                    .compact(true)
                    .variant(ButtonVariant::Ghost)
                    .icon("icons/x.svg")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.report_rows.select_group(0);
                        this.reset_report_list(window, cx);
                    })),
            );
        }
        let heading_size = if heading.chars().count() > 30 {
            22.
        } else {
            26.
        };
        let mut content = div().id("report-body").track_scroll(&self.result_scroll)
            .overflow_y_scroll().flex_1().min_h_0().px_6().pt_2().pb_2().flex().flex_col().gap_3()
            .child(div().flex_none().flex().items_center().justify_between()
                .child(div().flex().gap_2().items_center().text_size(px(12.)).text_color(theme.text_secondary)
                    .child(svg().path("icons/report.svg").size(px(15.)).text_color(theme.success))
                    .child(format!("{}  /  {method}", self.tr("Report", "Отчёт"))))
                .child(Button::new("worker-copy", if filter==0 {self.tr("Copy report","Копировать отчёт")}
                    else{self.tr("Copy group","Копировать группу")})
                    .compact(true).icon("icons/copy.svg").variant(ButtonVariant::Ghost)
                    .on_click(cx.listener(|this,_,_,cx|this.copy_report_selection(cx)))))
            .child(div().flex_none().flex().flex_col().gap_2()
                .child(div().text_size(px(heading_size)).line_height(px(32.))
                    .font_weight(gpui::FontWeight::SEMIBOLD).child(heading))
                .child(bar)
                .child(div().flex().items_center().justify_between().gap_3().flex_wrap()
                    .text_size(px(12.)).text_color(theme.text_secondary)
                    .child(div().flex().items_center().gap_1()
                        .child(div().size(px(6.)).rounded_full().bg(theme.success))
                        .child(format!("{}: {done}",self.tr("Done","Готово"))))
                    .child(div().flex().items_center().gap_1()
                        .child(div().size(px(6.)).rounded_full().bg(theme.danger))
                        .child(format!("{}: {n}",self.tr("Failed","Ошибки"))))
                    .child(summary)))
            .child(filters)
            .child(div().flex_none().text_size(px(12.5)).line_height(px(18.))
                .text_color(theme.text_secondary).child(advice))
            .child(div().flex_1().min_h(px(108.)).border_t_1().border_color(theme.border_subtle)
                .child(if self.report_rows.visible.is_empty() {
                    div().size_full().p_3().flex().items_center().justify_center()
                        .text_size(px(13.)).text_color(theme.text_secondary)
                        .child(self.tr("Only totals are available. No path details were retained.",
                            "Доступны только счётчики. Подробные записи для этой выборки не сохранены."
                        )).into_any_element()
                } else {list.into_any_element()}));
        let candidates = if limited {
            0
        } else {
            self.report_rows.candidates
        };
        let has_locked = self
            .report_rows
            .groups
            .iter()
            .any(|(reason, count)| *reason == Reason::Locked && *count > 0);
        let mut recovery_tools = div().flex_none().flex().items_center().flex_wrap().gap_2();
        if has_locked || self.app.lock_watch_active {
            recovery_tools = recovery_tools.child(
                Button::new(
                    "worker-watch-locks",
                    if self.app.lock_watch_active {
                        i18n::stop_watching(lang)
                    } else {
                        i18n::watch_and_retry(lang)
                    },
                )
                .compact(true)
                .icon("icons/locked.svg")
                .variant(if self.app.lock_watch_active {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Secondary
                })
                .disabled(!self.app.lock_watch_active && (limited || candidates == 0))
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.app.lock_watch_active {
                        this.app.stop_lock_watch();
                    } else {
                        this.app.start_lock_watch();
                    }
                    cx.notify();
                })),
            );
        }
        recovery_tools = recovery_tools.child(
            Button::new("worker-schedule-reboot", i18n::schedule_on_reboot(lang))
                .compact(true)
                .variant(ButtonVariant::Ghost)
                .disabled(limited || candidates == 0)
                .on_click(cx.listener(|this, _, _, cx| {
                    let lang = this.app.lang;
                    let (ok, err) = this.app.schedule_failed_on_reboot();
                    this.notice = Some(i18n::scheduled_on_reboot_summary(lang, ok, err));
                    cx.notify();
                })),
        );
        if self.app.lock_watch_active && self.app.lock_watch_unlocked.is_empty() {
            recovery_tools = recovery_tools.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.text_secondary)
                    .child(i18n::watching_locks(lang)),
            );
        }
        content = content.child(recovery_tools);
        if !self.app.lock_watch_unlocked.is_empty() {
            let unlocked_count = self.app.lock_watch_unlocked.len();
            content = content.child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .rounded(px(12.))
                    .bg(theme.success_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .text_color(theme.success)
                            .child(if lang == Language::Russian {
                                format!("Освободились файлы: {unlocked_count}")
                            } else {
                                format!("Files unlocked: {unlocked_count}")
                            }),
                    )
                    .child(
                        Button::new(
                            "worker-retry-unlocked",
                            self.tr("Retry unlocked", "Повторить освобождённые"),
                        )
                        .compact(true)
                        .variant(ButtonVariant::Primary)
                        .disabled(limited || candidates == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.app.stop_lock_watch();
                            this.focus.focus(window);
                            this.open_select = None;
                            this.notice = None;
                            if this.app.review_report_failures() {
                                this.selected_index = Some(0);
                                this.review_scroll = ScrollHandle::new();
                                this.queue_scroll = UniformListScrollHandle::new();
                            }
                            cx.notify();
                        })),
                    ),
            );
        }
        if let Some(ref timings) = self.app.last_timings {
            let expanded = self.timings_expanded;
            let summary_line = i18n::timings_summary(
                lang,
                timings.scan_ms,
                timings.delete_ms,
                timings.total_ms,
                &timings.profile_label,
            );
            content = content.child(
                div()
                    .flex_none()
                    .rounded(px(10.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("report-timings-toggle")
                            .px_3()
                            .py(px(6.))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.timings_expanded ^= true;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text_secondary)
                                    .child(i18n::timings_label(lang)),
                            )
                            .child(
                                svg()
                                    .path(if expanded {
                                        "icons/chevron-down.svg"
                                    } else {
                                        "icons/next.svg"
                                    })
                                    .size(px(12.))
                                    .text_color(theme.text_muted),
                            ),
                    )
                    .when(expanded, |el| {
                        el.child(
                            div()
                                .px_3()
                                .pb_2()
                                .font_family(theme.font_mono.clone())
                                .text_size(px(11.5))
                                .text_color(theme.text_primary)
                                .child(summary_line),
                        )
                    }),
            );
        }
        if let Some(message) = &self.app.report_status {
            content = content.child(
                div()
                    .flex_none()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(message.clone()),
            );
        }
        let mut controls = div().flex_none().flex().items_center().gap_2().child(
            Button::new("worker-done", self.tr("Close", "Закрыть"))
                .variant(if candidates > 0 {
                    ButtonVariant::Ghost
                } else {
                    ButtonVariant::Primary
                })
                .on_click(cx.listener(|this, _, window, _| this.close_report(window))),
        );
        if candidates > 0 {
            controls = controls.child(
                Button::new(
                    "worker-review",
                    format!("{} · {candidates}", self.tr("Review", "Проверить")),
                )
                .variant(ButtonVariant::Primary)
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.current_screen() != AppScreen::WorkerReport
                        || this.path_detail.is_some()
                        || this
                            .app
                            .failure_report
                            .as_ref()
                            .is_none_or(|r| r.omitted_count() != 0)
                    {
                        return;
                    }
                    this.focus.focus(window);
                    this.open_select = None;
                    this.notice = None;
                    if this.app.review_report_failures() {
                        this.selected_index = Some(0);
                        this.review_scroll = ScrollHandle::new();
                        this.queue_scroll = UniformListScrollHandle::new();
                    }
                    cx.notify();
                })),
            );
        }
        let guidance = if limited {
            let retained = report.entries.len();
            let mut line = if lang == zap::settings::Language::Russian {
                format!("Подробно: {retained} из {n} ошибок. Повтор отключён.")
            } else {
                format!("Details for {retained} of {n} errors. Retry disabled.")
            };
            if filter != 0 {
                line.push_str(&format!(
                    " {}: {} / {}.",
                    self.tr("Group", "В группе"),
                    self.report_rows.visible.len(),
                    self.report_rows.group_count(n)
                ));
            }
            line
        } else if candidates > 0 {
            self.tr(
                "Only unchanged individual files across all groups. Review deletes nothing.",
                "Из всех групп проверим только неизменённые файлы. Без удаления.",
            )
            .to_owned()
        } else {
            self.tr(
                "Retry unavailable: no verified files. Select the remaining files again.",
                "Повтор недоступен: нет проверенных файлов. Выберите оставшиеся файлы заново.",
            )
            .to_owned()
        };
        let keys = if self.report_rows.visible.is_empty() {
            self.tr(
                "← → Reason   ·   Ctrl+C Copy",
                "← → Причина   ·   Ctrl+C Копия",
            )
        } else {
            self.tr(
                "← → Reason   ·   ↑ ↓ Row   ·   F2 Details   ·   Ctrl+C Copy",
                "← → Причина   ·   ↑ ↓ Строка   ·   F2 Детали   ·   Ctrl+C Копия",
            )
        };
        let footer = div()
            .flex_none()
            .px_6()
            .pb_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .child(keys)
                    .when(!self.report_rows.visible.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_none()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!(
                                    "{} / {}",
                                    self.report_rows.cursor + 1,
                                    self.report_rows.visible.len()
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                svg()
                                    .path(if candidates == 0 {
                                        "icons/info.svg"
                                    } else {
                                        "icons/shield.svg"
                                    })
                                    .size(px(15.))
                                    .mt(px(2.))
                                    .flex_none()
                                    .text_color(theme.text_muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(theme.text_secondary)
                                    .child(guidance),
                            ),
                    )
                    .child(controls),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(content)
            .child(footer)
            .into_any_element()
    }
}
