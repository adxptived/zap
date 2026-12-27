//! A single-path editor on GPUI's Windows input service. Clipboard text is only
//! read on a user command; parsing, metadata checks and queueing are separate.
use super::root::{AppScreen, ZapRootView};
use crate::gpui_ui::components::{Button, ButtonVariant};
use crate::gpui_ui::controls::{
    full_path_display,
    path_entry::{Draft, Issue, State},
};
use crate::gpui_ui::theme::Theme;
use gpui::{
    canvas, div, fill, point, prelude::*, px, size, AnyElement, Bounds, ClipboardItem, Context,
    CursorStyle, ElementInputHandler, EntityInputHandler, FocusHandle, KeyDownEvent, MouseButton,
    Pixels, Point, ShapedLine, TextRun, UTF16Selection, Window,
};
use std::{cell::RefCell, ops::Range, path::PathBuf, rc::Rc};

struct Geometry {
    origin: Point<Pixels>,
    line: ShapedLine,
}
pub(super) struct Manual {
    pub open: bool,
    pub input: Draft,
    focus: FocusHandle,
    geometry: Rc<RefCell<Option<Geometry>>>,
    dragging: bool,
}
impl Manual {
    pub fn new(focus: FocusHandle) -> Self {
        Self {
            open: false,
            input: Draft::default(),
            focus: focus.tab_index(0).tab_stop(true),
            geometry: Rc::new(RefCell::new(None)),
            dragging: false,
        }
    }
    fn click_offset(&self, x: Pixels) -> usize {
        self.geometry
            .borrow()
            .as_ref()
            .map_or(0, |g| g.line.closest_index_for_x(x - g.origin.x))
            .min(self.input.text.len())
    }
    fn close(&mut self) {
        self.input.reset();
        self.open = false;
        self.dragging = false;
        self.geometry.borrow_mut().take();
    }
}

// The off-platform scene host may render this control but must not resolve
// Windows paths against the host filesystem.
#[cfg(not(windows))]
fn inspect(_path: PathBuf) -> Result<(PathBuf, bool), Issue> {
    Err(Issue::Unsupported)
}

#[cfg(windows)]
fn inspect(path: PathBuf) -> Result<(PathBuf, bool), Issue> {
    use std::os::windows::fs::MetadataExt;
    let result =
        zap::protect::validate_delete_target(&path, false).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Issue::Missing,
            std::io::ErrorKind::PermissionDenied => Issue::Denied,
            _ => Issue::Unsupported,
        })?;
    if result.canonical.is_none()
        || result.metadata.file_attributes() & 0x400 != 0
        || !(result.metadata.is_file() || result.metadata.is_dir())
    {
        return Err(Issue::Unsupported);
    }
    Ok((path, result.metadata.is_dir()))
}

