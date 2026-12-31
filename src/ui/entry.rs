//! A single-line text field for the review dock.

use super::theme::*;
use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, ElementInputHandler,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, Role, ShapedLine, SharedString, TextAlign,
    TextRun, UTF16Selection, Window, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum Edit {
    Changed,
    Submit,
    Cancel,
}

pub(super) struct Entry {
    focus: FocusHandle,
    placeholder: &'static str,
    buffer: Buffer,
    line: Option<ShapedLine>,
    left: Pixels,
    scroll: Pixels,
    dragging: bool,
}

// Keep positions as byte offsets into the same string that GPUI shapes.
// Only native text services use UTF-16 offsets.
#[derive(Default)]
struct Buffer {
    text: SharedString,
    limit: usize,
    anchor: usize,
    head: usize,
    marked: Option<Range<usize>>,
}

fn bytes(text: &str, units: Range<usize>) -> Range<usize> {
    let offset = |target| {
        let mut n = 0;
        for (i, ch) in text.char_indices() {
            if n >= target {
                return i;
            }
            n += ch.len_utf16();
        }
        text.len()
    };
    offset(units.start)..offset(units.end.max(units.start))
}

fn single_line(s: &str, limit: usize) -> String {
    s.chars()
        .filter_map(|ch| match ch {
            '\n' | '\t' | '\u{2028}' | '\u{2029}' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(limit)
        .collect()
}

impl Buffer {
    fn selection(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn utf16(&self, range: Range<usize>) -> Range<usize> {
        let start = self.text[..range.start].encode_utf16().count();
        start..start + self.text[range].encode_utf16().count()
    }

    fn step(&self, forward: bool, extend: bool) -> usize {
        if self.anchor != self.head && !extend {
            if forward {
                self.selection().end
            } else {
                self.selection().start
            }
        } else if forward {
            self.text.ceil_char_boundary(self.head + 1)
        } else {
            self.text.floor_char_boundary(self.head.saturating_sub(1))
        }
    }

    fn replace(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        composing: bool,
        selection: Option<Range<usize>>,
    ) -> bool {
        let old = range
            .map(|r| bytes(&self.text, r))
            .or(self.marked.take())
            .unwrap_or_else(|| self.selection());
        let kept = self.text[..old.start].chars().count() + self.text[old.end..].chars().count();
        let insert = single_line(text, self.limit.saturating_sub(kept));
        let changed = self.text[old.clone()] != insert;
        let start = old.start;
        if changed {
            let mut updated = self.text.to_string();
            updated.replace_range(old, &insert);
            self.text = updated.into();
        }
        let end = start + insert.len();
        self.marked = (composing && start < end).then_some(start..end);
        // The IME reports its cursor relative to the new composition.
        if let Some(r) = selection {
            let relative = bytes(&insert, r);
            self.anchor = start + relative.start;
            self.head = start + relative.end;
        } else {
            self.anchor = end;
            self.head = end;
        }
        changed
    }
}

impl EventEmitter<Edit> for Entry {}

impl Focusable for Entry {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Entry {
    pub(super) fn new(placeholder: &'static str, max_chars: usize, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            placeholder,
            buffer: Buffer {
                limit: max_chars,
                ..Default::default()
            },
            line: None,
            left: px(0.),
            scroll: px(0.),
            dragging: false,
        }
    }

    pub(super) fn value(&self) -> &str {
        &self.buffer.text
    }

    /// Populate from the parent without feeding a Changed event back to it.
    pub(super) fn set(&mut self, value: String, cx: &mut Context<Self>) {
        let limit = self.buffer.limit;
        let text = single_line(&value, limit);
        self.buffer = Buffer {
            limit,
            head: text.len(),
            anchor: text.len(),
            text: text.into(),
            marked: None,
        };
        self.line = None;
        self.scroll = px(0.);
        self.dragging = false;
        cx.notify();
    }

    pub(super) fn focus_for_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.select_all(window, cx);
    }

    fn select(&mut self, pos: usize, extend: bool, window: &Window, cx: &mut Context<Self>) {
        if !extend {
            self.buffer.anchor = pos;
        }
        self.buffer.head = pos;
        window.notify_text_selection_changed(&self.focus);
        cx.notify();
    }

    fn hit(&self, x: Pixels) -> usize {
        let index = self
            .line
            .as_ref()
            .map_or(0, |line| line.closest_index_for_x(x - self.left));
        self.value().floor_char_boundary(index)
    }

    fn select_all(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.buffer.anchor = 0;
        self.select(self.value().len(), true, window, cx);
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        window.request_virtual_keyboard();
        cx.stop_propagation();
        self.dragging = event.click_count == 1;
        if self.dragging {
            self.select(
                self.hit(event.position.x),
                event.modifiers.shift,
                window,
                cx,
            );
        } else {
            self.select_all(window, cx);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let ctrl = (mods.control || (cfg!(target_os = "macos") && mods.platform)) && !mods.alt;
        if self.buffer.marked.is_some() {
            // A composition consumes its own confirmation or cancellation.
            // Neither keystroke should submit or close the surrounding dock.
            match key {
                "enter" => self.unmark_text(window, cx),
                "escape" | "esc" => self.replace_text_in_range(None, "", window, cx),
                _ => {}
            }
            return;
        }
        match key {
            "enter" if !event.is_held => cx.emit(Edit::Submit),
            "escape" | "esc" if !event.is_held => cx.emit(Edit::Cancel),
            "tab" if mods.shift => window.focus_prev(cx),
            "tab" => window.focus_next(cx),
            "a" if ctrl => self.select_all(window, cx),
            "c" | "x" if ctrl => {
                let selected = self.buffer.selection();
                if !selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(self.value()[selected].into()));
                    if key == "x" {
                        self.replace_text_in_range(None, "", window, cx);
                    }
                }
            }
            "v" if ctrl => {
                if let Some(item) = cx.read_from_clipboard() {
                    self.paste(item, window, cx);
                }
            }
            "home" => self.select(0, mods.shift, window, cx),
            "end" => self.select(self.value().len(), mods.shift, window, cx),
            "left" | "right" => {
                let pos = self.buffer.step(key == "right", mods.shift);
                self.select(pos, mods.shift, window, cx);
            }
            "backspace" | "delete" => {
                if self.buffer.selection().is_empty() {
                    self.buffer.anchor = self.buffer.step(key == "delete", true);
                }
                self.replace_text_in_range(None, "", window, cx);
            }
            // Consuming the keystroke also suppresses Windows WM_CHAR.
            _ if (!ctrl && !mods.alt && !mods.platform) || event.prefer_character_input => {
                if let Some(s) = &event.keystroke.key_char {
                    self.replace_text_in_range(None, s, window, cx);
                }
            }
            _ => {}
        }
    }

    fn edited(&mut self, changed: bool, window: &Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus);
        if changed {
            cx.emit(Edit::Changed);
        }
        cx.notify();
    }
}

