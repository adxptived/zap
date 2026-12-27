use gpui::{div, prelude::*, px, AnyElement, ClipboardItem, Context, SharedString};
use zap::{
    parallelism::{self, Impact},
    settings::{DefaultMode, Language, MenuLayout, MenuPreset, ThemePreference},
};

use crate::app::Screen;
use crate::gpui_ui::components::{
    Button, ButtonVariant, KbdBadge, SegmentedControl, Select, SettingRow, Stepper, Switch,
};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::views::root::{OpenSelect, ZapRootView};
use crate::i18n::{self, impact_label, language_label, mode_label};

fn section_card(theme: &Theme, title: &'static str, rows: Vec<AnyElement>) -> AnyElement {
    let mut card = div()
        .w_full()
        .border_t_1()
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
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(14.))
                .line_height(px(20.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text_primary)
                .child(title),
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
                    .on_select(cx.listener(|this, idx, window, cx| {
                        this.focus.focus(window);
                        this.toggle_language(*idx);
                        cx.notify();
                    })),
                )
                .into_any_element(),
                SettingRow::new(
                    i18n::setting_theme(lang),
                    SegmentedControl::new("seg-theme", theme_options, theme_selected).on_select(
                        cx.listener(|this, idx, _, cx| {
                            this.app.settings_draft.theme = match *idx {
                                1 => ThemePreference::Light,
                                2 => ThemePreference::Dark,
                                _ => ThemePreference::System,
                            };
                            this.save_setting(false);
                            cx.notify();
                        }),
                    ),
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
                            this.save_setting(false);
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
            self.tr("Custom offsets", "По координатам"),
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
                    self.tr("Display", "Монитор"),
                    SegmentedControl::new(
                        "status-display",
                        vec![
                            self.tr("At cursor", "У курсора").into(),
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
                            "Drag to a free spot on the taskbar",
                            "Перетащите на свободное место панели",
                        )
                    } else {
                        self.tr(
                            "Drag the sample to save its position",
                            "Перетащите образец, чтобы сохранить позицию",
                        )
                    },
                    Button::new("hud-sample", self.tr("Preview", "Пример"))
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
                    self.tr("Hide result after (s)", "Скрывать итог через (с)"),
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
        let status_card = section_card(theme, self.tr("Status panel", "Панель статуса"), hud_rows);
        let notifications = section_card(
            theme,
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
            self.tr("Behavior", "Поведение"),
            vec![
                SettingRow::new(
                    self.tr("Close after success", "Закрывать после успеха"),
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
                    self.tr("Record journal", "Вести журнал"),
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
                    self.tr("Operation log", "Журнал операций"),
                    Button::new("settings-journal", self.tr("Open", "Открыть"))
                        .variant(ButtonVariant::Secondary)
                        .compact(true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let pending = this.app.settings_status.take();
                            this.app.open_journal(this.app.lang);
                            if this.settings_retry_menu.is_some() {
                                if let Some((message, failed)) = this.app.settings_status.take() {
                                    if failed {
                                        this.action_error = Some(message);
                                    } else {
                                        this.notice = Some(message);
                                    }
                                }
                                this.app.settings_status = pending;
                            }
                            cx.notify();
                        })),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Windows Recycle Bin", "Корзина Windows"),
                    Button::new("settings-recycle-bin", self.tr("Open", "Открыть"))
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
                {
                    let mut row = SettingRow::new(
                        i18n::check_for_updates(lang),
                        Button::new("settings-check-updates", i18n::check_for_updates(lang))
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.open_url("https://github.com/adxptived/zap/releases/latest");
                                this.update_status = Some(
                                    this.tr(
                                        "Opened releases page in your browser.",
                                        "Страница релизов открыта в браузере.",
                                    )
                                    .to_owned(),
                                );
                                cx.notify();
                            })),
                    );
                    if let Some(ref msg) = self.update_status {
                        row = row.description(msg.clone());
                    }
                    row.into_any_element()
                },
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
                self.tr(
                    "Pending reboot deletions",
                    "Запланировано удаление при перезагрузке",
                ),
                rows,
            )
        });

        // Keep the keyboard map discoverable in the same place as the other
        // preferences. The main and queue screens only show a short hint;
        // this full list is useful for keyboard-only users and translated builds.
        let shortcuts_card = section_card(
            theme,
            self.tr("Keyboard shortcuts", "Горячие клавиши"),
            vec![
                SettingRow::new(
                    self.tr("Add a path", "Добавить путь"),
                    KbdBadge::new("Ctrl+L"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Paste a path", "Вставить путь"),
                    KbdBadge::new("Ctrl+V"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Choose files", "Выбрать файлы"),
                    KbdBadge::new("Ctrl+O"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Choose folders", "Выбрать папки"),
                    KbdBadge::new("Ctrl+Shift+O"),
                )
                .into_any_element(),
                SettingRow::new(self.tr("Change mode", "Сменить режим"), KbdBadge::new("M"))
                    .into_any_element(),
                SettingRow::new(
                    self.tr("Preview queue", "Проверить очередь"),
                    KbdBadge::new("Ctrl+P"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Preview or recycle", "Проверка или корзина"),
                    KbdBadge::new("Enter"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Start any mode", "Запуск в любом режиме"),
                    KbdBadge::new("Ctrl+Enter"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Remove selected row", "Убрать выбранную строку"),
                    KbdBadge::new("Del"),
                )
                .into_any_element(),
                SettingRow::new(
                    self.tr("Open settings", "Открыть настройки"),
                    KbdBadge::new("Ctrl+,"),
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
            .px_6()
            .pt_2()
            .pb(px(24.))
            .flex()
            .flex_col()
            .gap_4();
        if self.settings_tab == 0 {
            scroll_body = scroll_body
                .child(general_card)
                .child(perf_card)
                .child(safety_card)
                .children(reboot_card)
                .child(behavior_card)
                .child(shortcuts_card);
        } else if self.settings_tab == 2 {
            scroll_body = scroll_body.child(status_card).child(notifications);
        }
        if self.settings_tab == 1 {
            let menu = &draft.menu;
            let menu_disabled = !menu.enabled;
            let active_preset = MenuPreset::detect(menu);
            let preset_button = |preset: MenuPreset, id: &'static str, label: &'static str| {
                let is_active = active_preset == Some(preset);
                Button::new(id, label)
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

            let explorer_card = div()
                .w_full()
                .flex()
                .flex_col()
                .gap_4()
                .child(presets_card)
                .child(appearance_card)
                .child(items_card)
                .child(background_card);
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
                let icon_color = if entry.separator_before {
                    theme.danger
                } else if entry.label.contains("Recycle") || entry.label.contains("корзину")
                {
                    theme.text_secondary
                } else {
                    theme.success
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
                                    .path("icons/zap.svg")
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
                .child(explorer_card)
                .child(appearance)
                .child(integrations_card);
        } else if self.settings_tab == 3 {
            let version = env!("CARGO_PKG_VERSION");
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
                                        "Fast, handle-safe file and folder deletion for Windows.",
                                        "Быстрое и безопасное удаление файлов и папок для Windows.",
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
                            Button::new("about-check-updates", i18n::check_for_updates(lang))
                                .variant(ButtonVariant::Primary)
                                .compact(true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.open_url("https://github.com/adxptived/zap/releases/latest");
                                    this.update_status = Some(
                                        this.tr(
                                            "Opened latest release page in your browser.",
                                            "Страница последнего релиза открыта в браузере.",
                                        )
                                        .to_owned(),
                                    );
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("about-github", "GitHub")
                                .variant(ButtonVariant::Secondary)
                                .compact(true)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.open_url("https://github.com/adxptived/zap");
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
                .when_some(self.update_status.clone(), |el, msg| {
                    el.child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.success)
                            .child(msg),
                    )
                });

            let links_card = section_card(
                theme,
                self.tr("Links & support", "Ссылки и поддержка"),
                vec![
                    SettingRow::new(
                        self.tr("GitHub repository", "Репозиторий GitHub"),
                        Button::new("about-repo", self.tr("Open", "Открыть"))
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
                            .variant(ButtonVariant::Secondary)
                            .compact(true)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url(
                                    "https://github.com/adxptived/zap/blob/main/docs/BENCHMARKS.md",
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

            let info_card = section_card(
                theme,
                self.tr("Application info", "О приложении"),
                vec![
                    SettingRow::new(
                        self.tr("Version", "Версия"),
                        div()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child(format!("v{version} · Windows x64 · GPUI")),
                    )
                    .into_any_element(),
                    SettingRow::new(
                        self.tr("License", "Лицензия"),
                        div()
                            .text_size(px(12.))
                            .text_color(theme.text_secondary)
                            .child("Apache-2.0"),
                    )
                    .into_any_element(),
                ],
            );

            scroll_body = scroll_body
                .child(hero_card)
                .child(links_card)
                .child(info_card);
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
            // Fixed top header
            .child(
                div()
                    .px_6()
                    .py(px(4.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new("settings-back", self.tr("Back", "Назад"))
                            .variant(ButtonVariant::Ghost)
                            .icon("icons/arrow-left.svg")
                            .compact(true)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.focus.focus(window);
                                this.open_select = None;
                                this.app.screen = Screen::Main;
                                cx.notify();
                            })),
                    )
                    .child(KbdBadge::new("PgUp   PgDn   Esc")),
            )
            .child(
                div()
                    .px_6()
                    .text_size(px(26.))
                    .line_height(px(32.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.tr("Settings", "Настройки")),
            )
            .child(
                div()
                    .px_6()
                    .text_size(px(13.))
                    .text_color(theme.text_secondary)
                    .child(self.tr(
                        "Changes are saved automatically.",
                        "Изменения сохраняются автоматически.",
                    )),
            )
            .child(
                div().px_6().py_2().child(
                    SegmentedControl::new(
                        "settings-tabs",
                        vec![
                            self.tr("General", "Общие").into(),
                            self.tr("Explorer", "Проводник").into(),
                            self.tr("Status", "Статус").into(),
                            self.tr("About", "О программе").into(),
                        ],
                        self.settings_tab,
                    )
                    .tabs()
                    .on_select(cx.listener(|this, idx, _, cx| {
                        if this.settings_tab != *idx {
                            this.settings_tab = *idx;
                            this.open_select = None;
                            this.settings_scroll = gpui::ScrollHandle::new();
                            cx.notify();
                        }
                    })),
                ),
            )
            .children(status)
            .child(scroll_body)
            .into_any_element()
    }
}
