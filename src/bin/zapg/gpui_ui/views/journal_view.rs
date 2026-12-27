use std::path::Path;

use gpui::{div, prelude::*, px, ClipboardItem, Context, FontWeight};

use crate::gpui_ui::components::{Button, ButtonVariant, Switch};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n;

impl ZapRootView {
    pub fn render_journal(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.app.lang;
        let (bytes_30d, files_30d) = self.app.journal_30d_summary();
        let entries = self.app.load_journal_entries();

        let summary_text = if bytes_30d > 0 {
            format!(
                "{files_30d} {}  ·  {}",
                i18n::items_word(lang, files_30d),
                self.size_label(bytes_30d)
            )
        } else {
            format!("{files_30d} {}", i18n::items_word(lang, files_30d))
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

        if entries.is_empty() {
            list = list.child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .py_8()
                    .text_size(px(13.))
                    .text_color(theme.text_secondary)
                    .child(i18n::journal_empty(lang)),
            );
        } else {
            for (idx, entry) in entries.into_iter().enumerate() {
                let path_for_copy = entry.path.clone();
                let path_for_open = entry.path.clone();
                let has_parent = Path::new(&entry.path)
                    .parent()
                    .is_some_and(|p| !p.as_os_str().is_empty());
                let badge_bg = if entry.is_error {
                    theme.danger_soft
                } else {
                    theme.success_soft
                };
                let badge_fg = if entry.is_error {
                    theme.danger
                } else {
                    theme.success
                };

                list =
                    list.child(
                        div()
                            .id(("journal-row", idx))
                            .flex_none()
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(px(12.))
                            .bg(theme.bg_surface)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .flex_col()
                            .gap_1()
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
                                                    .py(px(1.5))
                                                    .rounded_full()
                                                    .bg(badge_bg)
                                                    .text_color(badge_fg)
                                                    .text_size(px(11.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(entry.outcome),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.text_primary)
                                                    .child(entry.action),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(theme.text_muted)
                                            .child(entry.timestamp),
                                    ),
                            )
                            .child(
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
                                            .child(entry.path),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                Button::new(
                                                    ("journal-copy", idx),
                                                    self.tr("Copy", "Копировать"),
                                                )
                                                .icon("icons/copy.svg")
                                                .compact(true)
                                                .variant(ButtonVariant::Ghost)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(
                                                            path_for_copy.clone(),
                                                        ),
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
                                                    ("journal-open", idx),
                                                    self.tr("Folder", "Папка"),
                                                )
                                                .icon("icons/folder.svg")
                                                .compact(true)
                                                .variant(ButtonVariant::Ghost)
                                                .disabled(!has_parent)
                                                .on_click(cx.listener(move |_, _, _, _| {
                                                    if let Some(parent) = Path::new(&path_for_open)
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
                            ),
                    );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex_none()
                    .px_6()
                    .pt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new("journal-back", self.tr("Back", "Назад"))
                            .variant(ButtonVariant::Ghost)
                            .icon("icons/arrow-left.svg")
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| this.close_extra_screen(cx))),
                    ),
            )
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
                            .text_size(px(26.))
                            .line_height(px(32.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(i18n::nav_journal(lang)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text_secondary)
                                    .child(i18n::journal_errors_only(lang)),
                            )
                            .child(
                                Switch::new("journal-errors-only", self.app.journal_errors_only)
                                    .on_toggle(cx.listener(|this, _, _, cx| {
                                        this.app.journal_errors_only ^= true;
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
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text_primary)
                            .child(i18n::journal_30d_header(lang)),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.text_secondary)
                            .child(summary_text),
                    ),
            )
            .child(list)
    }
}
