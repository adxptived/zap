use gpui::{div, prelude::*, px, svg, uniform_list, AnyElement, Context};
use zap::{path_utils, size as stats};

use crate::gpui_ui::components::{Button, ButtonVariant, KbdBadge, Switch};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n::items_word;

impl ZapRootView {
    pub fn render_queue(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let len = self.app.items.len();
        let size_text = self
            .app
            .total_size
            .lock()
            .ok()
            .and_then(|v| *v)
            .map(stats::format_size)
            .unwrap_or_else(|| self.tr("calculating…", "подсчёт…").to_owned());

        let (mode_label, irreversible) = if self.app.dry_run {
            (self.tr("Preview only", "Только предпросмотр"), false)
        } else if self.app.recycle {
            (self.tr("Recycle Bin", "В корзину"), false)
        } else if self.app.shred {
            (self.tr("Shred", "Затирание"), true)
        } else {
            (self.tr("Quick delete", "Быстрое удаление"), true)
        };

        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p_4()
            .gap_3()
            // Header summary + inline mode switcher
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .font_family(theme.font_mono.clone())
                                    .text_size(px(14.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(format!(
                                        "{len} {} · {size_text}",
                                        items_word(self.app.lang, len as u64)
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(self.tr(
                                        "Review queue before starting",
                                        "Проверьте очередь перед запуском",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("queue-cycle-mode", mode_label)
                                    .variant(if irreversible {
                                        ButtonVariant::Danger
                                    } else {
                                        ButtonVariant::Secondary
                                    })
                                    .compact(true)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.app.dry_run = false;
                                        this.app.cycle_mode();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("queue-preview-toggle", self.tr("Dry", "Тест"))
                                    .variant(if self.app.dry_run {
                                        ButtonVariant::Primary
                                    } else {
                                        ButtonVariant::Ghost
                                    })
                                    .compact(true)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.app.dry_run ^= true;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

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

        // Virtualized list for 10,000+ items
        let selected_idx = self.selected_index;
        let bg_surface = theme.bg_surface;
        let bg_hover = theme.bg_hover;
        let bg_active = theme.bg_active;
        let border_subtle = theme.border_subtle;
        let text_primary = theme.text_primary;
        let text_secondary = theme.text_secondary;
        let text_muted = theme.text_muted;
        let radius_md = theme.radius_md;

        body = body.child(
            div()
                .flex_1()
                .min_h_0()
                .rounded(radius_md)
                .bg(bg_surface)
                .border_1()
                .border_color(border_subtle)
                .p_1()
                .child(
                    uniform_list(
                        "queue-list",
                        len,
                        cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .filter_map(|ix| {
                                    let item = this.app.items.get(ix)?;
                                    let is_sel = selected_idx == Some(ix);
                                    let display_path = path_utils::compact_path(&item.path, 52);
                                    Some(
                                        div()
                                            .id(("q-row", ix))
                                            .h(px(30.))
                                            .px(px(8.))
                                            .rounded(px(6.))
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
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.selected_index = Some(ix);
                                                cx.notify();
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(12.5))
                                                    .text_color(if is_sel {
                                                        text_primary
                                                    } else {
                                                        text_secondary
                                                    })
                                                    .child(display_path),
                                            )
                                            .child(
                                                div()
                                                    .id(("q-rm", ix))
                                                    .size(px(20.))
                                                    .rounded(px(4.))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(bg_hover))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.app.remove_item(ix);
                                                        if this.app.items.is_empty() {
                                                            this.selected_index = None;
                                                        } else if let Some(sel) =
                                                            this.selected_index
                                                        {
                                                            if sel >= this.app.items.len() {
                                                                this.selected_index =
                                                                    Some(this.app.items.len() - 1);
                                                            }
                                                        }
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
                    .size_full(),
                ),
        );

        // Irreversible warning banner
        if irreversible {
            body = body.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(theme.radius_sm)
                    .bg(theme.danger_soft)
                    .border_1()
                    .border_color(theme.danger.opacity(0.3))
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
                                    "Permanent shred: data cannot be recovered.",
                                    "Безвозвратное затирание: восстановление невозможно.",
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

        // Protected-path confirmation
        if self.app.has_dangerous_paths {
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
                                    .text_size(px(12.))
                                    .text_color(theme.text_primary)
                                    .child(self.tr(
                                        "Confirm deletion of protected paths",
                                        "Подтвердить удаление защищённых путей",
                                    )),
                            ),
                    )
                    .child(
                        Switch::new("danger-confirm", self.app.danger_confirmed).on_toggle(
                            cx.listener(|this, _, _, cx| {
                                this.app.danger_confirmed ^= true;
                                cx.notify();
                            }),
                        ),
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

        let primary_variant = if self.app.dry_run || self.app.recycle {
            ButtonVariant::Primary
        } else {
            ButtonVariant::Danger
        };

        // Footer actions
        body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Button::new("clear-queue", self.tr("Clear", "Очистить"))
                                .variant(ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.app.clear_items();
                                    this.selected_index = None;
                                    cx.notify();
                                })),
                        )
                        .child(KbdBadge::new("Esc")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(KbdBadge::new("Enter"))
                        .child(
                            Button::new("start-deletion", primary_label)
                                .variant(primary_variant)
                                .disabled(!self.can_start())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.can_start() {
                                        this.app.start();
                                        cx.notify();
                                    }
                                })),
                        ),
                ),
        )
        .into_any_element()
    }
}