impl ZapRootView {
    fn accepts_manual(&self) -> bool {
        matches!(self.current_screen(), AppScreen::Idle | AppScreen::Queue)
            && !self.selection_blocked()
            && self.app.batch_collecting.is_none()
            && !self.app.report_locked()
            && self.path_detail.is_none()
            && !self.choose_mode
            && !self.close_after_stop
            && !self.close_prompt
    }
    pub(super) fn open_manual(&mut self, paste: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accepts_manual() {
            return;
        }
        if !self.manual.open {
            self.manual.input.reset();
            self.manual.open = true;
        }
        self.manual.focus.focus(window);
        if paste {
            self.manual
                .input
                .paste(cx.read_from_clipboard().and_then(|item| item.text()));
        }
        cx.notify();
    }
    pub(super) fn close_manual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.manual.close();
        self.focus.focus(window);
        cx.notify();
    }
    fn check_manual(&mut self, cx: &mut Context<Self>) {
        if !self.manual.open || !self.accepts_manual() {
            return;
        }
        let Some((rev, path)) = self.manual.input.begin_check() else {
            cx.notify();
            return;
        };
        if !self.fits_queue(std::slice::from_ref(&path)) {
            self.manual.input.reject(Issue::QueueLimit);
            cx.notify();
            return;
        }
        let task = cx.background_executor().spawn(async move { inspect(path) });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |this, cx| {
                if this.manual.open && this.accepts_manual() {
                    this.manual.input.finish_check(rev, result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn add_manual(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.manual.open || !self.accepts_manual() {
            return;
        }
        let State::Ready { path, .. } = &self.manual.input.state else {
            return;
        };
        // Explorer may have added a path while validation was in flight.
        if !self.fits_queue(std::slice::from_ref(path)) {
            self.manual.input.reject(Issue::QueueLimit);
            cx.notify();
            return;
        }
        let before = self.app.items.len();
        self.app.add_dropped_paths(vec![path.clone()]);
        self.action_error = None;
        self.notice = None;
        if self.app.items.len() > before {
            self.selected_index = Some(before);
            self.queue_scroll
                .scroll_to_item(before, gpui::ScrollStrategy::Center);
        } else {
            self.notice = Some(
                self.tr("Already in the queue", "Этот путь уже есть в очереди")
                    .to_owned(),
            );
        }
        self.close_manual(window, cx);
    }
    fn edit_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.manual.open || !self.manual.focus.is_focused(window) {
            return;
        }
        let key = &e.keystroke;
        let d = &mut self.manual.input;
        let shift = key.modifiers.shift;
        match (key.modifiers.control, key.key.as_str()) {
            (true, "a") => {
                d.anchor = 0;
                d.cursor = d.text.len();
            }
            (true, "c" | "x") => {
                let selected = d.selection();
                if !selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(d.text[selected].to_owned()));
                    if key.key == "x" {
                        d.erase(false);
                    }
                }
            }
            (false, "left" | "right") => d.horizontal(key.key == "right", shift),
            (false, "home" | "end") => {
                d.move_to(if key.key == "end" { d.text.len() } else { 0 }, shift)
            }
            (false, "delete" | "backspace") => d.erase(key.key == "delete"),
            (false, "enter") if d.marked.is_none() => {
                if !e.is_held {
                    self.check_manual(cx);
                }
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
    fn path_field(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let entry = &self.manual.input;
        let selection = entry.selection();
        let caret = entry.cursor;
        let empty = entry.text.is_empty();
        let rendered: gpui::SharedString = if empty {
            r"C:\Projects\photo.png".into()
        } else {
            entry.text.clone().into()
        };
        let ink = if empty {
            theme.text_muted
        } else {
            theme.text_primary
        };
        let border = theme.success;
        let highlight = theme.accent_bg.opacity(0.35);
        let entity = cx.entity();
        let focus = self.manual.focus.clone();
        let geometry = self.manual.geometry.clone();
        let surface = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                window.handle_input(&focus, ElementInputHandler::new(bounds, entity), cx);
                let style = window.text_style();
                let run = TextRun {
                    len: rendered.len(),
                    font: style.font(),
                    color: ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(rendered, px(14.), &[run], None);
                let measure = line.x_for_index(caret);
                let shift = (measure - bounds.size.width + px(5.)).max(px(0.));
                let origin = point(bounds.left() - shift, bounds.top());
                let height = bounds.size.height;
                if !selection.is_empty() {
                    let x = origin.x + line.x_for_index(selection.start);
                    let end = origin.x + line.x_for_index(selection.end);
                    window.paint_quad(fill(
                        Bounds::new(point(x, bounds.top()), size((end - x).max(px(1.)), height)),
                        highlight,
                    ));
                }
                let _ = line.paint(origin, height, window, cx);
                if focus.is_focused(window) && selection.is_empty() {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(origin.x + measure, bounds.top()),
                            size(px(1.5), height),
                        ),
                        border,
                    ));
                }
                *geometry.borrow_mut() = Some(Geometry { origin, line });
            },
        )
        .w_full()
        .h(px(24.));
        div()
            .id("manual-field")
            .w_full()
            .h(px(48.))
            .flex_none()
            .rounded(px(14.))
            .px_3()
            .border_1()
            .border_color(theme.border_strong)
            .bg(theme.bg_active)
            .cursor(CursorStyle::IBeam)
            .flex()
            .items_center()
            .track_focus(&self.manual.focus)
            .focus(move |s| s.border_color(border))
            .on_key_down(cx.listener(Self::edit_key))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                    this.manual.focus.focus(window);
                    let offset = this.manual.click_offset(e.position.x);
                    this.manual.dragging = e.click_count == 1;
                    if e.click_count >= 2 {
                        this.manual.input.anchor = 0;
                        this.manual.input.cursor = this.manual.input.text.len();
                    } else {
                        this.manual.input.move_to(offset, e.modifiers.shift);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if this.manual.dragging && e.pressed_button == Some(MouseButton::Left) {
                    let at = this.manual.click_offset(e.position.x);
                    this.manual.input.move_to(at, true);
                    cx.notify();
                } else {
                    this.manual.dragging = false;
                }
            }))
            .child(div().w_full().overflow_hidden().child(surface))
            .into_any_element()
    }

    pub(super) fn render_manual(&self, theme: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let d = &self.manual.input;
        let ready = matches!(d.state, State::Ready { .. });
        let checking = matches!(d.state, State::Checking);
        let hint=match &d.state{
            State::Editing=>self.tr("Type one absolute path or paste from Explorer.","Введите полный путь или вставьте его из Проводника."),
            State::Checking=>self.tr("Checking this path…","Проверяем путь…"),
            State::Ready{folder:true,..}=>self.tr("Folder found. Its contents will be included.","Папка найдена. Её содержимое тоже войдёт в очередь."),
            State::Ready{folder:false,..}=>self.tr("File found. Adding it does not delete it.","Файл найден. Добавление в очередь ничего не удаляет."),
            State::Rejected(issue)=>match issue{
                Issue::Multiple=>self.tr("Paste a single path, not a list.","Вставьте один путь, а не список."),
                Issue::Empty=>self.tr("Enter a path first.","Сначала введите путь."),
                Issue::Absolute=>self.tr("Use a drive path, e.g. C:\\Files\\notes.txt.","Укажите путь с буквой диска, например C:\\Files\\notes.txt."),
                Issue::Unsafe=>self.tr("Check the name. Roots, masks and special paths are not accepted.","Проверьте имя. Корни дисков, маски и специальные пути не принимаются."),
                Issue::Missing=>self.tr("Not found. Check the name and try again.","Путь не найден. Проверьте имя и попробуйте снова."),
                Issue::Denied=>self.tr("Protected path or access denied. Choose another item.","Защищённый путь или нет доступа. Выберите другой объект."),
                Issue::Unsupported=>self.tr("Cannot verify this item. Use the system picker for links or other locations.","Не удалось проверить путь. Для ссылок и других расположений используйте системный выбор."),
                Issue::Clipboard=>self.tr("No path text in the clipboard.","В буфере обмена нет текстового пути."),
                Issue::QueueLimit=>self.tr("Limit: 65,536 paths or 32 MiB of path data. Remove some queue items first.","Лимит: 65 536 путей или 32 МиБ текста путей. Сначала сократите очередь."),
                Issue::TooLong=>self.tr("The path is too long.","Слишком длинный путь."),
            },
        };
        let tint = if ready {
            theme.success
        } else if matches!(d.state, State::Rejected(_)) {
            theme.danger
        } else {
            theme.text_secondary
        };
        let mut card = div()
            .w_full()
            .max_w(px(475.))
            .p_5()
            .rounded(px(16.))
            .bg(theme.bg_surface)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(24.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(self.tr("Add a path", "Добавить путь")),
            )
            .child(self.path_field(theme, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new(
                            "manual-paste",
                            self.tr("Paste · Ctrl+V", "Вставить · Ctrl+V"),
                        )
                        .compact(true)
                        .variant(ButtonVariant::Ghost)
                        .on_click(
                            cx.listener(|this, _, window, cx| this.open_manual(true, window, cx)),
                        ),
                    )
                    .child(
                        Button::new("manual-clear", self.tr("Clear", "Очистить"))
                            .compact(true)
                            .variant(ButtonVariant::Ghost)
                            .disabled(d.text.is_empty() && d.state == State::Editing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.manual.input.reset();
                                this.manual.focus.focus(window);
                                cx.notify();
                            })),
                    ),
            )
            .child(div().text_color(tint).text_size(px(13.)).child(hint));
        if let State::Ready { path, .. } = &d.state {
            card = card.child(
                div()
                    .id("checked-path")
                    .track_scroll(&self.path_scroll)
                    .max_h(px(102.))
                    .overflow_y_scroll()
                    .rounded(px(14.))
                    .p_3()
                    .bg(theme.bg_active)
                    .font_family(theme.font_mono.clone())
                    .text_size(px(12.5))
                    .child(full_path_display(&path.display().to_string())),
            );
        }
        card = card.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("manual-cancel", self.tr("Cancel · Esc", "Отмена · Esc"))
                        .equal()
                        .on_click(cx.listener(|this, _, window, cx| this.close_manual(window, cx))),
                )
                .child(if ready {
                    Button::new("manual-add", self.tr("Add to queue", "В очередь"))
                        .equal()
                        .variant(ButtonVariant::Primary)
                        .on_click(cx.listener(|this, _, window, cx| this.add_manual(window, cx)))
                } else {
                    Button::new(
                        "manual-check",
                        if checking {
                            self.tr("Checking…", "Проверка…")
                        } else {
                            self.tr("Check · Enter", "Проверить · Enter")
                        },
                    )
                    .equal()
                    .variant(ButtonVariant::Primary)
                    .disabled(checking || d.marked.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.check_manual(cx)))
                }),
        );
        div()
            .id("path-sheet")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .items_center()
            .justify_center()
            .p_5()
            .child(card)
            .into_any_element()
    }
}

