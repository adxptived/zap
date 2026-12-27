use std::rc::Rc;

use gpui::{div, prelude::*, px, App, ElementId, IntoElement, SharedString, Window};

use crate::gpui_ui::theme::Theme;

type SelectHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct SegmentedControl {
    id: ElementId,
    options: Vec<SharedString>,
    selected: usize,
    disabled: bool,
    tabs: bool,
    on_select: Option<SelectHandler>,
}

impl SegmentedControl {
    pub fn new(id: impl Into<ElementId>, options: Vec<SharedString>, selected: usize) -> Self {
        Self {
            id: id.into(),
            options,
            selected,
            disabled: false,
            tabs: false,
            on_select: None,
        }
    }

    pub fn tabs(mut self) -> Self {
        self.tabs = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let focus_color = theme.success;
        let mut container = div()
            .id(self.id)
            .flex()
            .items_center()
            .when(self.tabs, |el| {
                el.w_full()
                    .gap_3()
                    .border_b_1()
                    .border_color(theme.border_subtle)
            })
            .when(!self.tabs, |el| {
                el.p(px(2.))
                    .rounded(theme.radius_md)
                    .bg(theme.bg_surface)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .gap(px(2.))
            });

        for (idx, label) in self.options.into_iter().enumerate() {
            let active = idx == self.selected;
            let on_select = self.on_select.clone();
            let item = div()
                .id(("seg", idx))
                .border_color(gpui::transparent_black())
                .when(self.tabs, |el| {
                    el.flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(px(36.))
                        .text_size(px(13.))
                        .border_b_2()
                        .border_color(if active {
                            theme.success
                        } else {
                            gpui::transparent_black()
                        })
                })
                .when(!self.tabs, |el| {
                    el.border_1()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(5.))
                        .text_size(px(12.))
                })
                .font_weight(if active {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .bg(if active && !self.tabs {
                    theme.bg_active
                } else {
                    gpui::transparent_black()
                })
                .text_color(if self.tabs && active {
                    theme.success
                } else if active {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })
                .when(!self.disabled, |el| {
                    let hover_bg = theme.bg_active;
                    el.tab_index(0)
                        .focus(move |s| s.border_color(focus_color))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| {
                            if let Some(ref cb) = on_select {
                                cb(&idx, window, cx);
                            }
                        })
                })
                .child(label);
            container = container.child(item);
        }

        if self.disabled {
            container.opacity(0.4)
        } else {
            container
        }
    }
}
