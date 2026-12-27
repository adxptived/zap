use std::rc::Rc;

use gpui::{
    anchored, deferred, div, prelude::*, px, svg, App, Corner, ElementId, IntoElement,
    SharedString, Window,
};

use crate::gpui_ui::theme::Theme;

type ToggleHandler = Rc<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>;
type SelectHandler = Rc<dyn Fn(&usize, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Select {
    id: ElementId,
    options: Vec<SharedString>,
    selected: usize,
    open: bool,
    on_toggle: Option<ToggleHandler>,
    on_select: Option<SelectHandler>,
}

impl Select {
    pub fn new(
        id: impl Into<ElementId>,
        options: Vec<SharedString>,
        selected: usize,
        open: bool,
    ) -> Self {
        Self {
            id: id.into(),
            options,
            selected,
            open,
            on_toggle: None,
            on_select: None,
        }
    }

    pub fn on_toggle(
        mut self,
        handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_toggle = Some(Rc::new(handler));
        self
    }

    pub fn on_select(mut self, handler: impl Fn(&usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Select {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.global::<Theme>();
        let current = self
            .options
            .get(self.selected)
            .cloned()
            .unwrap_or_else(|| SharedString::from(""));

        let on_toggle = self.on_toggle;
        let on_select = self.on_select;
        let bg_surface = theme.bg_surface;
        let bg_hover = theme.bg_hover;
        let bg_active = theme.bg_active;
        let border_subtle = theme.border_subtle;
        let border_strong = theme.border_strong;
        let text_primary = theme.text_primary;
        let text_secondary = theme.text_secondary;
        let radius_sm = theme.radius_sm;
        let radius_md = theme.radius_md;

        let focus_color = theme.success;
        // Anchor at the trigger's right midpoint. Symmetric clearance keeps the
        // trigger visible when GPUI flips the popup above it near the bottom.
        const HEIGHT: f32 = 32.;
        const WIDTH: f32 = 176.;
        let mut root = div().relative().flex_none().child(
            div()
                .id(self.id)
                .min_w(px(WIDTH))
                .h(px(HEIGHT))
                .px(px(10.))
                .py(px(5.))
                .rounded(radius_sm)
                .bg(theme.bg_surface)
                .border_1()
                .border_color(if self.open {
                    border_strong
                } else {
                    border_subtle
                })
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .cursor_pointer()
                .hover(move |s| s.bg(bg_hover).border_color(border_strong))
                .active(move |s| s.bg(bg_active))
                .tab_index(0)
                .focus(move |s| s.border_color(focus_color))
                .on_click(move |ev, window, cx| {
                    if let Some(ref cb) = on_toggle {
                        cb(ev, window, cx);
                    }
                })
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(text_primary)
                        .child(current),
                )
                .child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .size(px(13.))
                        .text_color(text_secondary),
                ),
        );

        if self.open {
            let mut menu = div()
                // Deferred popup controls must never activate a row or settings
                // toggle underneath the menu, including in virtualized lists.
                .occlude()
                .min_w(px(WIDTH))
                .p(px(4.))
                .rounded(radius_md)
                .bg(bg_surface)
                .border_1()
                .border_color(border_strong)
                .shadow_md()
                .flex()
                .flex_col()
                .gap(px(2.));

            for (idx, opt) in self.options.into_iter().enumerate() {
                let is_sel = idx == self.selected;
                let on_select = on_select.clone();
                menu = menu.child(
                    div()
                        .id(("select-opt", idx))
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(radius_sm)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .cursor_pointer()
                        .bg(if is_sel {
                            bg_active
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(move |s| s.bg(bg_hover))
                        .tab_index(0)
                        .focus(move |s| s.border_color(focus_color))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if let Some(ref cb) = on_select {
                                cb(&idx, window, cx);
                            }
                        })
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(if is_sel { text_primary } else { text_secondary })
                                .child(opt),
                        )
                        .when(is_sel, |row| {
                            row.child(
                                svg()
                                    .path("icons/check.svg")
                                    .size(px(12.))
                                    .text_color(text_primary),
                            )
                        }),
                );
            }

            root = root.child(
                deferred(
                    div()
                        .absolute()
                        .right_0()
                        .top(px(HEIGHT / 2.))
                        .size_0()
                        .child(
                            anchored()
                                .anchor(Corner::TopRight)
                                .child(div().py(px(HEIGHT / 2. + 4.)).child(menu)),
                        ),
                )
                .with_priority(1),
            );
        }

        root
    }
}
