use std::path::Path;

use gpui::{div, prelude::*, px, svg, ClipboardItem, Context, FontWeight};
use zap::settings::Language;

use crate::app::JournalEntry;
use crate::gpui_ui::components::{Button, ButtonVariant, Switch};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n;

struct JournalBatch {
    timestamp: String,
    action: String,
    items: Vec<JournalEntry>,
    errors: usize,
}

fn format_timestamp(raw: &str) -> String {
    // "2026-12-27T15:53:05Z" -> "2026-12-27 · 15:53"
    if raw.get(..16).is_some_and(|prefix| prefix.is_ascii())
        && raw.as_bytes().get(10) == Some(&b'T')
    {
        format!("{} · {}", &raw[..10], &raw[11..16])
    } else {
        raw.to_owned()
    }
}

fn localize_action(action: &str, lang: Language) -> &'static str {
    let ru = lang == Language::Russian;
    match action {
        "recycle" => {
            if ru {
                "Корзина"
            } else {
                "Recycle"
            }
        }
        "shred" => {
            if ru {
                "Затирание"
            } else {
                "Shred"
            }
        }
        _ => {
            if ru {
                "Удаление"
            } else {
                "Delete"
            }
        }
    }
}

fn group_into_batches(entries: Vec<JournalEntry>) -> Vec<JournalBatch> {
    let mut batches: Vec<JournalBatch> = Vec::new();
    for entry in entries {
        // Group entries from the same second and action into one batch.
        let ts_key = entry.timestamp.get(..19).unwrap_or(&entry.timestamp);
        if let Some(last) = batches.last_mut() {
            let last_key = last.timestamp.get(..19).unwrap_or(&last.timestamp);
            if last_key == ts_key && last.action == entry.action {
                if entry.is_error {
                    last.errors += 1;
                }
                last.items.push(entry);
                continue;
            }
        }
        let errors = usize::from(entry.is_error);
        batches.push(JournalBatch {
            timestamp: entry.timestamp.clone(),
            action: entry.action.clone(),
            items: vec![entry],
            errors,
        });
    }
    batches
}

const PAGE: usize = 20;

#[derive(Default)]
pub(super) struct History {
    generation: u64,
    busy: bool,
    clearing: bool,
    batches: Vec<JournalBatch>,
    count: u64,
    page: usize,
    has_entries: bool,
}

