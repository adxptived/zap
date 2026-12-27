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
    large: bool,
    keyboard: bool,
    equal: bool,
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
            large: false,
            keyboard: true,
            equal: false,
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

    pub fn large(mut self) -> Self {
        self.large = true;
        self
    }

    pub fn equal(mut self) -> Self {
        self.equal = true;
        self
    }

    // Irreversible operations keep their explicit Ctrl+Enter path.
    pub fn pointer_only(mut self) -> Self {
        self.keyboard = false;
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
        let (bg, fg) = match self.variant {
            ButtonVariant::Primary => (theme.accent_bg, theme.accent_fg),
            ButtonVariant::Secondary => (theme.bg_surface, theme.text_primary),
            ButtonVariant::Ghost => (gpui::transparent_black(), theme.text_secondary),
            ButtonVariant::Danger => (theme.danger_soft, theme.danger),
        };
        let (height, padding, font, icon, radius) = if self.large {
            (44., 21., 14., 18., 12.)
        } else if self.compact {
            (30., 11., 12., 14., 7.)
        } else {
            (36., 16., 13., 16., 9.)
        };

        let mut el = div()
            .id(self.id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(if self.compact { 5. } else { 7. }))
            .rounded(px(radius))
            .border_1()
            .border_color(match self.variant {
                ButtonVariant::Primary => gpui::transparent_black(),
                ButtonVariant::Secondary => theme.border_subtle,
                ButtonVariant::Danger => theme.danger.opacity(0.35),
                ButtonVariant::Ghost => gpui::transparent_black(),
            })
            .bg(bg)
            .text_color(fg)
            .text_size(px(font))
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .h(px(height))
            .px(px(padding));
        if self.equal {
            el = el.flex_1().min_w_0();
        }

        if let Some(icon_path) = self.icon {
            el = el.child(
                svg()
                    .flex_none()
                    .path(icon_path)
                    .size(px(icon))
                    .text_color(fg),
            );
        }

        if !self.label.is_empty() {
            el = el.child(div().min_w_0().truncate().child(self.label));
        }

        if self.disabled {
            el.opacity(0.4)
        } else {
            let focus_border = match self.variant {
                ButtonVariant::Primary => theme.accent_fg,
                ButtonVariant::Secondary => theme.success,
                _ => theme.success,
            };
            let el = el
                .cursor_pointer()
                .hover({
                    let hover = theme.bg_hover;
                    move |s| {
                        if self.variant == ButtonVariant::Ghost {
                            s.bg(hover)
                        } else {
                            s.opacity(0.9)
                        }
                    }
                })
                .active(|s| s.opacity(0.74))
                .focus(move |s| s.border_color(focus_border))
                .tab_index(0);
            if let Some(handler) = self.on_click {
                el.on_click(move |ev, window, cx| {
                    if crate::gpui_ui::controls::button_activation_enabled(
                        self.keyboard,
                        matches!(ev, gpui::ClickEvent::Mouse(_)),
                        matches!(ev, gpui::ClickEvent::Keyboard(key)
                            if matches!(key.button, gpui::KeyboardButton::Space | gpui::KeyboardButton::Enter)),
                    ) {
                        handler(ev, window, cx);
                    }
                })
            } else {
                el
            }
        }
    }
}
