use std::time::{Duration, Instant};

use gpui::{
    div, prelude::*, px, svg, Context, ExternalPaths, FocusHandle, Focusable, ScrollHandle, Window,
};
use zap::{
    parallelism,
    settings::{Language, MenuLayout},
    stop,
};

use crate::app::{should_auto_close, Screen, ZapApp};
use crate::gpui_ui::actions::*;
use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::theme::Theme;
use crate::gpui_ui::window::render_titlebar;
use crate::i18n::pick;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AppScreen {
    Idle,
    Queue,
    Processing,
    Done,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenSelect {
    Language,
    DefaultMode,
}

pub struct ZapRootView {
    pub app: ZapApp,
    pub focus: FocusHandle,
    pub selected_index: Option<usize>,
    pub drag_over: bool,
    pub open_select: Option<OpenSelect>,
    pub close_prompt: bool,
    pub close_after_stop: bool,
    pub action_error: Option<String>,
    pub settings_scroll: ScrollHandle,
    pub last_poll_notify: Instant,
}

impl ZapRootView {
    pub fn new(app: ZapApp, window: &mut Window, cx: &mut Context<Self>) -> Self {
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
            let active = view
                .update(cx, |this, _| {
                    this.app.is_running()
                        || this.app.total_size_calculating
                        || this.app.batch_collecting.is_some()
                        || this.app.batch_session.is_some()
                })
                .unwrap_or(false);
            let delay = if active {
                Duration::from_millis(40)
            } else {
                Duration::from_millis(250)
            };
            cx.background_executor().timer(delay).await;
            if !view
                .update_in(cx, |this: &mut Self, window, cx| this.poll(window, cx))
                .unwrap_or(false)
            {
                break;
            }
        })
        .detach();

        let selected_index = if app.items.is_empty() { None } else { Some(0) };

        Self {
            app,
            focus,
            selected_index,
            drag_over: false,
            open_select: None,
            close_prompt: false,
            close_after_stop: false,
            action_error: None,
            settings_scroll: ScrollHandle::new(),
            last_poll_notify: Instant::now(),
        }
    }

    pub fn current_screen(&self) -> AppScreen {
        if self.app.screen == Screen::Settings {
            return AppScreen::Settings;
        }
        if self.app.is_running() {
            // Anti-flicker: if an operation finishes in < 150 ms, stay out of Processing
            // until it completes or 150 ms elapses.
            if self
                .app
                .started_at
                .is_some_and(|s| s.elapsed() < Duration::from_millis(150))
            {
                return AppScreen::Queue;
            }
            return AppScreen::Processing;
        }
        if self.app.finished.is_some() {
            return AppScreen::Done;
        }
        if !self.app.items.is_empty() {
            return AppScreen::Queue;
        }
        AppScreen::Idle
    }

    pub fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
        pick(self.app.lang, en, ru)
    }

    pub fn can_start(&self) -> bool {
        !self.app.is_running()
            && self.app.batch_collecting.is_none()
            && !self.app.items.is_empty()
            && self.app.thread_error().is_none()
            && (!self.app.has_dangerous_paths || self.app.danger_confirmed)
    }

    pub fn poll(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let was_active = self.app.is_running()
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
        let now_active = self.app.is_running()
            || self.app.total_size_calculating
            || self.app.batch_collecting.is_some()
            || self.app.batch_session.is_some();
        #[cfg(windows)]
        if was_active || now_active {
            let total = self.app.items.len().max(1);
            let frac = self
                .app
                .progress_fraction()
                .unwrap_or(counts.done as f32 / total as f32);
            self.app.update_taskbar(frac, &counts);
        }
        if (was_active || now_active)
            && self.last_poll_notify.elapsed() >= Duration::from_millis(33)
        {
            self.last_poll_notify = Instant::now();
            cx.notify();
        }
        true
    }

    pub fn pick_paths(&mut self, folders: bool, cx: &mut Context<Self>) {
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
                        if this.selected_index.is_none() && !this.app.items.is_empty() {
                            this.selected_index = Some(0);
                        }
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

    pub fn adjust_settings_threads(&mut self, delta: isize) {
        let n = parallelism::worker_count_for(
            self.app.settings_draft.threads,
            self.app.settings_draft.impact,
        )
        .saturating_add_signed(delta)
        .clamp(1, parallelism::MAX_WORKERS);
        self.app.settings_draft.threads = Some(n);
        self.app.save_settings_immediate(false);
    }

    pub fn toggle_language(&mut self, idx: usize) {
        self.app.settings_draft.language = match idx {
            0 => Language::Auto,
            1 => Language::English,
            _ => Language::Russian,
        };
        self.open_select = None;
        self.app.save_settings_immediate(true);
    }

    pub fn toggle_default_mode(&mut self, idx: usize) {
        use zap::settings::DefaultMode;
        self.app.settings_draft.default_mode = match idx {
            1 => DefaultMode::Recycle,
            2 => DefaultMode::Shred,
            _ => DefaultMode::Delete,
        };
        self.open_select = None;
        self.app.save_settings_immediate(false);
    }

    pub fn toggle_menu_layout(&mut self) {
        let layout = &mut self.app.settings_draft.menu.layout;
        *layout = if *layout == MenuLayout::Submenu {
            MenuLayout::Flat
        } else {
            MenuLayout::Submenu
        };
        self.app.save_settings_immediate(true);
    }

    fn close_or_prompt(&mut self, window: &mut Window) {
        if !self.app.is_running() {
            window.remove_window();
        } else if !self.close_after_stop {
            self.close_prompt = true;
        }
    }

    fn on_pick_files(&mut self, _: &PickFiles, _: &mut Window, cx: &mut Context<Self>) {
        if !self.app.is_running() {
            self.pick_paths(false, cx);
        }
    }

    fn on_pick_folders(&mut self, _: &PickFolders, _: &mut Window, cx: &mut Context<Self>) {
        if !self.app.is_running() {
            self.pick_paths(true, cx);
        }
    }

    fn on_cycle_mode(&mut self, _: &CycleMode, _: &mut Window, cx: &mut Context<Self>) {
        self.app.cycle_mode();
        cx.notify();
    }

    fn on_start_deletion(&mut self, _: &StartDeletion, _: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::Queue && self.can_start() {
            self.app.start();
            cx.notify();
        }
    }

    fn on_remove_selected(&mut self, _: &RemoveSelected, _: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::Queue {
            if let Some(idx) = self.selected_index {
                self.app.remove_item(idx);
                if self.app.items.is_empty() {
                    self.selected_index = None;
                } else if idx >= self.app.items.len() {
                    self.selected_index = Some(self.app.items.len() - 1);
                }
                cx.notify();
            }
        }
    }

    fn on_select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::Queue && !self.app.items.is_empty() {
            self.selected_index = Some(match self.selected_index {
                Some(i) if i > 0 => i - 1,
                _ => 0,
            });
            cx.notify();
        }
    }

    fn on_select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.current_screen() == AppScreen::Queue && !self.app.items.is_empty() {
            let max = self.app.items.len() - 1;
            self.selected_index = Some(match self.selected_index {
                Some(i) if i < max => i + 1,
                Some(_) => max,
                None => 0,
            });
            cx.notify();
        }
    }

    fn on_open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        if !self.app.is_running() {
            self.open_select = None;
            self.app.open_settings();
            cx.notify();
        }
    }

    fn on_toggle_pause(&mut self, _: &TogglePause, _: &mut Window, cx: &mut Context<Self>) {
        if self.app.is_running() {
            self.app.toggle_pause();
            cx.notify();
        }
    }

    fn on_escape_back(&mut self, _: &EscapeBack, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_select.is_some() {
            self.open_select = None;
        } else if self.close_prompt {
            self.close_prompt = false;
        } else {
            match self.current_screen() {
                AppScreen::Settings => {
                    self.app.screen = Screen::Main;
                }
                AppScreen::Processing => {
                    stop::request_stop();
                }
                AppScreen::Queue | AppScreen::Done => {
                    self.app.clear_items();
                    self.selected_index = None;
                    #[cfg(windows)]
                    self.app.update_taskbar(0.0, &self.app.status_counts());
                }
                AppScreen::Idle => {
                    self.close_or_prompt(window);
                }
            }
        }
        cx.notify();
    }
}