impl EntityInputHandler for ZapRootView {
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if !self.manual.open {
            return None;
        }
        let d = &self.manual.input;
        let bytes = d.bytes(r);
        *actual = Some(d.utf16(bytes.start)..d.utf16(bytes.end));
        Some(d.text[bytes].to_owned())
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if !self.manual.open {
            return None;
        }
        let d = &self.manual.input;
        let r = d.selection();
        Some(UTF16Selection {
            range: d.utf16(r.start)..d.utf16(r.end),
            reversed: d.anchor > d.cursor,
        })
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let d = &self.manual.input;
        let r = d.marked.as_ref()?;
        Some(d.utf16(r.start)..d.utf16(r.end))
    }
    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.manual.input.marked = None;
        cx.notify();
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.manual.open {
            self.manual.input.replace(r, text, None, false);
            cx.notify();
        }
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.manual.open {
            self.manual.input.replace(r, text, sel, true);
            cx.notify();
        }
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let view = self.manual.geometry.borrow();
        let g = view.as_ref()?;
        let bytes = self.manual.input.bytes(r);
        let x = (g.origin.x + g.line.x_for_index(bytes.start)).clamp(bounds.left(), bounds.right());
        let end = (g.origin.x + g.line.x_for_index(bytes.end)).clamp(bounds.left(), bounds.right());
        Some(Bounds::new(
            point(x, bounds.top()),
            size((end - x).max(px(1.)), bounds.size.height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        pos: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let ix = self.manual.click_offset(pos.x);
        self.manual
            .input
            .text
            .get(..ix)
            .map(|s| s.encode_utf16().count())
    }
}
