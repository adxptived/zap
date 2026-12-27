use gpui::{div, prelude::*, px, svg, AnyElement, Context, FontWeight};
use zap::parallelism;

use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n;

impl ZapRootView {
    pub fn render_main(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let collecting = self.app.batch_collecting.is_some();
        let drag_color = theme.bg_active;
        let workers = parallelism::worker_count_for(self.app.parsed_threads(), self.app.impact);
        let mut illustration = div().relative().flex_none().w(px(120.)).h(px(86.));
        for (path, color) in [
            ("icons/drop-back.svg", theme.success),
            ("icons/drop-paper.svg", theme.bg_surface),
            ("icons/drop-lines.svg", theme.text_secondary),
            ("icons/drop-front.svg", theme.accent_bg),
            ("icons/drop-mark.svg", theme.accent_fg),
        ] {
            illustration = illustration.child(
                svg()
                    .path(path)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .text_color(color),
            );
        }
        let operation = if self.app.preview_locked {
            self.tr("Preview only", "Только проверка")
        } else {
            self.tr("New operation", "Новая операция")
        };
        let effect = if self.app.dry_run {
            self.tr("Files stay in place.", "Файлы останутся на месте.")
        } else if self.app.recycle {
            self.tr(
                "Move to the Windows Recycle Bin.",
                "Перемещение в корзину Windows.",
            )
        } else if self.app.shred {
            self.tr(
                "Overwrite, then delete. Not guaranteed on SSDs.",
                "Перезапись и удаление. На SSD без гарантии.",
            )
        } else {
            self.tr(
                "Permanent removal, bypassing the Recycle Bin.",
                "Безвозвратное удаление в обход корзины.",
            )
        };
        let lang = self.app.lang;
        let pinned_recipes: Vec<_> = self
            .app
            .recipes
            .iter()
            .filter(|r| r.pinned)
            .cloned()
            .collect();
        let tools_row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Button::new("home-sweep", i18n::nav_sweep(lang))
                    .icon("icons/folder.svg")
                    .equal()
                    .compact(true)
                    .disabled(collecting)
                    .on_click(cx.listener(|this, _, _, cx| this.open_sweep(cx))),
            )
            .child(
                Button::new("home-journal", i18n::nav_journal(lang))
                    .icon("icons/report.svg")
                    .equal()
                    .compact(true)
                    .disabled(collecting)
                    .on_click(cx.listener(|this, _, _, cx| this.open_journal(cx))),
            );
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
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.text_secondary)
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
        div()
            .id("home-scroll")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .px_6()
            .pt_4()
            .pb_4()
            .gap_4()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(32.))
                                    .h(px(32.))
                                    .rounded(px(9.))
                                    .bg(theme.bg_surface)
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path("icons/zap.svg")
                                            .size(px(18.))
                                            .text_color(theme.accent_bg),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .line_height(px(30.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(operation),
                            ),
                    )
                    .child(
                        Button::new("open-settings", self.tr("Settings", "Настройки"))
                            .compact(true)
                            .variant(ButtonVariant::Ghost)
                            .icon("icons/settings.svg")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.show_settings(window, cx)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(296.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .px_6()
                    .py_4()
                    .rounded(px(18.))
                    .border_1()
                    .border_color(theme.border_subtle)
                    .bg(theme.bg_surface)
                    .id("drop-surface")
                    .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(drag_color))
                    .child(illustration)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(19.))
                                    .line_height(px(26.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(if collecting {
                                        self.tr(
                                            "Reading Explorer selection…",
                                            "Читаем выделение Проводника…",
                                        )
                                    } else {
                                        self.tr(
                                            "Drop files or folders here",
                                            "Перетащите файлы или папки",
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.text_secondary)
                                    .child(self.tr(
                                        "You can review everything before starting.",
                                        "До запуска можно проверить весь список.",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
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
            .child(tools_row)
            .children(recipes_section)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.tr("Mode", "Режим")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(theme.text_secondary)
                                    .child(effect),
                            ),
                    )
                    .child(self.mode_control(theme, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .flex_wrap()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .pt_3()
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .child(format!(
                        "{}: {workers}  ·  {}",
                        self.tr("Workers", "Потоки"),
                        if self.app.no_journal {
                            self.tr("No journal", "Без журнала")
                        } else {
                            self.tr("Journal on", "Журнал включён")
                        }
                    ))
                    .child(self.tr(
                        "Ctrl+O  Files    ·    Ctrl+Shift+O  Folders",
                        "Ctrl+O  Файлы    ·    Ctrl+Shift+O  Папки",
                    )),
            )
            .into_any_element()
    }
}
