//! One GPUI notice view for startup, handoff, selection and settings errors.
//! This intentionally has no retry, elevation or filesystem commands.
use super::{
    assets::ZapAssets,
    components::{Button, ButtonVariant},
    theme::Theme,
    window::render_titlebar,
};
use crate::i18n::pick;
use gpui::{
    div, prelude::*, px, size, App, Application, Bounds, ClipboardItem, Context, FocusHandle,
    KeyDownEvent, Window, WindowBounds,
};
use zap::{failure_report::Notice, settings::Language};

struct NoticeView {
    notice: Notice,
    lang: Language,
    focus: FocusHandle,
    copied: bool,
    ack: bool,
}
impl NoticeView {
    fn copy(&mut self, cx: &mut Context<Self>) {
        let n = &self.notice;
        cx.write_to_clipboard(ClipboardItem::new_string(format!(
            "{}\n{}\n{}",
            n.title, n.message, n.hint
        )));
        self.copied = true;
        cx.notify();
    }
}
impl Render for NoticeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.ack) {
            zap::failure_report::acknowledge();
        }
        let theme = cx.global::<Theme>().clone();
        let l = self.lang;
        let narrow =
            window.viewport_size().width < px(480.) || window.viewport_size().height < px(300.);
        let margin = if narrow { 18. } else { 24. };
        let label = if self.copied {
            pick(l, "Copied", "Скопировано")
        } else {
            pick(l, "Copy  ·  Ctrl+C", "Копировать  ·  Ctrl+C")
        };
        div()
            .id("notice")
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.bg_base)
            .text_color(theme.text_primary)
            .font_family(theme.font_sans.clone())
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                let key = e.keystroke.key.as_str();
                if key == "escape" {
                    w.remove_window();
                } else if e.keystroke.modifiers.control && key == "c" {
                    this.copy(cx);
                } else if key == "tab" {
                    if e.keystroke.modifiers.shift {
                        w.focus_prev()
                    } else {
                        w.focus_next()
                    }
                }
            }))
            .child(render_titlebar(&theme))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .px(px(margin))
                    .pt(px(if narrow { 10. } else { 20. }))
                    .pb(px(14.))
                    .gap(px(if narrow { 8. } else { 14. }))
                    .child(
                        div()
                            .id("notice-details")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(if narrow { 9. } else { 13. }))
                            .child(
                                div()
                                    .w_full()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(11.))
                                    .child(
                                        div()
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(if narrow { 30. } else { 36. }))
                                            .flex_none()
                                            .bg(theme.danger_soft)
                                            .child(
                                                gpui::svg()
                                                    .path("icons/alert-triangle.svg")
                                                    .size(px(if narrow { 16. } else { 20. }))
                                                    .text_color(theme.danger),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .text_size(px(if narrow { 19. } else { 24. }))
                                            .line_height(px(if narrow { 23. } else { 29. }))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(self.notice.title.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex_none()
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .child(self.notice.message.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .line_height(px(17.))
                                            .text_color(theme.success)
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(pick(l, "What to do", "Что можно сделать")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .line_height(px(19.))
                                            .text_color(theme.text_secondary)
                                            .child(self.notice.hint.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .pt(px(12.))
                            .gap(px(10.))
                            .child(
                                Button::new("notice-copy", label)
                                    .variant(ButtonVariant::Ghost)
                                    .compact(true)
                                    .on_click(cx.listener(|this, _, _, cx| this.copy(cx))),
                            )
                            .child(
                                Button::new(
                                    "notice-close",
                                    pick(l, "Close  ·  Esc", "Закрыть  ·  Esc"),
                                )
                                .variant(ButtonVariant::Primary)
                                .compact(true)
                                .on_click(|_, w, _| w.remove_window()),
                            ),
                    ),
            )
    }
}
pub fn launch(notice: Notice, lang: Language, ack: bool) -> bool {
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let signal = opened.clone();
    Application::new()
        .with_assets(ZapAssets)
        .run(move |cx: &mut App| {
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit()
                }
            })
            .detach();
            let mut options = super::window::window_options(cx);
            options.window_min_size = Some(size(px(410.), px(275.)));
            options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(530.), px(316.)),
                cx,
            )));
            if cx
                .open_window(options, move |window, cx| {
                    cx.set_global(Theme::from_appearance(window.appearance()));
                    window
                        .observe_window_appearance(|w, cx| {
                            cx.set_global(Theme::from_appearance(w.appearance()));
                            w.refresh();
                        })
                        .detach();
                    let view = cx.new(|cx| {
                        let focus = cx.focus_handle();
                        focus.focus(window);
                        NoticeView {
                            notice,
                            lang,
                            focus,
                            copied: false,
                            ack,
                        }
                    });
                    signal.store(true, std::sync::atomic::Ordering::Release);
                    view
                })
                .is_err()
            {
                cx.quit();
                return;
            }
            cx.activate(true);
        });
    opened.load(std::sync::atomic::Ordering::Acquire)
}
