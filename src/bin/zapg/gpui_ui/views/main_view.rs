use gpui::{div, prelude::*, px, svg, AnyElement, Context};
use zap::parallelism;

use crate::gpui_ui::components::{Button, ButtonVariant, KbdBadge};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;

impl ZapRootView {
    pub fn render_main(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (mode_name, mode_icon, mode_desc, irreversible) = if self.app.recycle {
            (
                self.tr("Recycle Bin", "В корзину"),
                "icons/trash.svg",
                self.tr(
                    "Items will be moved to the Windows Recycle Bin.",
                    "Объекты будут перемещены в корзину Windows.",
                ),
                false,
            )
        } else if self.app.shred {
            (
                self.tr("Shred", "Затирание"),
                "icons/flame.svg",
                self.tr(
                    "Files will be overwritten and permanently erased.",
                    "Файлы будут перезаписаны и удалены безвозвратно.",
                ),
                true,
            )
        } else {
            (
                self.tr("Quick delete", "Быстрое удаление"),
                "icons/zap.svg",
                self.tr(
                    "Items will be permanently deleted without Recycle Bin.",
                    "Объекты будут удалены навсегда минуя корзину.",
                ),
                true,
            )
        };

        let workers = parallelism::worker_count_for(self.app.parsed_threads(), self.app.impact);

        let drop_border = if self.drag_over {
            theme.border_strong
        } else {
            theme.border_subtle
        };
        let drop_bg = if self.drag_over {
            theme.bg_hover
        } else {
            theme.bg_surface
        };

        div()
            .flex_1()
            .flex()
            .flex_col()
            .justify_between()
            .p_4()
            .gap_3()
            // Top bar: header + Settings button
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(self.tr("Drop targets", "Перетащите объекты")),
                            )
                            .child(div().text_size(px(12.)).text_color(theme.text_muted).child(
                                self.tr(
                                    "Files or folders to remove",
                                    "Файлы или папки для удаления",
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(KbdBadge::new("Ctrl+,"))
                            .child(
                                Button::new("open-settings", "")
                                    .variant(ButtonVariant::Secondary)
                                    .icon("icons/settings.svg")
                                    .compact(true)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_select = None;
                                        this.app.open_settings();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Center drop zone
            .child(
                div()
                    .flex_1()
                    .rounded(theme.radius_lg)
                    .border_1()
                    .border_dashed()
                    .border_color(drop_border)
                    .bg(drop_bg)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .p_5()
                    .gap_4()
                    .child(
                        div()
                            .size(px(40.))
                            .rounded(theme.radius_md)
                            .bg(theme.bg_base)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(svg().path(mode_icon).size(px(18.)).text_color(
                                if irreversible {
                                    theme.danger
                                } else {
                                    theme.text_primary
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.text_primary)
                                    .child(self.tr(
                                        "Drop files or folders here",
                                        "Перетащите сюда файлы или папки",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(theme.text_secondary)
                                    .child(mode_desc),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("pick-files", self.tr("Choose files", "Выбрать файлы"))
                                    .variant(ButtonVariant::Primary)
                                    .icon("icons/file.svg")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.pick_paths(false, cx);
                                    })),
                            )
                            .child(
                                Button::new(
                                    "pick-folders",
                                    self.tr("Choose folders", "Выбрать папки"),
                                )
                                .variant(ButtonVariant::Secondary)
                                .icon("icons/folder.svg")
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.pick_paths(true, cx);
                                    },
                                )),
                            ),
                    ),
            )
            // Bottom status bar (replaces Close button)
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("mode-badge")
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(theme.radius_sm)
                            .bg(if irreversible {
                                theme.danger_soft
                            } else {
                                theme.bg_surface
                            })
                            .border_1()
                            .border_color(if irreversible {
                                theme.danger.opacity(0.35)
                            } else {
                                theme.border_subtle
                            })
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .hover(|s| s.border_color(theme.border_strong))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.app.cycle_mode();
                                cx.notify();
                            }))
                            .child(div().size(px(6.)).rounded_full().bg(if irreversible {
                                theme.danger
                            } else {
                                theme.text_secondary
                            }))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(if irreversible {
                                        theme.danger
                                    } else {
                                        theme.text_primary
                                    })
                                    .child(mode_name),
                            )
                            .child(KbdBadge::new("M")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .font_family(theme.font_mono.clone())
                            .text_size(px(11.))
                            .text_color(theme.text_muted)
                            .child(format!(
                                "{} {} · {}",
                                workers,
                                self.tr("thr", "пот."),
                                if self.app.no_journal {
                                    self.tr("no log", "без журн.")
                                } else {
                                    self.tr("journal", "журнал")
                                }
                            )),
                    ),
            )
            .into_any_element()
    }
}
