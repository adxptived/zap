use gpui::{div, prelude::*, px, App, IntoElement, SharedString, Window};

use crate::gpui_ui::theme::Theme;

#[derive(IntoElement)]
pub struct KbdBadge {
    text: SharedString,
}

impl KbdBadge {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into() }
    }
}

impl RenderOnce for KbdBadge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        div()
            .px(px(6.))
            .py(px(2.))
            .rounded(theme.radius_sm)
            .bg(theme.bg_surface)
            .border_1()
            .border_color(theme.border_subtle)
            .font_family(theme.font_mono.clone())
            .text_size(px(11.))
            .text_color(theme.text_muted)
            .child(self.text)
    }
}