impl Focusable for ZapRootView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ZapRootView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let screen = self.current_screen();
        let key_ctx = match screen {
            AppScreen::Idle => "ZapMain",
            AppScreen::Queue => "ZapQueue",
            AppScreen::Processing => "ZapProcessing",
            AppScreen::Done => "ZapQueue",
            AppScreen::Settings => "ZapSettings",
        };

        let content = if self.close_after_stop {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(theme.text_secondary)
                .child(self.tr("Stopping…", "Останавливаем…"))
                .into_any_element()
        } else if self.close_prompt {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_4()
                .p_6()
                .child(
                    svg()
                        .path("icons/alert-triangle.svg")
                        .size(px(28.))
                        .text_color(theme.danger),
                )
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child(
                            self.tr("Deletion is still in progress", "Удаление ещё выполняется"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("prompt-return", self.tr("Return", "Вернуться"))
                                .variant(ButtonVariant::Secondary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.close_prompt = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(
                                "prompt-stop",
                                self.tr("Stop and close", "Остановить и закрыть"),
                            )
                            .variant(ButtonVariant::Danger)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_prompt = false;
                                this.close_after_stop = true;
                                stop::request_stop();
                                cx.notify();
                            })),
                        ),
                )
                .into_any_element()
        } else {
            match screen {
                AppScreen::Idle => self.render_main(&theme, cx),
                AppScreen::Queue => self.render_queue(&theme, cx),
                AppScreen::Processing | AppScreen::Done => self.render_progress(&theme, cx),
                AppScreen::Settings => self.render_settings(&theme, cx),
            }
        };

        div()
            .id("zap-root")
            .key_context("ZapRoot")
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.bg_base)
            .text_color(theme.text_primary)
            .font_family(theme.font_sans.clone())
            .border_1()
            .border_color(theme.border_subtle)
            .on_action(cx.listener(Self::on_pick_files))
            .on_action(cx.listener(Self::on_pick_folders))
            .on_action(cx.listener(Self::on_cycle_mode))
            .on_action(cx.listener(Self::on_start_deletion))
            .on_action(cx.listener(Self::on_remove_selected))
            .on_action(cx.listener(Self::on_select_prev))
            .on_action(cx.listener(Self::on_select_next))
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_toggle_pause))
            .on_action(cx.listener(Self::on_escape_back))
            .on_drag_move::<ExternalPaths>(cx.listener(|this, _, _, cx| {
                if !this.app.is_running() && !this.drag_over {
                    this.drag_over = true;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.drag_over = false;
                if !this.app.is_running() {
                    this.app.screen = Screen::Main;
                    this.app.add_dropped_paths(paths.paths().to_vec());
                    if this.selected_index.is_none() && !this.app.items.is_empty() {
                        this.selected_index = Some(0);
                    }
                    cx.notify();
                }
            }))
            .child(render_titlebar(&theme))
            .when(self.action_error.is_some(), |el| {
                let message = self.action_error.clone().unwrap_or_default();
                el.child(
                    div()
                        .id("action-error-banner")
                        .mx_3()
                        .mt_2()
                        .p_2()
                        .rounded(theme.radius_sm)
                        .bg(theme.danger.opacity(0.12))
                        .border_1()
                        .border_color(theme.danger.opacity(0.35))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(12.))
                                .text_color(theme.danger)
                                .child(message),
                        )
                        .child(
                            Button::new("dismiss-action-error", self.tr("Dismiss", "Закрыть"))
                                .variant(ButtonVariant::Ghost)
                                .compact(true)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.action_error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .id("zap-body")
                    .track_focus(&self.focus)
                    .key_context(key_ctx)
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(content),
            )
    }
}
