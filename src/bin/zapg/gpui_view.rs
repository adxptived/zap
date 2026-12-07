//! GPUI frontend. The controller and deletion worker remain toolkit-neutral.
use std::time::Duration;

use gpui::{
    div, prelude::*, px, rgb, size, uniform_list, AnyElement, App, Application, Bounds,
    ClipboardItem, Context, ExternalPaths, FocusHandle, SharedString, Window, WindowAppearance,
    WindowBounds, WindowOptions,
};
use zap::{
    parallelism,
    settings::{DefaultMode, Language, MenuLayout},
    size as stats, stop,
};

use crate::app::{should_auto_close, ItemState, Screen, ZapApp};
use crate::i18n::{files_word, folders_word, items_word, links_word, localize_error, pick};

pub fn run(controller: ZapApp) {
    Application::new().run(move |cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(500.), px(660.)), cx);
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        if let Err(err) = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(400.), px(350.))),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| View::new(controller, window, cx)),
        ) {
            eprintln!("Could not open Zap: {err}");
            cx.quit();
        }
        cx.activate(true);
    });
}

struct View {
    app: ZapApp,
    focus: FocusHandle,
    close_prompt: bool,
    close_after_stop: bool,
    action_error: Option<String>,
}

impl View {
    fn new(app: ZapApp, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window);
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            view.update(cx, |this, cx| {
                if !this.app.is_running() {
                    return true;
                }
                if !this.close_after_stop {
                    this.close_prompt = true;
                }
                cx.notify();
                false
            })
            .unwrap_or(true)
        });
        cx.spawn_in(window, async |view, cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(125))
                .await;
            if !view
                .update_in(cx, |this: &mut Self, window, cx| this.poll(window, cx))
                .unwrap_or(false)
            {
                break;
            }
        })
        .detach();
        Self {
            app,
            focus,
            close_prompt: false,
            close_after_stop: false,
            action_error: None,
        }
    }

    fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let active = self.app.is_running()
            || self.app.total_size_calculating
            || self.app.batch_collecting.is_some()
            || self.app.batch_session.is_some();
        self.app.poll_events();
        self.app.poll_batch_collection();
        self.app.poll_batch_session();
        if self.app.total_size_calculating && self.app.total_size.lock().is_ok_and(|s| s.is_some())
        {
            self.app.total_size_calculating = false;
        }
        if self.close_after_stop && !self.app.is_running() {
            window.remove_window();
            return false;
        }
        let counts = self.app.status_counts();
        if should_auto_close(&self.app, &counts)
            && self
                .app
                .finished_at
                .is_some_and(|at| at.elapsed() >= Duration::from_millis(900))
        {
            window.remove_window();
            return false;
        }
        #[cfg(windows)]
        if active {
            let total = self.app.items.len().max(1);
            self.app
                .update_taskbar(counts.done as f32 / total as f32, &counts);
        }
        if active {
            cx.notify();
        }
        true
    }

    fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
        pick(self.app.lang, en, ru)
    }

    fn can_start(&self) -> bool {
        !self.app.is_running()
            && self.app.batch_collecting.is_none()
            && !self.app.items.is_empty()
            && self.app.thread_error().is_none()
            && (!self.app.has_dangerous_paths || self.app.danger_confirmed)
    }

    fn button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .px_3()
            .py_2()
            .rounded_lg()
            .border_1()
            .border_color(rgb(0x4a628b))
            .bg(rgb(0x30456b))
            .text_color(rgb(0xffffff))
            .font_weight(gpui::FontWeight::MEDIUM)
            .hover(|s| s.bg(rgb(0x42618f)).border_color(rgb(0x83a7e1)))
            .active(|s| s.bg(rgb(0x263b60)))
            .focus(|s| s.border_color(rgb(0x9cc2ff)).shadow_md())
            .cursor_pointer()
            .child(label.into())
            .on_click(cx.listener(move |this, _, window, cx| {
                action(this, window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn primary_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(id)
            .px_4()
            .py_2()
            .rounded_lg()
            .bg(rgb(0x3b9b77))
            .text_color(rgb(0xffffff))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .hover(|s| s.bg(rgb(0x4bbd91)))
            .active(|s| s.bg(rgb(0x2d7b60)))
            .focus(|s| s.border_1().border_color(rgb(0xc0ffe5)))
            .cursor_pointer()
            .child(label.into())
            .on_click(cx.listener(move |this, _, window, cx| {
                action(this, window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn toggle(
        &self,
        id: &'static str,
        text: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        self.button(
            id,
            format!("{} {text}", if enabled { "✓" } else { "○" }),
            cx,
            move |this, _, _| action(this),
        )
    }

    fn pick_paths(&mut self, folders: bool, cx: &mut Context<Self>) {
        let result = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let Ok(result) = result.await else { return };
            let _ = view.update(cx, |this, cx| {
                if this.app.is_running() {
                    return;
                }
                match result {
                    Ok(Some(paths)) => {
                        this.app.add_dropped_paths(paths);
                        this.action_error = None;
                    }
                    Ok(None) => return,
                    Err(error) => this.action_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close(&mut self, window: &mut Window) {
        if !self.app.is_running() {
            window.remove_window();
        } else if !self.close_after_stop {
            self.close_prompt = true;
        }
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let draft = &self.app.settings_draft;
        let mut body = div()
            .id("settings")
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .flex_1()
            .child(div().text_xl().child(self.tr("Settings", "Настройки")))
            .child(self.button(
                "language",
                format!("{}: {:?}", self.tr("Language", "Язык"), draft.language),
                cx,
                |this, _, _| {
                    let state = &mut this.app.settings_draft.language;
                    *state = match *state {
                        Language::Auto => Language::English,
                        Language::English => Language::Russian,
                        Language::Russian => Language::Auto,
                    };
                },
            ))
            .child(self.button(
                "impact",
                format!(
                    "{}: {}",
                    self.tr("Computer load", "Нагрузка на компьютер"),
                    draft.impact.key()
                ),
                cx,
                |this, _, _| {
                    cycle_impact(&mut this.app.settings_draft.impact);
                },
            ))
            .child(self.button(
                "mode",
                format!(
                    "{}: {}",
                    self.tr("Default mode", "Режим по умолчанию"),
                    mode_label(draft.default_mode, self.app.lang)
                ),
                cx,
                |this, _, _| {
                    let mode = &mut this.app.settings_draft.default_mode;
                    *mode = match *mode {
                        DefaultMode::Delete => DefaultMode::Recycle,
                        DefaultMode::Recycle => DefaultMode::Shred,
                        DefaultMode::Shred => DefaultMode::Delete,
                    };
                },
            ))
            .child(self.thread_controls(draft.threads, true, cx))
            .child(self.toggle(
                "auto-close",
                self.tr("Close after success", "Закрывать после успеха"),
                draft.auto_close,
                cx,
                |this| this.app.settings_draft.auto_close ^= true,
            ))
            .child(self.toggle(
                "journal",
                self.tr("Record journal", "Вести журнал"),
                draft.journal,
                cx,
                |this| this.app.settings_draft.journal ^= true,
            ))
            .child(self.toggle(
                "notify",
                self.tr("Notify on failures", "Уведомлять об ошибках"),
                draft.notify_failures,
                cx,
                |this| this.app.settings_draft.notify_failures ^= true,
            ));
        #[cfg(windows)]
        {
            let menu = &draft.menu;
            body = body
                .child(
                    div()
                        .text_lg()
                        .child(self.tr("Explorer menu", "Меню Проводника")),
                )
                .child(self.toggle(
                    "menu",
                    self.tr("Enable menu", "Включить меню"),
                    menu.enabled,
                    cx,
                    |this| this.app.settings_draft.menu.enabled ^= true,
                ))
                .child(self.toggle(
                    "submenu",
                    self.tr("Use submenu", "Использовать подменю"),
                    menu.layout == MenuLayout::Submenu,
                    cx,
                    |this| {
                        let layout = &mut this.app.settings_draft.menu.layout;
                        *layout = if *layout == MenuLayout::Submenu {
                            MenuLayout::Flat
                        } else {
                            MenuLayout::Submenu
                        };
                    },
                ))
                .child(self.toggle(
                    "icons",
                    self.tr("Icons", "Значки"),
                    menu.icons,
                    cx,
                    |this| this.app.settings_draft.menu.icons ^= true,
                ))
                .child(self.toggle(
                    "menu-dialog",
                    self.tr("Confirmation dialog", "Диалог подтверждения"),
                    menu.show_dialog,
                    cx,
                    |this| this.app.settings_draft.menu.show_dialog ^= true,
                ))
                .child(self.toggle(
                    "menu-recycle",
                    self.tr("Recycle command", "Команда перемещения в корзину"),
                    menu.show_recycle,
                    cx,
                    |this| this.app.settings_draft.menu.show_recycle ^= true,
                ))
                .child(self.toggle(
                    "menu-delete",
                    self.tr("Permanent delete command", "Команда удаления навсегда"),
                    menu.show_quick_delete,
                    cx,
                    |this| this.app.settings_draft.menu.show_quick_delete ^= true,
                ))
                .child(self.toggle(
                    "background",
                    self.tr("Folder background", "Фон папки"),
                    menu.show_background,
                    cx,
                    |this| this.app.settings_draft.menu.show_background ^= true,
                ))
                .child(self.toggle(
                    "shift",
                    self.tr("Only with Shift", "Только с Shift"),
                    menu.shift_only,
                    cx,
                    |this| this.app.settings_draft.menu.shift_only ^= true,
                ));
        }
        if let Some((status, _)) = &self.app.settings_status {
            body = body.child(status.clone());
        }
        body.child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(
                    self.button("back", self.tr("Back", "Назад"), cx, |this, _, _| {
                        this.app.screen = Screen::Main
                    }),
                )
                .child(self.button(
                    "save",
                    self.tr("Save", "Сохранить"),
                    cx,
                    |this, _, _| this.app.save_settings(),
                ))
                .child(self.button(
                    "open-journal",
                    self.tr("Open journal", "Открыть журнал"),
                    cx,
                    |this, _, _| this.app.open_journal(this.app.lang),
                )),
        )
        .into_any_element()
    }

    fn thread_controls(
        &self,
        threads: Option<usize>,
        settings: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(format!(
                "{}: {}",
                self.tr("Workers", "Потоки"),
                parallelism::worker_count_for(
                    threads,
                    if settings {
                        self.app.settings_draft.impact
                    } else {
                        self.app.impact
                    }
                )
            ))
            .child(self.button("thread-minus", "−", cx, move |this, _, _| {
                this.adjust_threads(settings, -1)
            }))
            .child(self.button("thread-plus", "+", cx, move |this, _, _| {
                this.adjust_threads(settings, 1)
            }))
            .child(self.button(
                "thread-auto",
                self.tr("Auto", "Авто"),
                cx,
                move |this, _, _| {
                    if settings {
                        this.app.settings_draft.threads = None;
                    } else {
                        this.app.threads_enabled = false;
                    }
                },
            ))
            .into_any_element()
    }

    fn adjust_threads(&mut self, settings: bool, delta: isize) {
        let (threads, impact) = if settings {
            (
                self.app.settings_draft.threads,
                self.app.settings_draft.impact,
            )
        } else {
            (self.app.parsed_threads(), self.app.impact)
        };
        let n = parallelism::worker_count_for(threads, impact)
            .saturating_add_signed(delta)
            .clamp(1, parallelism::MAX_WORKERS);
        if settings {
            self.app.settings_draft.threads = Some(n);
        } else {
            self.app.threads_enabled = true;
            self.app.threads_text = n.to_string();
        }
    }

    fn render_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let running = self.app.is_running();
        let counts = self.app.status_counts();
        let len = self.app.items.len();
        let mut body = div().flex().flex_col().gap_3().flex_1().min_h_0().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_xl()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Zap"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgb(0x8d9ab2))
                                .child(if len == 0 {
                                    self.tr("Fast, safe deletion", "Быстрое и безопасное удаление")
                                } else {
                                    self.tr("Review selected items", "Проверьте выбранные объекты")
                                }),
                        ),
                )
                .when(!running, |header| {
                    header.child(self.button(
                        "settings",
                        self.tr("Settings", "Настройки"),
                        cx,
                        |this, _, _| this.app.open_settings(),
                    ))
                }),
        );
        if len == 0 {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_6()
                    .rounded_lg()
                    .border_1()
                    .border_dashed()
                    .border_color(rgb(0x71809a))
                    .bg(rgb(0x202b3d))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(self.tr("Ready when you are", "Готово к работе")),
                    )
                    .child(div().text_sm().text_color(rgb(0xb0b9c8)).child(self.tr(
                        "Drop files or folders here to get started.",
                        "Перетащите сюда файлы или папки, чтобы начать.",
                    )))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(self.button(
                                "browse-files",
                                self.tr("Choose files…", "Выбрать файлы…"),
                                cx,
                                |this, _, cx| this.pick_paths(false, cx),
                            ))
                            .child(self.button(
                                "browse-folders",
                                self.tr("Choose folders…", "Выбрать папки…"),
                                cx,
                                |this, _, cx| this.pick_paths(true, cx),
                            )),
                    ),
            );
        } else {
            if let Some(bytes) = self.app.total_size.lock().ok().and_then(|value| *value) {
                body = body.child(format!(
                    "{len} {} · {}",
                    items_word(self.app.lang, len as u64),
                    stats::format_size(bytes)
                ));
            } else {
                body = body.child(format!("{len} {}", items_word(self.app.lang, len as u64)));
            }
            body = body.child(
                uniform_list(
                    "targets",
                    len,
                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .filter_map(|ix| {
                                let item = this.app.items.get(ix)?;
                                let state = match &item.state {
                                    ItemState::Pending => "○",
                                    ItemState::Running => "…",
                                    ItemState::Done => "✓",
                                    ItemState::Failed(_) => "!",
                                };
                                let mut row = div()
                                    .id(ix)
                                    .h_8()
                                    .flex()
                                    .gap_2()
                                    .items_center()
                                    .child(state)
                                    .child(
                                        div()
                                            .flex_1()
                                            .truncate()
                                            .child(item.path.display().to_string()),
                                    );
                                if !this.app.is_running() && this.app.finished.is_none() {
                                    row = row.child(this.button(
                                        "remove-path",
                                        "×",
                                        cx,
                                        move |this, _, _| this.app.remove_item(ix),
                                    ));
                                }
                                Some(row)
                            })
                            .collect()
                    }),
                )
                .min_h(px(100.))
                .flex_1(),
            );
        }
        if self.app.batch_collecting.is_some() {
            body = body.child(self.tr(
                "Collecting Explorer selection…",
                "Собираем выделение Проводника…",
            ));
        }
        if running || self.app.finished.is_some() {
            let cancelled = self.app.items.iter().filter(|item| matches!(&item.state, ItemState::Failed(err) if err == "cancelled by user")).count();
            let total = len.max(1);
            let done = counts.done.saturating_add(counts.failed);
            let fraction = (done as f32 / total as f32).clamp(0.0, 1.0);
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_lg()
                    .bg(rgb(0x202b3d))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .child(div().text_sm().child(if running {
                                self.tr("Working", "Выполняется")
                            } else if counts.failed == 0 {
                                self.tr("Completed", "Завершено")
                            } else {
                                self.tr("Completed with issues", "Завершено с ошибками")
                            }))
                            .child(format!("{:.0}%", fraction * 100.0)),
                    )
                    .child(
                        div().h_2().rounded_full().bg(rgb(0x101722)).child(
                            div()
                                .h_2()
                                .rounded_full()
                                .bg(if counts.failed == 0 {
                                    rgb(0x58b88b)
                                } else {
                                    rgb(0xd99a55)
                                })
                                .w(px((fraction * 420.0).max(2.0))),
                        ),
                    ),
            );
            body = body.child(format!(
                "{}: {}  ·  {}: {}  ·  {}: {}",
                self.tr("Completed", "Завершено"),
                counts.done,
                self.tr("Failed", "Ошибки"),
                counts.failed.saturating_sub(cancelled),
                self.tr("Cancelled", "Отменено"),
                cancelled
            ));
            if running {
                if let Some(progress) = self.app.items.iter().find_map(|item| {
                    item.progress
                        .as_ref()
                        .filter(|_| matches!(item.state, ItemState::Running))
                }) {
                    body = body.child(format!(
                        "{}: {}",
                        self.tr("Processed", "Обработано"),
                        progress.position
                    ));
                }
                if let Some(elapsed) = self.app.active_elapsed() {
                    body = body.child(format!(
                        "{}: {:.1} s",
                        self.tr("Elapsed", "Прошло"),
                        elapsed.as_secs_f32()
                    ));
                }
            }
        }
        if self.app.dry_run && self.app.finished.is_some() {
            let s = self.app.preview_total;
            body = body.child(format!(
                "{}: {} {} · {} {} · {} {} · {}",
                self.tr("Preview", "Предпросмотр"),
                s.files,
                files_word(self.app.lang, s.files),
                s.dirs,
                folders_word(self.app.lang, s.dirs),
                s.links,
                links_word(self.app.lang, s.links),
                stats::format_size(s.bytes)
            ));
        }
        if counts.failed != 0 {
            body = body.child(
                div()
                    .id("failures")
                    .max_h(px(100.))
                    .overflow_y_scroll()
                    .children(
                        self.app
                            .items
                            .iter()
                            .filter_map(|item| match &item.state {
                                ItemState::Failed(err) => Some(div().child(format!(
                                    "{}: {}",
                                    item.path.display(),
                                    localize_error(err, self.app.lang)
                                ))),
                                _ => None,
                            })
                            .take(20),
                    ),
            );
            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.button(
                        "copy",
                        self.tr("Copy report", "Копировать отчёт"),
                        cx,
                        |this, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                this.app.failure_report(),
                            ));
                        },
                    ))
                    .when(
                        !running
                            && !self.app.dry_run
                            && !self.app.failed_paths().is_empty()
                            && !crate::app::elevation::is_elevated(),
                        |row| {
                            row.child(self.button(
                                "retry",
                                self.tr(
                                    "Retry failed as administrator",
                                    "Повторить ошибки от администратора",
                                ),
                                cx,
                                |this, window, _| {
                                    if let Err(err) = this.app.retry_failed_elevated() {
                                        this.action_error = Some(err.to_string());
                                    } else {
                                        window.remove_window();
                                    }
                                },
                            ))
                        },
                    ),
            );
        }
        if self.close_after_stop {
            return body
                .child(self.tr("Stopping…", "Останавливаем…"))
                .into_any_element();
        }
        if self.close_prompt {
            return body
                .child(self.tr("Deletion is in progress.", "Удаление ещё выполняется."))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.button(
                            "return",
                            self.tr("Return", "Вернуться"),
                            cx,
                            |this, _, _| this.close_prompt = false,
                        ))
                        .child(self.button(
                            "stop-close",
                            self.tr("Stop and close", "Остановить и закрыть"),
                            cx,
                            |this, _, _| {
                                this.close_prompt = false;
                                this.close_after_stop = true;
                                stop::request_stop();
                            },
                        )),
                )
                .into_any_element();
        }
        if running {
            if stop::is_stop_requested() {
                return body
                    .child(self.tr("Stopping…", "Останавливаем…"))
                    .into_any_element();
            }
            let pause = if self.app.is_paused() {
                self.tr("Resume", "Продолжить")
            } else {
                self.tr("Pause", "Пауза")
            };
            return body
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            self.button("pause", pause, cx, |this, _, _| this.app.toggle_pause()),
                        )
                        .child(self.button("stop", self.tr("Stop", "Стоп"), cx, |_, _, _| {
                            stop::request_stop()
                        })),
                )
                .into_any_element();
        }
        if len != 0 {
            body = body
                .child(self.button(
                    "run-impact",
                    format!(
                        "{}: {}",
                        self.tr("Computer load", "Нагрузка на компьютер"),
                        self.app.impact.key()
                    ),
                    cx,
                    |this, _, _| cycle_impact(&mut this.app.impact),
                ))
                .child(self.thread_controls(self.app.parsed_threads(), false, cx))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(self.toggle(
                            "preview",
                            self.tr("Preview only", "Только предпросмотр"),
                            self.app.dry_run,
                            cx,
                            |this| this.app.dry_run ^= true,
                        ))
                        .child(self.toggle(
                            "recycle",
                            self.tr("Recycle", "В корзину"),
                            self.app.recycle,
                            cx,
                            |this| {
                                this.app.recycle ^= true;
                                if this.app.recycle {
                                    this.app.shred = false;
                                }
                            },
                        ))
                        .child(self.toggle(
                            "shred",
                            self.tr("Shred", "Затереть"),
                            self.app.shred,
                            cx,
                            |this| {
                                this.app.shred ^= true;
                                if this.app.shred {
                                    this.app.recycle = false;
                                }
                            },
                        )),
                );
            if self.app.shred {
                body = body.child(self.tr(
                    "Shredding is slower and writes extra data.",
                    "Затирание медленнее и выполняет дополнительную запись.",
                ));
            }
            if self.app.has_dangerous_paths {
                body = body.child(self.toggle(
                    "danger",
                    self.tr(
                        "Confirm deletion of protected paths",
                        "Подтверждаю удаление защищённых путей",
                    ),
                    self.app.danger_confirmed,
                    cx,
                    |this| this.app.danger_confirmed ^= true,
                ));
            }
        }
        if let Some(err) = &self.action_error {
            body = body.child(err.clone());
        }
        let mut actions = div()
            .flex()
            .flex_wrap()
            .justify_between()
            .gap_2()
            .child(self.button(
                "close",
                self.tr("Close", "Закрыть"),
                cx,
                |this, window, _| this.close(window),
            ));
        if self.can_start() {
            let title = if self.app.dry_run {
                self.tr("Preview", "Предпросмотр")
            } else if self.app.recycle {
                self.tr("Move to Recycle Bin", "Переместить в корзину")
            } else if self.app.shred {
                self.tr("Shred permanently", "Затереть навсегда")
            } else {
                self.tr("Delete permanently", "Удалить навсегда")
            };
            actions = actions.child(self.primary_button("start", title, cx, |this, _, _| {
                if this.can_start() {
                    this.app.start();
                }
            }));
        }
        body.child(actions).into_any_element()
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = matches!(
            window.appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let body = match self.app.screen {
            Screen::Main => self.render_main(cx),
            Screen::Settings => self.render_settings(cx),
        };
        div()
            .id("zap")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .p_4()
            .bg(rgb(if dark { 0x181c24 } else { 0xf4f6fb }))
            .text_color(rgb(if dark { 0xf2f5ff } else { 0x182238 }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                if !this.app.is_running() {
                    this.app.screen = Screen::Main;
                    this.app.add_dropped_paths(paths.paths().to_vec());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "escape" if this.close_prompt => this.close_prompt = false,
                    "escape" if this.app.screen == Screen::Settings => {
                        this.app.screen = Screen::Main
                    }
                    "escape" => this.close(window),
                    "enter" if this.app.screen == Screen::Main && this.can_start() => {
                        this.app.start()
                    }
                    _ => return,
                }
                cx.notify();
            }))
            .child(body)
    }
}

fn cycle_impact(impact: &mut parallelism::Impact) {
    use parallelism::Impact::*;
    *impact = match *impact {
        Low => Balanced,
        Balanced => Fast,
        Fast => Low,
    };
}

fn mode_label(mode: DefaultMode, lang: Language) -> &'static str {
    match mode {
        DefaultMode::Delete => pick(lang, "Delete", "Удалить"),
        DefaultMode::Recycle => pick(lang, "Recycle", "В корзину"),
        DefaultMode::Shred => pick(lang, "Shred", "Затереть"),
    }
}
