use gpui::{div, prelude::*, px, AnyElement, App, IntoElement, SharedString, Window};

use crate::gpui_ui::theme::Theme;

#[derive(IntoElement)]
pub struct SettingRow {
    label: SharedString,
    description: Option<SharedString>,
    disabled: bool,
    control: AnyElement,
}

impl SettingRow {
    pub fn new(label: impl Into<SharedString>, control: impl IntoElement) -> Self {
        Self {
            label: label.into(),
            description: None,
            disabled: false,
            control: control.into_any_element(),
        }
    }

    pub fn description(mut self, desc: impl Into<SharedString>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for SettingRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let mut left = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text_primary)
                    .child(self.label),
            );
        if let Some(desc) = self.description {
            left = left.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(theme.text_secondary)
                    .child(desc),
            );
        }

        let row = div()
            .w_full()
            .min_h(px(44.))
            .flex_none()
            .px(px(2.))
            .py(px(8.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.))
            .child(left)
            .child(self.control);

        if self.disabled {
            row.opacity(0.62)
        } else {
            row
        }
    }
}
