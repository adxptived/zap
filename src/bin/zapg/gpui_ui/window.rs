//! Window configuration and custom Zap titlebar.

use gpui::{
    div, prelude::*, px, size, svg, App, Bounds, SharedString, TitlebarOptions, WindowBounds,
    WindowControlArea, WindowOptions,
};

use super::theme::Theme;

pub const INITIAL_WIDTH: f32 = 620.0;
pub const INITIAL_HEIGHT: f32 = 720.0;
pub const MIN_WIDTH: f32 = 560.0;
pub const MIN_HEIGHT: f32 = 600.0;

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
        .h(px(38.))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .flex_none()
        .bg(theme.bg_base)
        .child(
            div()
                .id("titlebar-drag")
                .pl_4()
                .window_control_area(WindowControlArea::Drag)
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .size(px(22.))
                        .rounded(px(6.))
                        .bg(theme.bg_surface)
                        .border_1()
                        .border_color(theme.border_strong)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path("icons/zap.svg")
                                .size(px(13.))
                                .text_color(theme.accent_bg),
                        ),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text_primary)
                        .child("Zap"),
                )
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(theme.bg_surface)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .text_size(px(10.5))
                        .font_family(theme.font_mono.clone())
                        .text_color(theme.text_muted)
                        .child(concat!("v", env!("CARGO_PKG_VERSION"))),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .h_full()
                .child(
                    div()
                        .id("titlebar-min")
                        .window_control_area(WindowControlArea::Min)
                        .w(px(46.))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme.bg_hover))
                        .active(|s| s.bg(theme.bg_active))
                        .child(div().w(px(10.)).h(px(1.)).bg(theme.text_primary)),
                )
                .child(
                    div()
                        .id("titlebar-close")
                        .group("caption-close")
                        .window_control_area(WindowControlArea::Close)
                        .w(px(46.))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(gpui::rgb(0xc42b1c)).text_color(gpui::white()))
                        .active(|s| s.bg(gpui::rgb(0xa52316)).text_color(gpui::white()))
                        .child(
                            svg()
                                .path("icons/x.svg")
                                .size(px(18.))
                                .text_color(theme.text_primary)
                                .group_hover("caption-close", |s| s.text_color(gpui::white())),
                        ),
                ),
        )
}