impl EntityInputHandler for Entry {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let r = bytes(self.value(), range);
        *adjusted = Some(self.buffer.utf16(r.clone()));
        Some(self.value()[r].into())
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.value().encode_utf16().count())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.utf16(self.buffer.selection()),
            reversed: self.buffer.head < self.buffer.anchor,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = bytes(self.value(), range);
        self.buffer.anchor = r.start;
        self.select(r.end, true, window, cx);
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer.marked.clone().map(|r| self.buffer.utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.marked = None;
        self.edited(false, window, cx);
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.buffer.replace(range, text, false, None);
        self.edited(changed, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selection: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.buffer.replace(range, text, true, selection);
        self.edited(changed, window, cx);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        area: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let r = bytes(self.value(), range);
        let line = self.line.as_ref()?;
        let x = |i| (self.left + line.x_for_index(i)).clamp(area.left(), area.right());
        Some(Bounds::new(
            point(x(r.start), area.top()),
            size((x(r.end) - x(r.start)).max(px(1.)), area.size.height),
        ))
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.value()[..self.hit(position.x)].encode_utf16().count())
    }
}

impl Entry {
    fn paint(&mut self, area: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        window.handle_input(&self.focus, ElementInputHandler::new(area, cx.entity()), cx);
        let active = self.focus.is_focused(window);
        let empty = self.value().is_empty();
        let text: SharedString = if empty {
            self.placeholder.into()
        } else {
            self.buffer.text.clone()
        };
        let run = TextRun {
            len: text.len(),
            font: window.text_style().font(),
            color: rgb(if empty { MUTED } else { TEXT }).into(),
            ..Default::default()
        };
        let line = window.text_system().shape_line(text, px(13.), &[run], None);
        let caret = line.x_for_index(self.buffer.head);
        let available = (area.size.width - px(2.)).max(px(0.));
        self.scroll = if active && !empty {
            self.scroll
                .min(caret)
                .max(caret - available)
                .min((line.width() - available).max(px(0.)))
        } else {
            px(0.)
        };
        self.left = area.left() - self.scroll;
        let x = |i| self.left + line.x_for_index(i);
        window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
            let selection = self.buffer.selection();
            if active && !selection.is_empty() {
                let rect = Bounds::from_corners(
                    point(x(selection.start), area.top()),
                    point(x(selection.end), area.bottom()),
                );
                window.paint_quad(fill(rect, rgb(SELECTED)));
            }
            let _ = line.paint(
                point(self.left, area.top()),
                area.size.height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            if active {
                if let Some(mark) = &self.buffer.marked {
                    let rect = Bounds::from_corners(
                        point(x(mark.start), area.bottom() - px(1.)),
                        point(x(mark.end), area.bottom()),
                    );
                    window.paint_quad(fill(rect, rgb(ACCENT)));
                }
                if selection.is_empty() {
                    let rect = Bounds::new(
                        point(self.left + caret, area.top() + px(1.)),
                        size(px(1.5), area.size.height - px(2.)),
                    );
                    window.paint_quad(fill(rect, rgb(ACCENT)));
                }
            }
        });
        self.line = Some(line);
    }
}

