// The sample has no worker, pipe or operation controls. Dragging only changes
// placement in the owning settings view, using its normal save/error handling.
struct Sample {
    owner: gpui::WeakEntity<ZapRootView>,
    screen: Screen,
    status: StatusSettings,
    language: Language,
    focus: FocusHandle,
    grab: Option<(i32, i32)>,
}

pub fn preview(status: StatusSettings, language: Language, cx: &mut Context<ZapRootView>) {
    let owner = cx.weak_entity();
    let failed = if language == Language::Russian {
        "Не удалось показать образец"
    } else {
        "Could not show the sample"
    };
    cx.defer(move |cx| {
        let result = screen(&status).and_then(|screen| {
            let placement = screen.place(&status);
            let parent = owner.clone();
            let handle = cx
                .open_window(options(), move |window, cx| {
                    cx.new(|cx| {
                        let focus = cx.focus_handle();
                        focus.focus(window);
                        cx.spawn_in(window, async |sample, cx| loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(16))
                                .await;
                            let Ok(next) = sample.update_in(cx, |this: &mut Sample, window, cx| {
                                this.tick(window, cx)
                            }) else {
                                break;
                            };
                            // SetWindowPos can synchronously enter GPUI; never hold a view borrow here.
                            if let Some((hwnd, place)) = next {
                                let _ = show(hwnd, place);
                            }
                        })
                        .detach();
                        Sample {
                            owner: parent,
                            screen,
                            status,
                            language,
                            focus,
                            grab: None,
                        }
                    })
                })
                .map_err(io::Error::other)?;
            cx.spawn(async move |cx| {
                let Ok(Ok(hwnd)) = handle.update(cx, |_, w, _| host_handle(w)) else {
                    return;
                };
                if show(hwnd, placement).is_err() {
                    let _ = handle.update(cx, |this, w, cx| {
                        let _ = this.owner.update(cx, |root, cx| {
                            root.action_error = Some(failed.into());
                            cx.notify();
                        });
                        w.remove_window();
                    });
                }
            })
            .detach();
            Ok(())
        });
        if result.is_err() {
            let _ = owner.update(cx, |root, cx| {
                root.action_error = Some(failed.into());
                cx.notify();
            });
        }
    });
}

impl Sample {
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<(isize, Placement)> {
        let Some(root) = self.owner.upgrade() else {
            window.remove_window();
            return None;
        };
        let parent = root.read(cx);
        if parent.current_screen() != crate::gpui_ui::views::root::AppScreen::Settings
            || parent.app.settings_draft.status != self.status
        {
            window.remove_window();
            return None;
        }
        let (dx, dy) = self.grab?;
        let point = cursor();
        let mut status = self.status.clone();
        let place = self.screen.dragged(&mut status, point.x - dx, point.y - dy);
        // Track only a drag begun in our own sample, even outside its bounds.
        if unsafe { GetAsyncKeyState(1) } >= 0 {
            self.grab = None;
            if status != self.status {
                self.status = status.clone();
                root.update(cx, |root, cx| {
                    root.app.settings_draft.status = status;
                    root.save_setting(false);
                    cx.notify();
                });
            }
        }
        Some((host_handle(window).ok()?, place))
    }
}

impl Render for Sample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.global::<Theme>().clone();
        let ru = self.language == Language::Russian;
        let docked = self.screen.bar.is_some();
        let hint = if ru {
            "Перетащите меня"
        } else {
            "Drag me"
        };
        let mut body = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .justify_center()
            .cursor(gpui::CursorStyle::OpenHand)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    let p = this.screen.place(&this.status);
                    let pt = cursor();
                    this.grab = Some((pt.x - p.x, pt.y - p.y));
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        svg()
                            .path("icons/zap.svg")
                            .size(px(16.))
                            .text_color(t.success),
                    )
                    .child(hint),
            );
        if !docked {
            body = body
                .gap(px(7.))
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("32 896"),
                )
                .child(div().text_color(t.text_secondary).child(
                    if self.status.placement == StatusPlacement::Taskbar {
                        if ru {
                            "Панель недоступна · обычное окно"
                        } else {
                            "Taskbar unavailable · floating window"
                        }
                    } else if ru {
                        "Пример · позиция сохранится при отпускании"
                    } else {
                        "Sample · release to save position"
                    },
                ));
        }
        div()
            .size_full()
            .flex()
            .items_center()
            .px(px(8.))
            .border_1()
            .border_color(t.border_strong)
            .bg(t.bg_surface)
            .text_color(t.text_primary)
            .font_family(t.font_sans)
            .text_size(px(12.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, e: &KeyDownEvent, w, _| {
                if e.keystroke.key == "escape" {
                    w.remove_window();
                }
            }))
            .child(body)
            .child(
                div()
                    .id("sample-close")
                    .cursor_pointer()
                    .text_size(px(18.))
                    .px(px(6.))
                    .child("×")
                    .on_click(cx.listener(|_, _, w, _| w.remove_window())),
            )
    }
}
