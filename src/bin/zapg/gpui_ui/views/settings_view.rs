use gpui::{div, prelude::*, px, AnyElement, ClipboardItem, Context, SharedString};
use zap::{
    parallelism::{self, Impact},
    settings::{DefaultMode, Language, MenuLayout, MenuPreset, SettingsPreset, ThemePreference},
};

use crate::gpui_ui::components::{
    Button, ButtonVariant, KbdBadge, SegmentedControl, Select, SettingRow, Stepper, Switch,
};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::{OpenSelect, UpdateCheckState, ZapRootView};
use crate::i18n::{self, impact_label, language_label, mode_label};

fn section_card(
    theme: &Theme,
    icon: &'static str,
    title: &'static str,
    rows: Vec<AnyElement>,
) -> AnyElement {
    let mut card = div()
        .w_full()
        .border_t_1()
        .border_color(theme.border_subtle)
        .py_1()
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
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .px_1()
                .flex()
                .items_center()
                .gap(px(7.))
                .child(
                    gpui::svg()
                        .path(icon)
                        .size(px(16.))
                        .flex_none()
                        .text_color(theme.text_secondary),
                )
                .child(
                    div()
                        .text_size(px(16.))
                        .line_height(px(22.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(title),
                ),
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

        let theme_options: Vec<SharedString> = ThemePreference::ALL
            .into_iter()
            .map(|t| SharedString::from(i18n::theme_label(t, lang)))
            .collect();
        let theme_selected = match draft.theme {
            ThemePreference::System => 0,
            ThemePreference::Light => 1,
            ThemePreference::Dark => 2,
        };

        let shred_pass_selected = match draft.shred_passes {
            1 => 0,
            7 => 2,
            _ => 1,
        };

        let active_settings_preset = SettingsPreset::detect(draft);
        let settings_preset_btn =
            |preset: SettingsPreset, id: &'static str, label: &'static str| {
                let is_active = active_settings_preset == Some(preset);
                Button::new(id, label)
                    .icon(match preset {
                        SettingsPreset::Auto => "icons/auto.svg",
                        SettingsPreset::Fast => "icons/zap.svg",
                        SettingsPreset::Safe => "icons/shield.svg",
                        SettingsPreset::Quiet => "icons/quiet.svg",
                    })
                    .variant(if is_active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .compact(true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        preset.apply(&mut this.app.settings_draft);
                        this.save_setting(false);
                        cx.notify();
                    }))
            };
        let profile_hint = match active_settings_preset {
            Some(SettingsPreset::Auto) => self.tr(
                "Adjusts speed to your processor and reduces load on battery power.",
                "Подбирает скорость под процессор и снижает нагрузку при работе от батареи.",
            ),
            Some(SettingsPreset::Fast) => self.tr(
                "Uses up to 16 threads, even on battery power.",
                "Использует до 16 потоков даже при работе от батареи.",
            ),
            Some(SettingsPreset::Safe) => self.tr(
                "Moves files to the Recycle Bin. Asks first above 1 GB or 10,000 files.",
                "Перемещает в корзину. Запрашивает подтверждение свыше 1 ГБ или 10 000 файлов.",
            ),
            Some(SettingsPreset::Quiet) => self.tr(
                "Lowest CPU and disk impact for quiet background cleanup.",
                "Снижает нагрузку на процессор и диск во время очистки.",
            ),
            None => self.tr(
                "Custom combination of speed, mode, and safety settings.",
                "Вы настроили параметры вручную.",
            ),
        };
        let settings_presets_card = section_card(
            theme,
            "icons/auto.svg",
            self.tr("Quick profiles", "Профиль"),
            vec![div()
                .w_full()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(settings_preset_btn(
                            SettingsPreset::Auto,
                            "spreset-auto",
                            self.tr("Auto", "Авто"),
                        ))
                        .child(settings_preset_btn(
                            SettingsPreset::Fast,
                            "spreset-fast",
                            self.tr("Fast", "Быстро"),
                        ))
                        .child(settings_preset_btn(
                            SettingsPreset::Safe,
                            "spreset-safe",
                            self.tr("Safe", "Безопасно"),
                        ))
                        .child(settings_preset_btn(
                            SettingsPreset::Quiet,
                            "spreset-quiet",
                            self.tr("Quiet", "Тихо"),
                        ))
                        .when(active_settings_preset.is_none(), |el| {
                            el.child(
                                div()
                                    .px_2()
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .bg(theme.bg_base)
                                    .border_1()
                                    .border_color(theme.border_strong)
                                    .text_size(px(12.))
                                    .text_color(theme.text_secondary)
                                    .child(self.tr("Custom", "Свой")),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.))
                        .text_color(theme.text_muted)
                        .child(profile_hint),
                )
                .into_any_element()],
        );

        let general_card = section_card(
            theme,
            "icons/settings.svg",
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
                    .on_select(cx.listener(|this, idx, window, cx| {
                        this.focus.focus(window);
                        this.toggle_language(*idx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
                SettingRow::new(
                    i18n::setting_theme(lang),
                    SegmentedControl::new("seg-theme", theme_options, theme_selected)
                        .icons(vec!["icons/monitor.svg", "icons/sun.svg", "icons/moon.svg"])
                        .on_select(cx.listener(|this, idx, _, cx| {
                            this.app.settings_draft.theme = match *idx {
                                1 => ThemePreference::Light,
                                2 => ThemePreference::Dark,
                                _ => ThemePreference::System,
                            };
                            this.save_setting(false);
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
                    .on_select(cx.listener(|this, idx, window, cx| {
                        this.focus.focus(window);
                        this.toggle_default_mode(*idx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
            ],
        );

        let impact_hint = match draft.impact {
            Impact::Low => format!(
                "{} · {thread_count} {}",
                self.tr("Lowest CPU/disk usage", "Минимальная нагрузка на ПК"),
                self.tr("threads", "пот.")
            ),
            Impact::Balanced => format!(
                "{} · {thread_count} {}",
                self.tr("Background priority", "Фоновый приоритет"),
                self.tr("threads", "пот.")
            ),
            Impact::Fast => format!(
                "{} · {thread_count} {}",
                self.tr(
                    "Maximum speed · normal priority",
                    "Максимум скорости · обычный приоритет"
                ),
                self.tr("threads", "пот.")
            ),
        };
        let perf_card = section_card(
            theme,
            "icons/zap.svg",
            self.tr("Deletion settings", "Параметры удаления"),
            vec![
                SettingRow::new(
                    i18n::setting_shred_passes(lang),
                    SegmentedControl::new(
                        "seg-shred-passes",
                        vec!["1".into(), "3".into(), "7".into()],
                        shred_pass_selected,
                    )
                    .on_select(cx.listener(|this, idx, _, cx| {
                        this.app.settings_draft.shred_passes = match *idx {
                            0 => 1,
                            2 => 7,
                            _ => 3,
                        };
                        this.save_setting(false);
                        cx.notify();
                    })),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Speed profile", "Профиль скорости"),
                    SegmentedControl::new("seg-impact", impact_options, impact_selected).on_select(
                        cx.listener(|this, idx, _, cx| {
                            this.app.settings_draft.impact = match *idx {
                                0 => Impact::Low,
                                2 => Impact::Fast,
                                _ => Impact::Balanced,
                            };
                            this.save_setting(false);
                            cx.notify();
                        }),
                    ),
                )
                .description(impact_hint)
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
                                        this.save_setting(false);
                                        cx.notify();
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
                SettingRow::new(
                    i18n::setting_auto_yield(lang),
                    Switch::new("sw-auto-yield", draft.auto_yield_on_battery).on_toggle(
                        cx.listener(|this, _, _, cx| {
                            this.app.settings_draft.auto_yield_on_battery ^= true;
                            this.save_setting(false);
                            cx.notify();
                        }),
                    ),
                )
                .description(i18n::setting_auto_yield_hint(lang))
                .into_any_element(),
                SettingRow::new(
                    i18n::setting_instant_vacate(lang),
                    Switch::new("sw-instant-vacate", draft.instant_vacate).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.instant_vacate ^= true;
                            this.save_setting(false);
                            cx.notify();
                        },
                    )),
                )
                .description(i18n::setting_instant_vacate_hint(lang))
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
            Taskbar,
        ];
        let positions = [
            self.tr("Bottom center", "Снизу по центру"),
            self.tr("Top left", "Слева сверху"),
            self.tr("Top right", "Справа сверху"),
            self.tr("Bottom left", "Слева снизу"),
            self.tr("Bottom right", "Справа снизу"),
            self.tr("Custom position", "По координатам"),
            self.tr("On taskbar", "На панели задач"),
        ];
        let pos = placements
            .iter()
            .position(|p| *p == draft.status.placement)
            .unwrap_or(0);
        let hud_enabled = draft.status.enabled;
        let mut hud_rows = vec![SettingRow::new(
            self.tr(
                "Show background status",
                "Показывать статус фоновых операций",
            ),
            Switch::new("sw-status-enabled", hud_enabled).on_toggle(cx.listener(
                |this, _, _, cx| {
                    this.app.settings_draft.status.enabled ^= true;
                    this.open_select = None;
                    this.save_setting(false);
                    cx.notify();
                },
            )),
        )
        .into_any_element()];
        hud_rows.push(
            SettingRow::new(
                self.tr(
                    "Progress on Zap’s taskbar button",
                    "Прогресс на значке Zap в панели задач",
                ),
                Switch::new("sw-taskbar-progress", draft.status.taskbar_progress).on_toggle(
                    cx.listener(|this, _, _, cx| {
                        this.app.settings_draft.status.taskbar_progress ^= true;
                        this.save_setting(false);
                        cx.notify();
                    }),
                ),
            )
            .into_any_element(),
        );
        if hud_enabled {
            let primary = draft.status.monitor.eq_ignore_ascii_case("primary");
            hud_rows.push(
                SettingRow::new(
                    self.tr("Monitor", "Монитор"),
                    SegmentedControl::new(
                        "status-display",
                        vec![
                            self.tr("With cursor", "С курсором").into(),
                            self.tr("Primary", "Основной").into(),
                        ],
                        usize::from(primary),
                    )
                    .on_select(cx.listener(|this, idx, _, cx| {
                        this.app.settings_draft.status.monitor =
                            if *idx == 1 { "primary" } else { "invocation" }.to_owned();
                        this.save_setting(false);
                        cx.notify();
                    })),
                )
                .into_any_element(),
            );
            hud_rows.push(
                SettingRow::new(
                    self.tr("Position", "Положение"),
                    Select::new(
                        "hud-position",
                        positions.into_iter().map(SharedString::from).collect(),
                        pos,
                        self.open_select == Some(OpenSelect::Placement),
                    )
                    .on_toggle(cx.listener(|this, _, _, cx| {
                        this.open_select = if this.open_select == Some(OpenSelect::Placement) {
                            None
                        } else {
                            Some(OpenSelect::Placement)
                        };
                        cx.notify();
                    }))
                    .on_select(cx.listener(move |this, idx, window, cx| {
                        if let Some(&placement) = placements.get(*idx) {
                            let status = &mut this.app.settings_draft.status;
                            if placement == Taskbar && status.placement != Taskbar {
                                status.x = 64;
                            }
                            status.placement = placement;
                            this.save_setting(false);
                        }
                        this.focus.focus(window);
                        this.open_select = None;
                        cx.notify();
                    })),
                )
                .into_any_element(),
            );
            hud_rows.push(
                SettingRow::new(
                    if draft.status.placement == Taskbar {
                        self.tr(
                            "Drag the preview to a free spot on the taskbar",
                            "Перетащите образец на свободное место панели задач",
                        )
                    } else {
                        self.tr(
                            "Drag the sample to save its position",
                            "Перетащите образец, чтобы сохранить позицию",
                        )
                    },
                    Button::new("hud-sample", self.tr("Preview", "Показать"))
                        .icon("icons/eye.svg")
                        .variant(ButtonVariant::Secondary)
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_select = None;
                            crate::gpui_ui::hud::preview(
                                this.app.settings_draft.status.clone(),
                                this.app.lang,
                                cx,
                            );
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
            if draft.status.placement == Custom {
                for (horizontal, id, name, raw) in [
                    (
                        true,
                        "hud-x",
                        self.tr("From left · 16 px", "От левого края · 16 пкс"),
                        draft.status.x,
                    ),
                    (
                        false,
                        "hud-y",
                        self.tr("From top · 16 px", "От верхнего края · 16 пкс"),
                        draft.status.y,
                    ),
                ] {
                    let value = raw.clamp(0, 16384) as usize;
                    hud_rows.push(
                        SettingRow::new(
                            name,
                            Stepper::new(id, value, 0, 16384).on_change(cx.listener(
                                move |this, delta, _, cx| {
                                    let s = &mut this.app.settings_draft.status;
                                    let n = if horizontal { &mut s.x } else { &mut s.y };
                                    *n = crate::gpui_ui::controls::adjust_offset(*n, *delta);
                                    this.save_setting(false);
                                    cx.notify();
                                },
                            )),
                        )
                        .into_any_element(),
                    );
                }
            }
            hud_rows.push(
                SettingRow::new(
                    self.tr("Show result for (seconds)", "Время показа результата, сек."),
                    Stepper::new("hud-time", draft.status.dwell_seconds as usize, 1, 30).on_change(
                        cx.listener(|this, delta, _, cx| {
                            let status = &mut this.app.settings_draft.status;
                            status.dwell_seconds =
                                (status.dwell_seconds as i32 + *delta as i32).clamp(1, 30) as u8;
                            this.save_setting(false);
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
            );
        }
        let status_card = section_card(
            theme,
            "icons/monitor.svg",
            self.tr("Status panel", "Панель статуса"),
            hud_rows,
        );
        let notifications = section_card(
            theme,
            "icons/alert-triangle.svg",
            self.tr("Background errors", "Ошибки фоновых операций"),
            vec![
                SettingRow::new(
                    self.tr("Failure notifications", "Уведомления о сбоях"),
                    Switch::new("sw-notify", draft.notify_failures).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.notify_failures ^= true;
                            this.save_setting(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Hide the error dialog", "Не показывать окно с ошибками"),
                    Switch::new("sw-ignore-errors", draft.ignore_errors)
                        .disabled(!draft.notify_failures)
                        .on_toggle(cx.listener(|this, _, _, cx| {
                            if this.app.settings_draft.notify_failures {
                                this.app.settings_draft.ignore_errors ^= true;
                                this.save_setting(false);
                                cx.notify();
                            }
                        })),
                )
                .description(self.tr(
                    "This does not hide failures in the result.",
                    "Ошибки по-прежнему видны в результате.",
                ))
                .disabled(!draft.notify_failures)
                .into_any_element(),
                SettingRow::new(
                    i18n::setting_notify_long_op(lang),
                    Switch::new("sw-notify-long-op", draft.notify_on_long_op).on_toggle(
                        cx.listener(|this, _, _, cx| {
                            this.app.settings_draft.notify_on_long_op ^= true;
                            this.save_setting(false);
                            cx.notify();
                        }),
                    ),
                )
                .into_any_element(),
            ],
        );
        let behavior_card = section_card(
            theme,
            "icons/auto.svg",
            self.tr("Behavior", "Поведение"),
            vec![
                SettingRow::new(
                    self.tr(
                        "Close when finished successfully",
                        "Закрывать окно после успешного удаления",
                    ),
                    Switch::new("sw-autoclose", draft.auto_close).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.auto_close ^= true;
                            this.save_setting(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Save history", "Сохранять историю"),
                    Switch::new("sw-journal", draft.journal).on_toggle(cx.listener(
                        |this, _, _, cx| {
                            this.app.settings_draft.journal ^= true;
                            this.save_setting(false);
                            cx.notify();
                        },
                    )),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Windows Recycle Bin", "Корзина Windows"),
                    Button::new("settings-recycle-bin", self.tr("Open", "Открыть"))
                        .icon("icons/trash.svg")
                        .variant(ButtonVariant::Secondary)
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            #[cfg(windows)]
                            {
                                let lang = this.app.lang;
                                this.app.open_recycle_bin(lang);
                            }
                            cx.notify();
                        })),
                )
                .description(self.tr(
                    "Review, restore, or empty recycled items in Explorer.",
                    "Просматривайте, восстанавливайте и очищайте объекты в Проводнике.",
                ))
                .into_any_element(),
            ],
        );

        let escalation_selected = match draft.silent_confirm_max_bytes {
            0 => 0,
            1..=2_147_483_648 => 1,
            2_147_483_649..=10_737_418_240 => 2,
            _ => 3,
        };
        let mut safety_rows = vec![
            SettingRow::new(
                i18n::setting_escalation_threshold(lang),
                SegmentedControl::new(
                    "seg-escalation",
                    vec![
                        self.tr("Off", "Выкл").into(),
                        self.tr("1 GB", "1 ГБ").into(),
                        self.tr("5 GB", "5 ГБ").into(),
                        self.tr("20 GB", "20 ГБ").into(),
                    ],
                    escalation_selected,
                )
                .on_select(cx.listener(|this, idx, _, cx| {
                    let (bytes, items) = match *idx {
                        1 => (1_073_741_824u64, 10_000u64),
                        2 => (5_368_709_120u64, 50_000u64),
                        3 => (21_474_836_480u64, 200_000u64),
                        _ => (0u64, 0u64),
                    };
                    this.app.settings_draft.silent_confirm_max_bytes = bytes;
                    this.app.settings_draft.silent_confirm_max_items = items;
                    this.save_setting(false);
                    cx.notify();
                })),
            )
            .description(i18n::setting_escalation_hint(lang))
            .into_any_element(),
            SettingRow::new(
                i18n::setting_custom_protected(lang),
                Button::new(
                    "add-protected-folder",
                    i18n::setting_custom_protected_add(lang),
                )
                .icon("icons/folder.svg")
                .variant(ButtonVariant::Secondary)
                .compact(true)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pick_protected_folder(window, cx);
                })),
            )
            .into_any_element(),
        ];
        for (idx, entry) in draft.custom_protected.iter().enumerate() {
            let pattern = entry.pattern.clone();
            let is_block = entry.block;
            safety_rows.push(
                div()
                    .w_full()
                    .py(px(6.))
                    .px(px(2.))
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
                            .text_size(px(12.))
                            .text_color(theme.text_primary)
                            .child(pattern),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(
                                    ("prot-mode", idx),
                                    if is_block {
                                        i18n::setting_custom_protected_block(lang)
                                    } else {
                                        i18n::setting_custom_protected_confirm(lang)
                                    },
                                )
                                .compact(true)
                                .variant(if is_block {
                                    ButtonVariant::Danger
                                } else {
                                    ButtonVariant::Secondary
                                })
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(item) =
                                            this.app.settings_draft.custom_protected.get_mut(idx)
                                        {
                                            item.block ^= true;
                                            this.save_setting(false);
                                            cx.notify();
                                        }
                                    },
                                )),
                            )
                            .child(
                                Button::new(("prot-rm", idx), "")
                                    .icon("icons/x.svg")
                                    .compact(true)
                                    .variant(ButtonVariant::Ghost)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if idx < this.app.settings_draft.custom_protected.len() {
                                            this.app.settings_draft.custom_protected.remove(idx);
                                            this.save_setting(false);
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let safety_card = section_card(
            theme,
            "icons/shield.svg",
            self.tr("Safety & protection", "Безопасность и защита"),
            safety_rows,
        );

        let reboot_entries = zap::reboot_delete::list_zap_reboot_entries();
        let reboot_card = (!reboot_entries.is_empty()).then(|| {
            let rows = reboot_entries
                .into_iter()
                .enumerate()
                .map(|(idx, entry)| {
                    let path_text = entry.path.display().to_string();
                    let cancel_path = entry.path;
                    div()
                        .w_full()
                        .py(px(6.))
                        .px(px(2.))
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
                                .text_size(px(12.))
                                .text_color(theme.text_primary)
                                .child(path_text),
                        )
                        .child(
                            Button::new(("reboot-cancel", idx), self.tr("Cancel", "Отменить"))
                                .icon("icons/x.svg")
                                .compact(true)
                                .variant(ButtonVariant::Ghost)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    let _ =
                                        zap::reboot_delete::cancel_zap_reboot_entry(&cancel_path);
                                    cx.notify();
                                })),
                        )
                        .into_any_element()
                })
                .collect();
            section_card(
                theme,
                "icons/refresh.svg",
                self.tr(
                    "Pending reboot deletions",
                    "Запланировано удаление при перезагрузке",
                ),
                rows,
            )
        });

        let shortcut_pairs: [(&'static str, &'static str); 10] = [
            (self.tr("Add path", "Добавить путь"), "Ctrl+L"),
            (self.tr("Paste path", "Вставить путь"), "Ctrl+V"),
            (self.tr("Choose files", "Выбрать файлы"), "Ctrl+O"),
            (self.tr("Choose folders", "Выбрать папки"), "Ctrl+Shift+O"),
            (self.tr("Change mode", "Сменить режим"), "M"),
            (self.tr("Preview queue", "Проверить очередь"), "Ctrl+P"),
            (self.tr("Preview / recycle", "Проверка / корзина"), "Enter"),
            (
                self.tr("Start any mode", "Запуск (любой режим)"),
                "Ctrl+Enter",
            ),
            (self.tr("Remove row", "Убрать строку"), "Del"),
            (self.tr("Open settings", "Настройки"), "Ctrl+,"),
        ];
        let mut shortcut_rows: Vec<AnyElement> = Vec::with_capacity(5);
        for chunk in shortcut_pairs.chunks(2) {
            let mut row = div().w_full().py(px(7.)).flex().items_center().gap_4();
            for (label, key) in chunk {
                row = row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .truncate()
                                .child(*label),
                        )
                        .child(KbdBadge::new(*key)),
                );
            }
            shortcut_rows.push(row.into_any_element());
        }
        let shortcuts_card = section_card(
            theme,
            "icons/keyboard.svg",
            self.tr("Keyboard shortcuts", "Горячие клавиши"),
            shortcut_rows,
        );

        let mut scroll_body = div()
            .id("settings-scroll")
            .track_scroll(&self.settings_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .pt_2()
            .pb(px(24.))
            .flex()
            .flex_col()
            .gap_4();
        if self.settings_tab == 0 {
            scroll_body = scroll_body
                .child(settings_presets_card)
                .child(general_card)
                .child(behavior_card)
                .child(
                    div().flex_none().flex().child(
                        Button::new(
                            "advanced-performance",
                            if self.advanced_settings {
                                self.tr("Hide advanced settings", "Скрыть дополнительные настройки")
                            } else {
                                self.tr("Advanced settings", "Дополнительные настройки")
                            },
                        )
                        .icon(if self.advanced_settings {
                            "icons/chevron-down.svg"
                        } else {
                            "icons/next.svg"
                        })
                        .variant(ButtonVariant::Ghost)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_select = None;
                            this.advanced_settings = !this.advanced_settings;
                            cx.notify();
                        })),
                    ),
                )
                .when(self.advanced_settings, |el| el.child(perf_card));
        } else if self.settings_tab == 2 {
            scroll_body = scroll_body
                .child(safety_card)
                .children(reboot_card)
                .child(status_card)
                .child(notifications);
        }
        if self.settings_tab == 1 {
            let menu = &draft.menu;
            let menu_disabled = !menu.enabled;
            let active_preset = MenuPreset::detect(menu);
            let preset_button = |preset: MenuPreset, id: &'static str, label: &'static str| {
                let is_active = active_preset == Some(preset);
                Button::new(id, label)
                    .icon(match preset {
                        MenuPreset::Standard => "icons/check.svg",
                        MenuPreset::Minimal => "icons/minus.svg",
                        MenuPreset::Safe => "icons/shield.svg",
                        MenuPreset::Full => "icons/shortcuts.svg",
                        MenuPreset::ShiftOnly => "icons/locked.svg",
                    })
                    .variant(if is_active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    })
                    .compact(true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.app.settings_draft.menu = preset.to_menu_settings();
                        this.save_setting(true);
                        cx.notify();
                    }))
            };
            let presets_card = section_card(
                theme,
                "icons/shortcuts.svg",
                self.tr("Menu presets", "Готовые профили меню"),
                vec![div()
                    .w_full()
                    .py_2()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(preset_button(
                        MenuPreset::Standard,
                        "preset-standard",
                        self.tr("Standard", "Стандартное"),
                    ))
                    .child(preset_button(
                        MenuPreset::Minimal,
                        "preset-minimal",
                        self.tr("Minimal", "Минимальное"),
                    ))
                    .child(preset_button(
                        MenuPreset::Safe,
                        "preset-safe",
                        self.tr("Safe", "Безопасное"),
                    ))
                    .child(preset_button(
                        MenuPreset::Full,
                        "preset-full",
                        self.tr("Full", "Полное"),
                    ))
                    .child(preset_button(
                        MenuPreset::ShiftOnly,
                        "preset-shift",
                        self.tr("Shift only", "Только с Shift"),
                    ))
                    .when(active_preset.is_none(), |el| {
                        el.child(
                            div()
                                .px_2()
                                .py(px(4.))
                                .rounded(px(6.))
                                .bg(theme.bg_surface)
                                .border_1()
                                .border_color(theme.border_strong)
                                .text_size(px(12.))
                                .text_color(theme.text_secondary)
                                .child(self.tr("Custom", "Свой")),
                        )
                    })
                    .into_any_element()],
            );

            let layout_selected = usize::from(menu.layout == MenuLayout::Flat);
            let appearance_card = section_card(
                theme,
                "icons/eye.svg",
                self.tr("Appearance & visibility", "Внешний вид и показ"),
                vec![
                    SettingRow::new(
                        self.tr("Enable Explorer menu", "Включить меню Проводника"),
                        Switch::new("sw-menu-enabled", menu.enabled).on_toggle(cx.listener(
                            |this, _, _, cx| {
                                this.app.settings_draft.menu.enabled ^= true;
                                this.save_setting(true);
                                cx.notify();
                            },
                        )),
                    )
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Menu layout", "Расположение команд"),
                        SegmentedControl::new(
                            "seg-menu-layout",
                            vec![
                                self.tr("Submenu (Zap ›)", "Подменю (Zap ›)").into(),
                                self.tr("Flat list", "Плоский список").into(),
                            ],
                            layout_selected,
                        )
                        .disabled(menu_disabled)
                        .on_select(cx.listener(|this, idx, _, cx| {
                            let next = if *idx == 1 {
                                MenuLayout::Flat
                            } else {
                                MenuLayout::Submenu
                            };
                            if this.app.settings_draft.menu.layout != next {
                                this.app.settings_draft.menu.layout = next;
                                this.save_setting(true);
                            }
                            cx.notify();
                        })),
                    )
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Action icons", "Значки действий"),
                        Switch::new("sw-icons", menu.icons)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.icons ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Shows distinct icons for Zap, Recycle Bin, permanent delete, and Sweep.",
                        "Отдельные значки для Zap, корзины, удаления навсегда и очистки артефактов.",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Only with Shift", "Только с Shift"),
                        Switch::new("sw-menu-shift", menu.shift_only)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.shift_only ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Keeps the regular context menu clean; hold Shift + right-click to show Zap.",
                        "Не загромождает обычное меню; зажмите Shift + ПКМ, чтобы показать Zap.",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                ],
            );

            let items_card = section_card(
                theme,
                "icons/files.svg",
                self.tr("File & folder commands", "Команды для файлов и папок"),
                vec![
                    SettingRow::new(
                        self.tr("Delete with confirmation…", "Удалить с подтверждением…"),
                        Switch::new("sw-menu-dialog", menu.show_dialog)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_dialog ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Opens the Zap review dialog before deleting.",
                        "Открывает окно проверки очереди Zap перед удалением.",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Move to Recycle Bin", "Переместить в корзину"),
                        Switch::new("sw-menu-recycle", menu.show_recycle)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_recycle ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Sends selected items to the Windows Recycle Bin (recoverable).",
                        "Отправляет выбранные объекты в корзину Windows (можно восстановить).",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr(
                            "Delete permanently (no confirmation)",
                            "Удалить навсегда (без подтверждения)",
                        ),
                        Switch::new("sw-menu-delete", menu.show_quick_delete)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_quick_delete ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Starts permanent deletion immediately without a confirmation dialog.",
                        "Сразу запускает безвозвратное удаление без окна подтверждения.",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                ],
            );

            let background_card = section_card(
                theme,
                "icons/folder.svg",
                self.tr("Folder background commands", "Команды на фоне открытой папки"),
                vec![
                    SettingRow::new(
                        self.tr("Delete open folder…", "Удалить открытую папку…"),
                        Switch::new("sw-menu-bg", menu.show_background)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_background ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Always opens confirmation first; never deletes silently.",
                        "Всегда сначала открывает подтверждение, никогда не удаляет молча.",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        i18n::setting_background_contents(lang),
                        Switch::new("sw-menu-bg-contents", menu.show_background_contents)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_background_contents ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Deletes everything inside the folder while keeping the folder itself (with confirmation).",
                        "Удаляет содержимое папки, оставляя саму папку (с подтверждением).",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Clean dev artifacts (Sweep)…", "Очистить артефакты сборки…"),
                        Switch::new("sw-menu-bg-sweep", menu.show_background_sweep)
                            .disabled(menu_disabled)
                            .on_toggle(cx.listener(|this, _, _, cx| {
                                this.app.settings_draft.menu.show_background_sweep ^= true;
                                this.save_setting(true);
                                cx.notify();
                            })),
                    )
                    .description(self.tr(
                        "Opens read-only Sweep scan for node_modules, target, dist, etc. inside the folder.",
                        "Открывает безопасный скан node_modules, target, dist и т. д. внутри папки.",
                    ))
                    .disabled(menu_disabled)
                    .into_any_element(),
                ],
            );

            let entries = zap::context_menu::preview(draft);
            let mut appearance = div()
                .flex_none()
                .rounded(px(12.))
                .bg(theme.bg_surface)
                .p_4()
                .flex()
                .flex_col()
                .gap_2()
                .text_size(px(13.))
                .text_color(theme.text_secondary)
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(theme.success)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(self.tr(
                            "Menu preview · files and folders",
                            "Вид меню · файлы и папки",
                        )),
                );
            if entries.is_empty() {
                appearance = appearance.child(if menu.enabled {
                    self.tr(
                        "No commands selected for files and folders.",
                        "Нет команд для файлов и папок.",
                    )
                } else {
                    self.tr("The menu is disabled.", "Меню отключено.")
                });
            }
            for entry in entries {
                let (icon_path, icon_color) = if entry.separator_before
                    || entry.label.contains("permanently")
                    || entry.label.contains("навсегда")
                {
                    ("icons/x.svg", theme.danger)
                } else if entry.label.contains("Recycle") || entry.label.contains("корзину")
                {
                    ("icons/trash.svg", theme.text_secondary)
                } else {
                    ("icons/zap.svg", theme.accent_bg)
                };
                appearance = appearance.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .pl(px(entry.depth as f32 * 18.))
                        .when(entry.separator_before, |el| {
                            el.pt_2().border_t_1().border_color(theme.border_strong)
                        })
                        .when(entry.icon, move |el| {
                            el.child(
                                gpui::svg()
                                    .path(icon_path)
                                    .size(px(14.))
                                    .text_color(icon_color),
                            )
                        })
                        .child(entry.label)
                        .when(entry.submenu, |el| el.child("›")),
                );
            }
            if menu.enabled
                && (menu.show_background
                    || menu.show_background_contents
                    || menu.show_background_sweep)
            {
                let mut bg_lines = Vec::new();
                if menu.show_background {
                    bg_lines.push(self.tr(
                        "Folder background · Zap: Delete open folder…",
                        "Фон папки · Zap: удалить открытую папку…",
                    ));
                }
                if menu.show_background_contents {
                    bg_lines.push(self.tr(
                        "Folder background · Zap: Empty this folder…",
                        "Фон папки · Zap: очистить содержимое этой папки…",
                    ));
                }
                if menu.show_background_sweep {
                    bg_lines.push(self.tr(
                        "Folder background · Zap: Clean dev artifacts…",
                        "Фон папки · Zap: очистить артефакты сборки…",
                    ));
                }
                let mut bg_block = div()
                    .pt_2()
                    .border_t_1()
                    .border_color(theme.border_subtle)
                    .flex()
                    .flex_col()
                    .gap_1();
                for line in bg_lines {
                    bg_block = bg_block.child(line);
                }
                appearance = appearance.child(bg_block);
            }
            if menu.enabled && menu.shift_only {
                appearance = appearance.child(div().text_color(theme.success).child(self.tr(
                    "Hold Shift when opening the menu.",
                    "Открывайте меню с зажатым Shift.",
                )));
            }
            let integrations_card = section_card(
                theme,
                "icons/external.svg",
                self.tr("Integrations", "Интеграции"),
                vec![
                    SettingRow::new(
                        i18n::copy_tc_command(lang),
                        Button::new("copy-tc-cmd", self.tr("Copy", "Копировать"))
                            .icon("icons/copy.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    "zapg.exe --paths-file %WL".to_owned(),
                                ));
                                this.notice = Some(i18n::copied_label(this.app.lang).to_owned());
                                cx.notify();
                            })),
                    )
                    .description("zapg.exe --paths-file %WL")
                    .into_any_element(),
                    SettingRow::new(
                        i18n::copy_everything_command(lang),
                        Button::new("copy-everything-cmd", self.tr("Copy", "Копировать"))
                            .icon("icons/copy.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    "zapg.exe %*".to_owned(),
                                ));
                                this.notice = Some(i18n::copied_label(this.app.lang).to_owned());
                                cx.notify();
                            })),
                    )
                    .description("zapg.exe %*")
                    .into_any_element(),
                ],
            );
            scroll_body = scroll_body
                .child(presets_card)
                .child(appearance)
                .child(appearance_card)
                .child(items_card)
                .child(background_card)
                .child(integrations_card);
        } else if self.settings_tab == 3 {
            let version = env!("CARGO_PKG_VERSION");
            let checking = matches!(self.update_state, UpdateCheckState::Checking);
            let update_banner = match &self.update_state {
                UpdateCheckState::Idle => None,
                UpdateCheckState::Checking => Some(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.text_secondary)
                        .child(self.tr("Checking GitHub releases…", "Проверяем релизы на GitHub…"))
                        .into_any_element(),
                ),
                UpdateCheckState::UpToDate { current, .. } => Some(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .bg(theme.success_soft)
                        .text_size(px(12.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.success)
                        .child(format!(
                            "{} (v{current})",
                            self.tr("You're up to date", "У вас установлена последняя версия")
                        ))
                        .into_any_element(),
                ),
                UpdateCheckState::Available { latest, url } => {
                    let dl_url = url.clone();
                    Some(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(px(8.))
                            .bg(theme.success_soft)
                            .border_1()
                            .border_color(theme.border_strong)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme.success)
                                    .child(format!(
                                        "{} v{latest}",
                                        self.tr("Update available:", "Доступно обновление:")
                                    )),
                            )
                            .child(
                                Button::new(
                                    "about-download-update",
                                    format!("{} v{latest}", self.tr("Download", "Скачать")),
                                )
                                .icon("icons/download.svg")
                                .variant(ButtonVariant::Primary)
                                .compact(true)
                                .on_click(cx.listener(
                                    move |_, _, _, cx| {
                                        cx.open_url(&dl_url);
                                    },
                                )),
                            )
                            .into_any_element(),
                    )
                }
                UpdateCheckState::Failed(_) => Some(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(8.))
                        .bg(theme.danger_soft)
                        .text_size(px(12.))
                        .text_color(theme.danger)
                        .child(self.tr(
                            "Could not check for updates (offline or GitHub unreachable).",
                            "Не удалось проверить обновления (нет сети или GitHub недоступен).",
                        ))
                        .into_any_element(),
                ),
            };
            let hero_card = div()
                .w_full()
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
                        .gap_3()
                        .child(
                            div()
                                .w(px(44.))
                                .h(px(44.))
                                .rounded(px(12.))
                                .bg(theme.bg_base)
                                .border_1()
                                .border_color(theme.border_strong)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    gpui::svg()
                                        .path("icons/zap.svg")
                                        .size(px(24.))
                                        .text_color(theme.accent_bg),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_size(px(18.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.text_primary)
                                                .child("Zap"),
                                        )
                                        .child(
                                            div()
                                                .px_2()
                                                .py(px(2.))
                                                .rounded(px(6.))
                                                .bg(theme.success_soft)
                                                .text_size(px(11.))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(theme.success)
                                                .child(format!("v{version}")),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(theme.text_secondary)
                                        .child(self.tr(
                                            "Fast, handle-safe deletion for Windows · Apache-2.0 · x64",
                                            "Быстрое и безопасное удаление для Windows · Apache-2.0 · x64",
                                        )),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new(
                                "about-check-updates",
                                if checking {
                                    self.tr("Checking…", "Проверка…")
                                } else {
                                    i18n::check_for_updates(lang)
                                },
                            )
                            .icon("icons/refresh.svg")
                            .variant(ButtonVariant::Primary)
                            .compact(true)
                            .disabled(checking)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_update_check(cx);
                            })),
                        )
                        .child(
                            Button::new(
                                "about-copy-ver",
                                self.tr("Copy version", "Копировать версию"),
                            )
                            .icon("icons/copy.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(format!(
                                        "Zap v{version} (Windows x64, GPUI)"
                                    )));
                                    this.notice =
                                        Some(i18n::copied_label(this.app.lang).to_owned());
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .children(update_banner);

            let links_card = section_card(
                theme,
                "icons/globe.svg",
                self.tr("Links & support", "Ссылки и поддержка"),
                vec![
                    SettingRow::new(
                        self.tr("GitHub repository", "Репозиторий GitHub"),
                        Button::new("about-repo", self.tr("Open", "Открыть"))
                            .icon("icons/external.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url("https://github.com/adxptived/zap");
                            })),
                    )
                    .description("https://github.com/adxptived/zap")
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Releases & Nightly builds", "Релизы и Nightly-сборки"),
                        Button::new("about-releases", self.tr("Open", "Открыть"))
                            .icon("icons/external.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url("https://github.com/adxptived/zap/releases");
                            })),
                    )
                    .description(self.tr(
                        "Download installers, portable archives, and SHA-256 checksums.",
                        "Инсталлеры, portable-архивы и контрольные суммы SHA-256.",
                    ))
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Benchmarks", "Бенчмарки"),
                        Button::new("about-benchmarks", self.tr("Open", "Открыть"))
                            .icon("icons/external.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url(
                                    "https://github.com/adxptived/zap/blob/master/docs/BENCHMARKS.md",
                                );
                            })),
                    )
                    .description(self.tr(
                        "Performance comparison against rd, PowerShell, rm, rmz, FastCopy, and Bun.",
                        "Сравнение скорости с rd, PowerShell, rm, rmz, FastCopy и Bun.",
                    ))
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("Report a bug", "Сообщить об ошибке"),
                        Button::new("about-issues", self.tr("Open", "Открыть"))
                            .icon("icons/external.svg")
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url("https://github.com/adxptived/zap/issues/new/choose");
                            })),
                    )
                    .description(self.tr(
                        "Open an issue or suggest a feature on GitHub.",
                        "Создать обращение или предложить идею на GitHub.",
                    ))
                    .into_any_element(),
                ],
            );

            scroll_body = scroll_body
                .child(hero_card)
                .child(links_card)
                .child(shortcuts_card);
        }

        let status = self.app.settings_status.as_ref().map(|(status, is_err)| {
            div()
                .mx_4()
                .my_1()
                .px_3()
                .py_2()
                .rounded(px(13.))
                .bg(if *is_err {
                    theme.danger_soft
                } else {
                    theme.bg_surface
                })
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .text_size(px(12.))
                        .text_color(if *is_err { theme.danger } else { theme.success })
                        .id("settings-status-scroll")
                        .max_h(px(68.))
                        .overflow_y_scroll()
                        .child(crate::gpui_ui::controls::full_path_display(status)),
                )
                .when_some(
                    self.settings_retry_menu.filter(|_| *is_err),
                    |el, update_menu| {
                        el.child(
                            Button::new("settings-retry", self.tr("Retry save", "Сохранить снова"))
                                .icon("icons/refresh.svg")
                                .compact(true)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.save_setting(update_menu);
                                    cx.notify();
                                })),
                        )
                    },
                )
        });

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .pt_3()
            .child(
                div()
                    .px_6()
                    .pb_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div().flex_1().child(
                            SegmentedControl::new(
                                "settings-tabs",
                                vec![
                                    self.tr("General", "Общие").into(),
                                    self.tr("Explorer", "Проводник").into(),
                                    self.tr("Safety & Status", "Защита и статус").into(),
                                    self.tr("About", "О программе").into(),
                                ],
                                self.settings_tab,
                            )
                            .icons(vec![
                                "icons/settings.svg",
                                "icons/folder.svg",
                                "icons/shield.svg",
                                "icons/info.svg",
                            ])
                            .tabs()
                            .on_select(cx.listener(
                                |this, idx, _, cx| {
                                    if this.settings_tab != *idx {
                                        this.settings_tab = *idx;
                                        this.open_select = None;
                                        this.settings_scroll = gpui::ScrollHandle::new();
                                        cx.notify();
                                    }
                                },
                            )),
                        ),
                    ),
            )
            .children(status)
            .child(scroll_body)
            .into_any_element()
    }
}