impl Render for Entry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entry = cx.entity();
        div()
            .id(&self.focus)
            .role(Role::TextInput)
            .aria_label(self.placeholder)
            .aria_value(self.buffer.text.clone())
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .h(px(24.))
            .flex_none()
            .px(px(6.))
            .font_family(JP)
            .bg(rgb(INSET))
            .rounded(px(2.))
            .border_1()
            .border_color(rgb(RULE))
            .focus(|s| s.border_color(rgb(ACCENT)))
            .on_key_down(cx.listener(Self::key))
            .on_key_up(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::press))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                if this.dragging && e.dragging() {
                    this.select(this.hit(e.position.x), true, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |area, _, window, cx| {
                        entry.update(cx, |this, cx| this.paint(area, window, cx));
                    },
                )
                .w_full()
                .h(px(20.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ime_selection_is_relative_to_the_composition() {
        let mut b = Buffer {
            limit: 12,
            ..Default::default()
        };
        b.replace(None, "🎬前後", false, None);
        b.replace(Some(3..3), "かんじ", true, Some(1..2));
        assert_eq!(&*b.text, "🎬前かんじ後");
        assert_eq!(b.utf16(b.selection()), 4..5);
        b.replace(None, "漢字", true, Some(2..2));
        assert_eq!(b.utf16(b.marked.clone().unwrap()), 3..5);
        assert_eq!(b.utf16(b.selection()), 5..5);
        assert!(!b.replace(None, "漢字", false, None));
        assert!(b.marked.is_none());
        assert_eq!(&*b.text, "🎬前漢字後");
    }

    #[test]
    fn limit_counts_characters_and_preserves_unselected_text() {
        let mut b = Buffer {
            limit: 5,
            ..Default::default()
        };
        b.replace(None, "a\r\nb\tc\0", false, None);
        assert_eq!(&*b.text, "a b c");
        b.replace(Some(1..4), "動画🐈余り", true, Some(9..9));
        assert_eq!(&*b.text, "a動画🐈c");
        assert_eq!(b.utf16(b.selection()), 5..5);
        b.replace(None, "", false, None);
        assert_eq!(&*b.text, "ac");
        assert_eq!(b.selection(), 1..1);
    }

    #[test]
    fn cursor_steps_and_reversed_selection_stay_on_character_boundaries() {
        let mut b = Buffer {
            limit: 8,
            ..Default::default()
        };
        b.replace(None, "猫🐈", false, None);
        assert_eq!(b.step(true, true), 7);
        b.head = b.step(false, true);
        assert_eq!(b.selection(), 3..7);
        assert_eq!(b.step(true, false), 7);
        assert_eq!(b.step(false, false), 3);
        b.replace(None, "", false, None);
        assert_eq!(&*b.text, "猫");
        assert_eq!(b.step(false, false), 0);
        assert_eq!(bytes("猫🐈", 2..usize::MAX), 7..7);
    }
}
