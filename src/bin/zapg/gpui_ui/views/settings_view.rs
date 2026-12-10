use gpui::{div, prelude::*, px, AnyElement, Context, SharedString};
use zap::{
    parallelism::{self, Impact},
    settings::{DefaultMode, Language, MenuLayout},
};

use crate::app::Screen;
use crate::gpui_ui::components::{
    Button, ButtonVariant, KbdBadge, SegmentedControl, Select, SettingRow, Stepper, Switch,
};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::{OpenSelect, ZapRootView};
use crate::i18n::{impact_label, language_label, mode_label};

fn section_card(theme: &Theme, title: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    let mut card = div()
        .w_full()
        .rounded(theme.radius_md)
        .bg(theme.bg_surface)
        .border_1()
        .border_color(theme.border_subtle)
        .flex()
        .flex_col();

    let count = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        let mut wrapper = div().w_full().child(row);
        if idx + 1 < count {
            wrapper = wrapper.border_b_1().border_color(theme.border_subtle);
        }
        card = card.child(wrapper);
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .px(px(4.))
                .text_size(px(11.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text_muted)
                .child(title.to_uppercase()),
        )
        .child(card)
        .into_any_element()
}

impl ZapRootView {
    pub fn render_settings(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let draft = &self.app.settings_draft;
        let lang = self.app.lang;

        let lang_options: Vec<SharedString> =
            [Language::Auto, Language::English, Language::Russian]
                .into_iter()
                .map(|l| SharedString::from(language_label(l, lang)))
                .collect();
        let lang_selected = match draft.language {
            Language::Auto => 0,
            Language::English => 1,
            Language::Russian => 2,
        };

        let mode_options: Vec<SharedString> = [
            DefaultMode::Delete,
            DefaultMode::Recycle,
            DefaultMode::Shred,
        ]
        .into_iter()
        .map(|m| SharedString::from(mode_label(m, lang)))
        .collect();
        let mode_selected = match draft.default_mode {
            DefaultMode::Delete => 0,
            DefaultMode::Recycle => 1,
            DefaultMode::Shred => 2,
        };

        let impact_options: Vec<SharedString> = [Impact::Low, Impact::Balanced, Impact::Fast]
            .into_iter()
            .map(|i| SharedString::from(impact_label(i, lang)))
            .collect();
        let impact_selected = match draft.impact {
            Impact::Low => 0,
            Impact::Balanced => 1,
            Impact::Fast => 2,
        };

        let auto_threads = draft.threads.is_none();
        let thread_count = parallelism::worker_count_for(draft.threads, draft.impact);

        let general_card = section_card(
            theme,
            self.tr("General", "Основные"),
            vec![
                SettingRow::new(
                    self.tr("Language", "Язык"),
                    Select::new(
                        "select-lang",
                        lang_options,
                        lang_selected,
                        self.open_select == Some(OpenSelect::Language),
                    )
                    .on_toggle(cx.listener(|this, _, _, cx| {
                        this.open_select = if this.open_select == Some(OpenSelect::Language) {
                            None
                        } else {
                            Some(OpenSelect::Language)
                        };
                        cx.notify();
                    }))
                    .on_select(cx.listener(|this, idx, _, cx| {
                        this.toggle_language(*idx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Default mode", "Режим по умолчанию"),
                    Select::new(
                        "select-mode",
                        mode_options,
                        mode_selected,
                        self.open_select == Some(OpenSelect::DefaultMode),
                    )
                    .on_toggle(cx.listener(|this, _, _, cx| {
                        this.open_select = if this.open_select == Some(OpenSelect::DefaultMode) {
                            None
                        } else {
                            Some(OpenSelect::DefaultMode)
                        };
                        cx.notify();
                    }))
                    .on_select(cx.listener(|this, idx, _, cx| {
                        this.toggle_default_mode(*idx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
            ],
        );

        let perf_card = section_card(
            theme,
            self.tr("Performance", "Производительность"),
            vec![
                SettingRow::new(
                    self.tr("Computer load", "Нагрузка"),
                    SegmentedControl::new("seg-impact", impact_options, impact_selected).on_select(
                        cx.listener(|this, idx, _, cx| {
                            this.app.settings_draft.impact = match *idx {
                                0 => Impact::Low,
                                2 => Impact::Fast,
                                _ => Impact::Balanced,
                            };
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Worker threads", "Потоки"),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Stepper::new(
                                "stepper-threads",
                                thread_count,
                                1,
                                parallelism::MAX_WORKERS,
                            )
                            .disabled(auto_threads)
                            .on_change(cx.listener(
                                |this, delta, _, cx| {
                                    this.adjust_settings_threads(*delta);
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.text_secondary)
                                        .child(self.tr("Auto", "Авто")),
                                )
                                .child(Switch::new("switch-auto-threads", auto_threads).on_toggle(
                                    cx.listener(|this, _, _, cx| {
                                        if this.app.settings_draft.threads.is_none() {
                                            let n = parallelism::worker_count_for(
                                                None,
                                                this.app.settings_draft.impact,
                                            );
                                            this.app.settings_draft.threads = Some(n);
                                        } else {
                                            this.app.settings_draft.threads = None;
                                        }
                                        this.app.save_settings_immediate(false);
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
            ],
        );

        use zap::settings::StatusPlacement::*;
        let placements = [
            BottomCenter,
            TopLeft,
            TopRight,
            BottomLeft,
            BottomRight,
            Custom,
        ];
        let positions = [
            self.tr("Bottom center", "Снизу по центру"),
            self.tr("Top left", "Слева сверху"),
            self.tr("Top right", "Справа сверху"),
            self.tr("Bottom left", "Слева снизу"),
            self.tr("Bottom right", "Справа снизу"),
            self.tr("Custom (INI)", "Своя (INI)"),
        ];
        let pos = placements
            .iter()
            .position(|p| *p == draft.status.placement)
            .unwrap_or(0);
        let behavior_card = section_card(
            theme,
            self.tr("Behavior", "Поведение"),
            vec![
                SettingRow::new(
                    self.tr("Close after success", "Закрывать после успеха"),
                    Switch::new("sw-autoclose", draft.auto_close).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.auto_close ^= true;
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Show operation status", "Показывать статус операций"),
                    Switch::new("sw-status-enabled", draft.status.enabled).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.status.enabled ^= true;
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Status position", "Положение плашки"),
                    Button::new("hud-position", positions[pos])
                        .variant(ButtonVariant::Secondary)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.app.settings_draft.status.placement =
                                placements[(pos + 1) % placements.len()];
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        })),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Hide after (seconds)", "Скрывать через (секунды)"),
                    Stepper::new("hud-time", draft.status.dwell_seconds as usize, 1, 30).on_change(
                        cx.listener(|this, delta, _, cx| {
                            let status = &mut this.app.settings_draft.status;
                            status.dwell_seconds =
                                (status.dwell_seconds as i32 + *delta as i32).clamp(1, 30) as u8;
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Record journal", "Вести журнал"),
                    Switch::new("sw-journal", draft.journal).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.journal ^= true;
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Ignore individual errors", "Игнорировать отдельные ошибки"),
                    Switch::new("sw-ignore-errors", draft.ignore_errors).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.ignore_errors ^= true;
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Notify on failures", "Уведомлять об ошибках"),
                    Switch::new("sw-notify", draft.notify_failures).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.notify_failures ^= true;
                            this.app.save_settings_immediate(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Operation log", "Журнал операций"),
                    Button::new("settings-journal", self.tr("Open", "Открыть"))
                        .variant(ButtonVariant::Secondary)
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.app.open_journal(this.app.lang);
                            cx.notify();
                        })),
                )
                .into_any_element(),
            ],
        );

        let mut scroll_body = div()
            .id("settings-scroll")
            .track_scroll(&self.settings_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_4()
            .pt_3()
            .pb(px(28.))
            .flex()
            .flex_col()
            .gap_4()
            .child(general_card)
            .child(perf_card)
            .child(behavior_card);

        #[cfg(windows)]
        {
            let menu = &draft.menu;
            let menu_disabled = !menu.enabled;
            let explorer_card = section_card(
                theme,
                self.tr("Explorer menu", "Меню Проводника"),
                vec![
                    SettingRow::new(
                        self.tr("Enable menu", "Включить меню"),
                        Switch::new("sw-menu-enabled", menu.enabled).on_toggle(cx.listener(
                            |this, _, _, cx| {
                                this.app.settings_draft.menu.enabled ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            },
                        )),
                    )
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Use submenu", "Использовать подменю"),
                        Switch::new("sw-submenu", menu.layout == MenuLayout::Submenu)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.toggle_menu_layout();
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Icons", "Значки"),
                        Switch::new("sw-icons", menu.icons)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.icons ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Confirmation dialog", "Диалог подтверждения"),
                        Switch::new("sw-menu-dialog", menu.show_dialog)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_dialog ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Recycle command", "Команда перемещения в корзину"),
                        Switch::new("sw-menu-recycle", menu.show_recycle)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_recycle ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Permanent delete command", "Команда удаления навсегда"),
                        Switch::new("sw-menu-delete", menu.show_quick_delete)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_quick_delete ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Folder background", "Фон папки"),
                        Switch::new("sw-menu-bg", menu.show_background)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_background ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Only with Shift", "Только с Shift"),
                        Switch::new("sw-menu-shift", menu.shift_only)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.shift_only ^= true;
                                this.app.save_settings_immediate(true);
                                cx.notify();
                            })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                ],
            );
            scroll_body = scroll_body.child(explorer_card);
        }

        if let Some((status, is_err)) = &self.app.settings_status {
            if *is_err {
                scroll_body = scroll_body.child(
                    div()
                        .px(px(4.))
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .child(status.clone()),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            // Fixed top header
            .child(
                div()
                    .px_4()
                    .py(px(10.))
                    .border_b_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new("settings-back", self.tr("Settings", "Настройки"))
                            .variant(ButtonVariant::Ghost)
                            .icon("icons/arrow-left.svg")
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_select = None;
                                this.app.screen = Screen::Main;
                                cx.notify();
                            })),
                    )
                    .child(KbdBadge::new("Esc")),
            )
            .child(scroll_body)
            .into_any_element()
    }
}