impl ZapRootView {
    pub(super) fn reload_history(&mut self, clear: bool, cx: &mut Context<Self>) {
        if self.history.clearing {
            return;
        }
        self.history.generation += 1;
        let generation = self.history.generation;
        self.history.busy = true;
        self.history.clearing = clear;
        self.journal_expanded.clear();
        self.history.page = 0;
        self.journal_scroll = Default::default();
        let errors = self.app.journal_errors_only;
        let search = self.app.journal_search.clone();
        let task = cx.background_executor().spawn(async move {
            if clear {
                zap::journal::clear()?;
            }
            let lines = zap::journal::read_recent(5000)?;
            let has_entries = !lines.is_empty();
            let (count, entries) = crate::app::journal_snapshot(lines, errors, &search);
            Ok::<_, std::io::Error>((count, group_into_batches(entries), has_entries))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if generation != this.history.generation {
                    return;
                }
                this.history.busy = false;
                this.history.clearing = false;
                match result {
                    Ok((count, batches, has_entries)) => {
                        this.history.count = count;
                        this.history.batches = batches;
                        this.history.has_entries = has_entries;
                        if clear {
                            this.notice =
                                Some(this.tr("History cleared", "История очищена").to_owned());
                        }
                    }
                    Err(e) => {
                        this.history.batches.clear();
                        this.history.count = 0;
                        this.history.has_entries = false;
                        this.action_error = Some(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn render_journal(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.app.lang;
        let files = self.history.count;
        let batches = &self.history.batches;
        let has_entries = self.history.has_entries && !self.history.busy;
        let summary_text = if self.history.busy {
            "…".to_owned()
        } else {
            format!("{files} {}", i18n::items_word(lang, files))
        };
        let mut list = div()
            .id("journal-scroll")
            .track_scroll(&self.journal_scroll)
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_6()
            .pb_4()
            .gap_2();

        if self.history.busy || batches.is_empty() {
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_8()
                    .text_size(px(13.))
                    .text_color(theme.text_secondary)
                    .child(if self.history.busy {
                        self.tr("Loading…", "Загрузка…")
                    } else if self.app.journal_errors_only {
                        self.tr("No errors found", "Ошибок нет")
                    } else {
                        i18n::journal_empty(lang)
                    }),
            );
        } else {
            for (batch_idx, batch) in batches
                .iter()
                .enumerate()
                .skip(self.history.page * PAGE)
                .take(PAGE)
            {
                let count = batch.items.len();
                let is_multi = count > 1;
                let expanded = self.journal_expanded.contains(&batch_idx);
                let ok_count = count.saturating_sub(batch.errors);
                let has_err = batch.errors > 0;
                let badge_bg = if has_err {
                    theme.danger_soft
                } else {
                    theme.success_soft
                };
                let badge_fg = if has_err { theme.danger } else { theme.success };
                let status_label = if !is_multi {
                    if has_err {
                        self.tr("Failed", "Ошибка").to_owned()
                    } else {
                        self.tr("Done", "Готово").to_owned()
                    }
                } else if has_err {
                    format!("{ok_count} ok · {} {}", batch.errors, self.tr("err", "ош."))
                } else {
                    format!("{count} {}", i18n::items_word(lang, count as u64))
                };

                let first_path = batch
                    .items
                    .first()
                    .map(|e| e.path.clone())
                    .unwrap_or_default();
                let hover_bg = theme.bg_hover;

                let mut card = div()
                    .id(("journal-batch", batch_idx))
                    .flex_none()
                    .w_full()
                    .rounded(px(12.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col();

                // Header row (clickable to expand/collapse when multi-item)
                let mut header = div()
                    .id(("journal-batch-hdr", batch_idx))
                    .w_full()
                    .px_3()
                    .py(px(9.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .when(is_multi, |el| {
                        el.cursor_pointer()
                            .rounded(px(11.))
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.journal_expanded.remove(&batch_idx) {
                                    this.journal_expanded.insert(batch_idx);
                                }
                                cx.notify();
                            }))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .px(px(7.))
                                            .py(px(2.))
                                            .rounded(px(6.))
                                            .bg(badge_bg)
                                            .text_color(badge_fg)
                                            .text_size(px(11.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(status_label),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.))
                                            .child(
                                                svg()
                                                    .path(match batch.action.as_str() {
                                                        "recycle" => "icons/trash.svg",
                                                        "shred" => "icons/flame.svg",
                                                        _ => "icons/zap.svg",
                                                    })
                                                    .size(px(13.))
                                                    .flex_none()
                                                    .text_color(theme.text_secondary),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.text_primary)
                                                    .child(localize_action(&batch.action, lang)),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .font_family(theme.font_mono.clone())
                                            .text_color(theme.text_muted)
                                            .child(format_timestamp(&batch.timestamp)),
                                    )
                                    .when(is_multi, |el| {
                                        el.child(
                                            svg()
                                                .path(if expanded {
                                                    "icons/chevron-down.svg"
                                                } else {
                                                    "icons/next.svg"
                                                })
                                                .size(px(13.))
                                                .text_color(theme.text_muted),
                                        )
                                    }),
                            ),
                    );

                if !is_multi {
                    let path_for_copy = first_path.clone();
                    let path_for_open = first_path.clone();
                    let has_parent = Path::new(&first_path)
                        .parent()
                        .is_some_and(|p| !p.as_os_str().is_empty());
                    header = header.child(
                        div()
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
                                    .text_size(px(11.5))
                                    .text_color(theme.text_secondary)
                                    .child(first_path),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new(
                                            ("journal-copy", batch_idx),
                                            self.tr("Copy", "Копировать"),
                                        )
                                        .icon("icons/copy.svg")
                                        .compact(true)
                                        .variant(ButtonVariant::Ghost)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    path_for_copy.clone(),
                                                ));
                                                this.notice = Some(
                                                    i18n::copied_label(this.app.lang).to_owned(),
                                                );
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                    .child(
                                        Button::new(
                                            ("journal-open", batch_idx),
                                            self.tr("Folder", "Папка"),
                                        )
                                        .icon("icons/folder.svg")
                                        .compact(true)
                                        .variant(ButtonVariant::Ghost)
                                        .disabled(!has_parent)
                                        .on_click(
                                            cx.listener(move |_, _, _, _| {
                                                if let Some(parent) = Path::new(&path_for_open)
                                                    .parent()
                                                    .filter(|p| !p.as_os_str().is_empty())
                                                {
                                                    let _ =
                                                        std::process::Command::new("explorer.exe")
                                                            .arg(parent)
                                                            .spawn();
                                                }
                                            }),
                                        ),
                                    ),
                            ),
                    );
                } else if !expanded {
                    header = header.child(
                        div()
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
                                    .text_size(px(11.5))
                                    .text_color(theme.text_secondary)
                                    .child(first_path),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(theme.text_muted)
                                    .child(format!("+{} {}", count - 1, self.tr("more", "ещё"))),
                            ),
                    );
                }

                card = card.child(header);

                if is_multi && expanded {
                    let mut items_box = div()
                        .w_full()
                        .border_t_1()
                        .border_color(theme.border_subtle)
                        .px_3()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_1();
                    for (item_idx, item) in batch.items.iter().take(50).enumerate() {
                        let copy_p = item.path.clone();
                        let open_p = item.path.clone();
                        let has_parent = Path::new(&item.path)
                            .parent()
                            .is_some_and(|p| !p.as_os_str().is_empty());
                        items_box =
                            items_box.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .py(px(2.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(theme.font_mono.clone())
                                            .text_size(px(11.))
                                            .text_color(if item.is_error {
                                                theme.danger
                                            } else {
                                                theme.text_secondary
                                            })
                                            .child(item.path.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                Button::new(
                                                    ("j-sub-copy", batch_idx * 100 + item_idx),
                                                    "",
                                                )
                                                .icon("icons/copy.svg")
                                                .compact(true)
                                                .variant(ButtonVariant::Ghost)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(copy_p.clone()),
                                                    );
                                                    this.notice = Some(
                                                        i18n::copied_label(this.app.lang)
                                                            .to_owned(),
                                                    );
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                Button::new(
                                                    ("j-sub-open", batch_idx * 100 + item_idx),
                                                    "",
                                                )
                                                .icon("icons/folder.svg")
                                                .compact(true)
                                                .variant(ButtonVariant::Ghost)
                                                .disabled(!has_parent)
                                                .on_click(cx.listener(move |_, _, _, _| {
                                                    if let Some(parent) = Path::new(&open_p)
                                                        .parent()
                                                        .filter(|p| !p.as_os_str().is_empty())
                                                    {
                                                        let _ = std::process::Command::new(
                                                            "explorer.exe",
                                                        )
                                                        .arg(parent)
                                                        .spawn();
                                                    }
                                                })),
                                            ),
                                    ),
                            );
                    }
                    if count > 50 {
                        items_box = items_box.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.text_muted)
                                .child(format!(
                                    "… +{} {}",
                                    count - 50,
                                    self.tr("more items", "ещё объектов")
                                )),
                        );
                    }
                    card = card.child(items_box);
                }

                list = list.child(card);
            }
        }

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
                            .child(i18n::nav_journal(lang)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.text_secondary)
                                            .child(i18n::journal_errors_only(lang)),
                                    )
                                    .child(
                                        Switch::new(
                                            "journal-errors-only",
                                            self.app.journal_errors_only,
                                        )
                                        .disabled(self.history.clearing)
                                        .on_toggle(
                                            cx.listener(|this, _, _, cx| {
                                                this.app.journal_errors_only ^= true;
                                                this.reload_history(false, cx);
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                Button::new("journal-clear", self.tr("Clear", "Очистить"))
                                    .icon("icons/trash.svg")
                                    .compact(true)
                                    .variant(ButtonVariant::Danger)
                                    .disabled(!has_entries)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reload_history(true, cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .mx_6()
                    .px_3()
                    .py_2()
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
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_secondary)
                            .child(i18n::journal_30d_header(lang)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text_primary)
                            .child(summary_text),
                    ),
            )
            .child(list)
            .when(!self.history.busy && batches.len() > PAGE, |el| {
                let page = self.history.page;
                let pages = batches.len().div_ceil(PAGE);
                el.child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_center()
                        .items_center()
                        .gap_3()
                        .pb_3()
                        .child(
                            Button::new("history-prev", self.tr("Previous", "Назад"))
                                .icon("icons/arrow-left.svg")
                                .compact(true)
                                .disabled(page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.history.page = this.history.page.saturating_sub(1);
                                    this.journal_scroll = Default::default();
                                    cx.notify();
                                })),
                        )
                        .child(format!("{} / {}", page + 1, pages))
                        .child(
                            Button::new("history-next", self.tr("Next", "Далее"))
                                .icon("icons/next.svg")
                                .compact(true)
                                .disabled(page + 1 >= pages)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.history.page += 1;
                                    this.journal_scroll = Default::default();
                                    cx.notify();
                                })),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_filter_keeps_summary_and_recent_order() {
        let ts = humantime::format_rfc3339(std::time::SystemTime::now()).to_string();
        let mut lines = vec![format!("{ts}\tdelete\terror:locked\tfailed")];
        lines.extend((0..510).map(|i| format!("{ts}\tdelete\tok\tfile{i}")));
        let (total, errors) = crate::app::journal_snapshot(lines.clone(), true, "");
        assert_eq!(total, 510);
        assert_eq!(errors.len(), 1);
        let (total, entries) = crate::app::journal_snapshot(lines, false, "");
        assert_eq!(total, 510);
        assert_eq!(entries.len(), 500);
        assert_eq!(entries[0].path, "file509");
        assert_eq!(group_into_batches(entries).len(), 1);
        assert_eq!(format_timestamp("aaaaaaaaaaTaaaaé"), "aaaaaaaaaaTaaaaé");
    }
}
