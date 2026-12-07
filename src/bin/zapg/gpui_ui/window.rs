//! Window configuration and custom Stealth Mono titlebar.

use gpui::{
    div, prelude::*, px, size, svg, App, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowControlArea, WindowOptions,
};

use super::theme::Theme;

pub const INITIAL_WIDTH: f32 = 440.0;
pub const INITIAL_HEIGHT: f32 = 520.0;
pub const MIN_WIDTH: f32 = 440.0;
pub const MIN_HEIGHT: f32 = 420.0;

pub fn window_options(cx: &mut App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(INITIAL_WIDTH), px(INITIAL_HEIGHT)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(MIN_WIDTH), px(MIN_HEIGHT))),
        titlebar: Some(TitlebarOptions {
            title: Some(SharedString::from("Zap")),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        ..Default::default()
    }
}

pub fn render_titlebar(theme: &Theme) -> impl IntoElement {
    div()
        .id("titlebar")
        .h(px(36.))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .px_3()
        .bg(theme.bg_base)
        .border_b_1()
        .border_color(theme.border_subtle)
        .child(
            div()
                .id("titlebar-drag")
                .window_control_area(WindowControlArea::Drag)
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    svg()
                        .path("icons/zap.svg")
                        .size(px(14.))
                        .text_color(theme.text_primary),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child("Zap"),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .id("titlebar-min")
                        .window_control_area(WindowControlArea::Min)
                        .size(px(26.))
                        .rounded(theme.radius_sm)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.bg_hover))
                        .active(|s| s.bg(theme.bg_active))
                        .child(
                            svg()
                                .path("icons/minimize.svg")
                                .size(px(13.))
                                .text_color(theme.text_secondary),
                        ),
                )
                .child(
                    div()
                        .id("titlebar-close")
                        .window_control_area(WindowControlArea::Close)
                        .size(px(26.))
                        .rounded(theme.radius_sm)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.danger_soft))
                        .active(|s| s.bg(theme.danger))
                        .child(
                            svg()
                                .path("icons/x.svg")
                                .size(px(13.))
                                .text_color(theme.text_secondary),
                        ),
                ),
        )
}
