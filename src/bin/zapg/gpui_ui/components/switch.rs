use std::rc::Rc;

use gpui::{div, prelude::*, px, App, ClickEvent, ElementId, IntoElement, Window};

use crate::gpui_ui::theme::Theme;

type ToggleHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Switch {
    id: ElementId,
    checked: bool,
    disabled: bool,
    on_toggle: Option<ToggleHandler>,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            on_toggle: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_toggle(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let track_bg = if self.checked {
            theme.accent_bg
        } else {
            theme.bg_active
        };
        let track_border = if self.checked {
            theme.accent_bg
        } else {
            theme.border_strong
        };
        let knob_bg = if self.checked {
            theme.accent_fg
        } else {
            theme.text_secondary
        };

        let mut track = div()
            .id(self.id)
            .w(px(40.))
            .h(px(24.))
            .p(px(2.))
            .rounded_full()
            .border_1()
            .border_color(track_border)
            .bg(track_bg)
            .flex()
            .items_center()
            .when(self.checked, |el| el.justify_end())
            .when(!self.checked, |el| el.justify_start())
            .child(div().size(px(18.)).rounded_full().bg(knob_bg));

        if self.disabled {
            track.opacity(0.4)
        } else {
            let hover_border = theme.text_primary;
            track = track
                .cursor_pointer()
                .hover(move |s| s.border_color(hover_border))
                .focus(move |s| s.border_color(hover_border))
                .tab_index(0);
            if let Some(handler) = self.on_toggle {
                track.on_click(move |ev, window, cx| handler(ev, window, cx))
            } else {
                track
            }
        }
    }
}
