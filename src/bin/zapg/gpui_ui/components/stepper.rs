use std::rc::Rc;

use gpui::{div, prelude::*, px, svg, App, ElementId, IntoElement, Window};

use crate::gpui_ui::theme::Theme;

type ChangeHandler = Rc<dyn Fn(&isize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Stepper {
    id: ElementId,
    value: usize,
    min: usize,
    max: usize,
    disabled: bool,
    on_change: Option<ChangeHandler>,
}

impl Stepper {
    pub fn new(id: impl Into<ElementId>, value: usize, min: usize, max: usize) -> Self {
        Self {
            id: id.into(),
            value,
            min,
            max,
            disabled: false,
            on_change: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(&isize, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Stepper {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let can_dec = !self.disabled && self.value > self.min;
        let can_inc = !self.disabled && self.value < self.max;
        let on_change_dec = self.on_change.clone();
        let on_change_inc = self.on_change;
        let bg_hover = theme.bg_hover;
        let bg_active = theme.bg_active;

        let focus_color = theme.success;
        let container = div()
            .id(self.id)
            .flex()
            .items_center()
            .rounded(theme.radius_sm)
            .bg(theme.bg_base)
            .border_1()
            .border_color(theme.border_subtle)
            .child(
                div()
                    .id("stepper-dec")
                    .size(px(30.))
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_r_1()
                    .border_color(theme.border_subtle)
                    .when(can_dec, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(bg_hover))
                            .active(move |s| s.bg(bg_active))
                            .tab_index(0)
                            .focus(move |s| s.border_color(focus_color))
                            .on_click(move |_, window, cx| {
                                if let Some(ref cb) = on_change_dec {
                                    cb(&-1, window, cx);
                                }
                            })
                    })
                    .when(!can_dec, |el| el.opacity(0.35))
                    .child(
                        svg()
                            .path("icons/minus.svg")
                            .size(px(12.))
                            .text_color(theme.text_primary),
                    ),
            )
            .child(
                div()
                    .min_w(px(36.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(theme.font_mono.clone())
                    .text_size(px(12.5))
                    .text_color(theme.text_primary)
                    .child(self.value.to_string()),
            )
            .child(
                div()
                    .id("stepper-inc")
                    .size(px(30.))
                    .border_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_l_1()
                    .border_color(theme.border_subtle)
                    .when(can_inc, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(bg_hover))
                            .active(move |s| s.bg(bg_active))
                            .tab_index(0)
                            .focus(move |s| s.border_color(focus_color))
                            .on_click(move |_, window, cx| {
                                if let Some(ref cb) = on_change_inc {
                                    cb(&1, window, cx);
                                }
                            })
                    })
                    .when(!can_inc, |el| el.opacity(0.35))
                    .child(
                        svg()
                            .path("icons/plus.svg")
                            .size(px(12.))
                            .text_color(theme.text_primary),
                    ),
            );

        if self.disabled {
            container.opacity(0.45)
        } else {
            container
        }
    }
}
