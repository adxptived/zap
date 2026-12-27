use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight};

use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::controls::Mode;
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::ZapRootView;
use crate::i18n;

impl ZapRootView {
    pub fn render_main(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let collecting = self.app.batch_collecting.is_some();
        let drag_color = theme.bg_active;

        let lang = self.app.lang;
        let current_mode = self.mode();

        let effect = match current_mode {
            Mode::Preview => self.tr(
                "Counts files and estimates size without deleting anything.",
                "Подсчитывает объекты и размер, ничего не удаляя.",
            ),
            Mode::Recycle => self.tr(
                "Moves items to the Windows Recycle Bin (recoverable).",
                "Файлы можно будет восстановить из корзины.",
            ),
            Mode::Delete => self.tr(
                "Files will be deleted permanently, bypassing the Recycle Bin.",
                "Файлы будут удалены навсегда, минуя корзину.",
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
                                .icon("icons/refresh.svg")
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
            .pb_5()
            .gap_4()
            .child(
                div()
                    .id("drop-surface")
                    .flex_1()
                    .min_h(px(360.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(16.))
                    .rounded(px(16.))
                    .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| style.bg(drag_color))
                    .child(
                        gpui::img(gpui::ImageSource::Resource(gpui::Resource::Embedded(
                            "folder.png".into(),
                        )))
                        .w(px(234.))
                        .h(px(157.))
                        .flex_none(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(28.))
                                    .line_height(px(36.))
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
                                            "What would you like to delete?",
                                            "Что хотите удалить?",
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(theme.text_secondary)
                                    .child(self.tr(
                                        "Drop files or folders here to review them.",
                                        "Перетащите сюда файлы или папки для проверки.",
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
                                    .icon("icons/file.svg")
                                    .large()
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
                                .large()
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
                                Button::new("home-manual", self.tr("Enter path", "Ввести путь"))
                                    .icon("icons/path.svg")
                                    .compact(true)
                                    .variant(ButtonVariant::Ghost)
                                    .disabled(collecting)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_manual(false, window, cx)
                                    })),
                            )
                            .child(div().h(px(14.)).w(px(1.)).bg(theme.border_subtle))
                            .child(
                                Button::new("home-paste", self.tr("Paste", "Вставить"))
                                    .icon("icons/clipboard.svg")
                                    .compact(true)
                                    .variant(ButtonVariant::Ghost)
                                    .disabled(collecting)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_manual(true, window, cx)
                                    })),
                            ),
                    ),
            )
            .children(recipes_section)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(15.))
                    .bg(theme.bg_surface)
                    .p_4()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(
                                        gpui::svg()
                                            .path(match current_mode {
                                                Mode::Preview => "icons/eye.svg",
                                                Mode::Recycle => "icons/trash.svg",
                                                Mode::Delete => "icons/zap.svg",
                                                Mode::Shred => "icons/flame.svg",
                                            })
                                            .size(px(15.))
                                            .flex_none()
                                            .text_color(
                                                if matches!(
                                                    current_mode,
                                                    Mode::Delete | Mode::Shred
                                                ) {
                                                    theme.danger
                                                } else {
                                                    theme.text_secondary
                                                },
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(self.tr("Current mode", "Режим работы")),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(
                                        if matches!(current_mode, Mode::Delete | Mode::Shred) {
                                            theme.danger
                                        } else {
                                            theme.text_secondary
                                        },
                                    )
                                    .child(effect),
                            ),
                    )
                    .child(self.mode_control(theme, cx).disabled(
                        collecting
                            || self.app.preview_locked
                            || self.app.report_locked()
                            || self.app.is_running(),
                    )),
            )
            .into_any_element()
    }
}
