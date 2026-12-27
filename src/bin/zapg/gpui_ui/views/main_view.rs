use gpui::{div, prelude::*, px, svg, AnyElement, Context, FontWeight};
use zap::parallelism;

use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::controls::Mode;
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n::{self, impact_label};

impl ZapRootView {
    pub fn render_main(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let collecting = self.app.batch_collecting.is_some();
        let drag_color = theme.bg_active;
        let workers = parallelism::worker_count_for(self.app.parsed_threads(), self.app.impact);
        let lang = self.app.lang;
        let current_mode = self.mode();
        let mode_locked = self.app.preview_locked || self.app.report_locked();

        let effect = match current_mode {
            Mode::Preview => self.tr(
                "Counts files and estimates size without deleting anything.",
                "Подсчитывает объекты и размер, ничего не удаляя.",
            ),
            Mode::Recycle => self.tr(
                "Moves items to the Windows Recycle Bin (recoverable).",
                "Перемещает объекты в корзину Windows (можно восстановить).",
            ),
            Mode::Delete => self.tr(
                "Permanent removal bypassing the Recycle Bin. Review before start.",
                "Безвозвратное удаление в обход корзины. Проверка перед запуском.",
            ),
            Mode::Shred => self.tr(
                "Overwrites data before unlinking. Not guaranteed on SSDs.",
                "Перезаписывает данные перед удалением. На SSD без гарантии.",
            ),
        };

        let pinned_recipes: Vec<_> = self
            .app
            .recipes
            .iter()
            .filter(|r| r.pinned)
            .cloned()
            .collect();

        let recipes_section = (!pinned_recipes.is_empty()).then(|| {
            let mut chips = div().flex().items_center().gap_2().flex_wrap();
            for (idx, recipe) in pinned_recipes.into_iter().enumerate() {
                let label = recipe.name.clone();
                chips = chips.child(
                    Button::new(("home-recipe", idx), label)
                        .icon("icons/zap.svg")
                        .compact(true)
                        .disabled(collecting)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.app.apply_recipe(&recipe);
                            cx.notify();
                        })),
                );
            }
            div()
                .flex_none()
                .rounded(px(12.))
                .bg(theme.bg_surface)
                .border_1()
                .border_color(theme.border_subtle)
                .px_4()
                .py_3()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_muted)
                                .child(i18n::nav_recipes(lang)),
                        )
                        .child(
                            Button::new("home-recipes-reload", i18n::recipes_reload(lang))
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .disabled(collecting)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.app.reload_recipes();
                                    cx.notify();
                                })),
                        ),
                )
                .child(chips)
        });

        let mode_tile = |mode: Mode, id: &'static str, icon: &'static str, label: &'static str| {
            let active = current_mode == mode;
            let destructive = matches!(mode, Mode::Delete | Mode::Shred);
            let hover_bg = theme.bg_hover;
            let tile_bg = if active {
                if destructive {
                    theme.danger_soft
                } else {
                    theme.bg_active
                }
            } else {
                theme.bg_base
            };
            let tile_border = if active {
                if destructive {
                    theme.danger.opacity(0.55)
                } else {
                    theme.border_strong
                }
            } else {
                theme.border_subtle
            };
            let fg = if active {
                if destructive {
                    theme.danger
                } else {
                    theme.text_primary
                }
            } else {
                theme.text_secondary
            };
            let icon_fg = if active {
                if destructive {
                    theme.danger
                } else {
                    theme.accent_bg
                }
            } else {
                theme.text_muted
            };

            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .h(px(36.))
                .px_2()
                .rounded(px(8.))
                .border_1()
                .border_color(tile_border)
                .bg(tile_bg)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_size(px(12.5))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(fg)
                .when(!mode_locked && !collecting, |el| {
                    el.cursor_pointer()
                        .hover(move |s| if active { s } else { s.bg(hover_bg) })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(flags) = mode.choose(
                                this.app.is_running(),
                                this.app.preview_locked || this.app.report_locked(),
                            ) {
                                (this.app.dry_run, this.app.recycle, this.app.shred) = flags;
                                this.app.danger_confirmed = false;
                                cx.notify();
                            }
                        }))
                })
                .when(mode_locked || collecting, |el| el.opacity(0.5))
                .child(svg().path(icon).size(px(14.)).text_color(icon_fg))
                .child(label)
        };

        let hover_strip = theme.bg_hover;
        div()
            .id("home-scroll")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_6()
            .pt_4()
            .pb_5()
            .gap_4()
            // Hero dropzone card
            .child(
                div()
                    .flex_1()
                    .min_h(px(290.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(16.))
                    .px_6()
                    .py_6()
                    .rounded(px(16.))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.bg_surface)
                    .id("drop-surface")
                    .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(drag_color))
                    .child(
                        div()
                            .w(px(56.))
                            .h(px(56.))
                            .rounded(px(16.))
                            .bg(theme.bg_base)
                            .border_1()
                            .border_color(theme.border_strong)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("icons/zap.svg")
                                    .size(px(28.))
                                    .text_color(theme.accent_bg),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(20.))
                                    .line_height(px(26.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_primary)
                                    .child(if collecting {
                                        self.tr(
                                            "Reading Explorer selection…",
                                            "Читаем выделение Проводника…",
                                        )
                                    } else if self.app.preview_locked {
                                        self.tr(
                                            "Drop items to preview",
                                            "Перетащите объекты для проверки",
                                        )
                                    } else {
                                        self.tr(
                                            "Drop files or folders to zap",
                                            "Перетащите файлы или папки",
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.text_secondary)
                                    .child(self.tr(
                                        "Everything is reviewed before anything is removed.",
                                        "Перед запуском можно проверить весь список.",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .mt_1()
                            .child(
                                Button::new("pick-files", self.tr("Choose files", "Выбрать файлы"))
                                    .icon("icons/files.svg")
                                    .variant(ButtonVariant::Primary)
                                    .disabled(collecting)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_paths(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new(
                                    "pick-folders",
                                    self.tr("Choose folders", "Выбрать папки"),
                                )
                                .icon("icons/folder.svg")
                                .disabled(collecting)
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.pick_paths(true, window, cx),
                                )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new(
                                    "home-manual",
                                    self.tr("Type path · Ctrl+L", "Ввести путь · Ctrl+L"),
                                )
                                .icon("icons/path.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .disabled(collecting)
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.open_manual(false, window, cx),
                                )),
                            )
                            .child(div().h(px(14.)).w(px(1.)).bg(theme.border_subtle))
                            .child(
                                Button::new(
                                    "home-paste",
                                    self.tr("Paste · Ctrl+V", "Вставить · Ctrl+V"),
                                )
                                .icon("icons/clipboard.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .disabled(collecting)
                                .on_click(cx.listener(
                                    |this, _, window, cx| this.open_manual(true, window, cx),
                                )),
                            ),
                    ),
            )
            .children(recipes_section)
            // Inline 4-mode selector card
            .child(
                div()
                    .flex_none()
                    .rounded(px(14.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .p_4()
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
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text_muted)
                                    .child(self.tr("Deletion mode", "Режим удаления")),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme.text_muted)
                                    .child(self.tr("Press M to switch", "Клавиша M")),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(mode_tile(
                                Mode::Preview,
                                "home-mode-preview",
                                "icons/eye.svg",
                                self.tr("Preview", "Проверка"),
                            ))
                            .child(mode_tile(
                                Mode::Recycle,
                                "home-mode-recycle",
                                "icons/trash.svg",
                                self.tr("Recycle", "Корзина"),
                            ))
                            .child(mode_tile(
                                Mode::Delete,
                                "home-mode-delete",
                                "icons/zap.svg",
                                self.tr("Delete", "Удалить"),
                            ))
                            .child(mode_tile(
                                Mode::Shred,
                                "home-mode-shred",
                                "icons/flame.svg",
                                self.tr("Shred", "Затереть"),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(theme.text_secondary)
                            .child(effect),
                    ),
            )
            // Engine status strip (clickable to jump to Settings)
            .child(
                div()
                    .id("home-engine-strip")
                    .flex_none()
                    .px_3()
                    .py_2()
                    .rounded(px(10.))
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_strip))
                    .on_click(cx.listener(|this, _, window, cx| this.show_settings(window, cx)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .child(format!(
                        "{}  ·  {workers} {}  ·  {}",
                        impact_label(self.app.impact, lang),
                        self.tr("threads", "пот."),
                        if self.app.no_journal {
                            self.tr("Journal off", "Журнал выкл")
                        } else {
                            self.tr("Journal on", "Журнал вкл")
                        }
                    ))
                    .child(
                        div()
                            .text_color(theme.text_secondary)
                            .child(self.tr("Configure ›", "Настроить ›")),
                    ),
            )
            .into_any_element()
    }
}
