use std::rc::Rc;

use gpui::{
    div, prelude::*, px, svg, App, ClickEvent, ElementId, IntoElement, SharedString, Window,
};

use crate::gpui_ui::theme::Theme;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    label: SharedString,
    icon: Option<&'static str>,
    variant: ButtonVariant,
    disabled: bool,
    compact: bool,
    on_click: Option<ClickHandler>,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            variant: ButtonVariant::Secondary,
            disabled: false,
            compact: false,
            on_click: None,
        }
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn icon(mut self, path: &'static str) -> Self {
        self.icon = Some(path);
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let (bg, fg, border, hover_bg, active_bg, hover_border) = match self.variant {
            ButtonVariant::Primary => (
                theme.accent_bg,
                theme.accent_fg,
                theme.accent_bg,
                gpui::rgb(0xE4E4E7).into(),
                gpui::rgb(0xD4D4D8).into(),
                theme.accent_bg,
            ),
            ButtonVariant::Secondary => (
                theme.bg_surface,
                theme.text_primary,
                theme.border_subtle,
                theme.bg_hover,
                theme.bg_active,
                theme.border_strong,
            ),
            ButtonVariant::Ghost => (
                gpui::transparent_black(),
                theme.text_secondary,
                gpui::transparent_black(),
                theme.bg_hover,
                theme.bg_active,
                theme.border_subtle,
            ),
            ButtonVariant::Danger => (
                theme.danger_soft,
                theme.danger,
                theme.danger.opacity(0.35),
                theme.danger.opacity(0.22),
                theme.danger.opacity(0.32),
                theme.danger,
            ),
        };

        let mut el = div()
            .id(self.id)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .rounded(theme.radius_sm)
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .text_size(px(12.5))
            .font_weight(gpui::FontWeight::MEDIUM);

        if self.compact {
            el = el.px(px(8.)).py(px(4.));
        } else {
            el = el.px(px(12.)).py(px(7.));
        }

        if let Some(icon_path) = self.icon {
            el = el.child(svg().path(icon_path).size(px(14.)).text_color(fg));
        }

        if !self.label.is_empty() {
            el = el.child(self.label);
        }

        if self.disabled {
            el.opacity(0.4)
        } else {
            let focus_border = theme.border_strong;
            let el = el
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg).border_color(hover_border))
                .active(move |s| s.bg(active_bg))
                .focus(move |s| s.border_color(focus_border));
            if let Some(handler) = self.on_click {
                el.on_click(move |ev, window, cx| handler(ev, window, cx))
            } else {
                el
            }
        }
    }
}
