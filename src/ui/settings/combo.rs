//! The list is attached to the inspector, outside the scrolling page. Opening
//! a field never changes row positions or the page's content height.
use super::*;
use gpui::{App, Pixels, ScrollStrategy, Size, Stateful, UniformListScrollHandle, bounds, canvas};
use std::{cell::Cell, rc::Rc};

const ROW_HEIGHT: f32 = 24.;
const SEARCH_HEIGHT: f32 = 28.;

fn list_bounds(
    viewport: Size<Pixels>,
    field: Bounds<Pixels>,
    count: usize,
    search: bool,
) -> Bounds<Pixels> {
    let width = field.size.width.max(px(96.)).min(viewport.width - px(8.));
    let x = field.left().clamp(px(4.), viewport.width - width - px(4.));
    let overhead = px(2. + if search { SEARCH_HEIGHT } else { 0. });
    let above = field.top() - px(HEADER + 1.);
    let below = viewport.height - field.bottom() - px(5.);
    let rows = count.clamp(1, 9) as f32;
    // Choose the direction from the unfiltered height so typing never
    // moves the search field to the other side of its button.
    let desired = if search { 9. } else { rows };
    let down = below >= overhead + px(desired * ROW_HEIGHT) || below >= above;
    let room = if down { below } else { above };
    let visible = ((room - overhead) / px(ROW_HEIGHT)).floor().clamp(1., rows);
    let height = overhead + px(visible * ROW_HEIGHT);
    let y = if down {
        field.bottom() + px(1.)
    } else {
        field.top() - height - px(1.)
    };
    let bottom = viewport.height - height - px(4.);
    bounds(
        point(x, y.clamp(px(HEADER), bottom.max(px(HEADER)))),
        size(width, height),
    )
}

fn cursor_after(key: &str, current: usize, len: usize, visible_rows: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match key {
        "home" => 0,
        "end" => last,
        "up" => current.saturating_sub(1),
        "down" => (current + 1).min(last),
        "pageup" => current.saturating_sub(visible_rows),
        "pagedown" => (current + visible_rows).min(last),
        _ => return None,
    })
}

pub(super) enum Pick {
    Player(Command),
    Binding(&'static str),
    Format { audio: bool, codec: String },
    Refresh,
}

pub(super) type Row = (String, bool, Pick);
pub(super) const ACTIONS_ID: &str = "action-menu";
pub(super) const OUTPUT_ID: &str = "output-device";
pub(super) const VIDEO_ID: &str = "video-format";
pub(super) const AUDIO_ID: &str = "audio-format";

fn searchable(id: &str) -> bool {
    matches!(id, ACTIONS_ID | VIDEO_ID | AUDIO_ID)
}

pub(super) struct Menu {
    id: &'static str,
    viewport: Size<Pixels>,
    field: Bounds<Pixels>,
    rows: Vec<Row>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Menu {
    fn new(
        id: &'static str,
        viewport: Size<Pixels>,
        field: Bounds<Pixels>,
        rows: Vec<Row>,
    ) -> Self {
        let cursor = rows
            .iter()
            .position(|(_, selected, _)| *selected)
            .unwrap_or(0);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
        Self {
            id,
            viewport,
            field,
            rows,
            cursor,
            scroll,
        }
    }

    fn bounds(&self) -> Bounds<Pixels> {
        list_bounds(
            self.viewport,
            self.field,
            self.rows.len(),
            searchable(self.id),
        )
    }
}

impl Settings {
    pub(super) fn combo(
        &self,
        id: &'static str,
        label: &'static str,
        name: String,
        choices: impl Fn(&View) -> Vec<(String, bool, Command)> + 'static,
        cx: &Context<Self>,
    ) -> AnyElement {
        setting(
            label,
            self.command_button(id, label, name, choices, cx).flex_1(),
        )
    }

    pub(super) fn command_button(
        &self,
        id: &'static str,
        label: &'static str,
        name: String,
        choices: impl Fn(&View) -> Vec<(String, bool, Command)> + 'static,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        self.combo_button(
            id,
            label,
            name,
            move |s, cx| {
                choices(s.owner.read(cx))
                    .into_iter()
                    .map(|(name, selected, cmd)| (name, selected, Pick::Player(cmd)))
                    .collect()
            },
            cx,
        )
    }

    pub(super) fn combo_button(
        &self,
        id: &'static str,
        label: &'static str,
        name: String,
        choices: impl Fn(&Self, &App) -> Vec<Row> + 'static,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let open = self.menu.as_ref().is_some_and(|m| m.id == id);
        // The trigger may be nested inside a stepper or a scrolled page.
        // Capture its final window coordinates, independent of the click point.
        let anchor = Rc::new(Cell::new(Bounds::default()));
        let field = anchor.clone();
        let toggle = Rc::new(
            move |s: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
                if open {
                    s.dismiss_menu(cx);
                    return;
                }
                if searchable(id) {
                    s.editor.error = None;
                    s.editor.choices.update(cx, |entry, cx| {
                        entry.set(String::new(), cx);
                        entry.focus_for_edit(w, cx);
                    });
                }
                if id == OUTPUT_ID && !matches!(s.devices, Outputs::Ready(_)) {
                    s.refresh_outputs(cx);
                }
                s.menu = Some(Menu::new(
                    id,
                    w.viewport_size(),
                    field.get(),
                    choices(s, cx),
                ));
                cx.notify();
            },
        );
        let keyboard = toggle.clone();
        button_base(id, label)
            .role(Role::ComboBox)
            .aria_value(name.clone())
            .aria_expanded(open)
            .focusable()
            .tab_stop(true)
            .min_w_0()
            .h(px(23.))
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(if open { ACCENT } else { OUTLINE }))
            .hover(|s| s.border_color(rgb(MUTED)))
            .focus_visible(|s| s.border_color(rgb(ACCENT)))
            .px(px(7.))
            .gap(px(4.))
            .when(!open, |s| s.tooltip(tooltip(name.clone())))
            .child(div().min_w_0().flex_1().truncate().child(name))
            .child(if open { Icon::Up } else { Icon::Down }.draw(14., MUTED))
            .child(
                canvas(
                    move |bounds, _, _| anchor.set(bounds.dilate(px(1.))),
                    |_, _, _, _| {},
                )
                .absolute()
                .left_0()
                .top_0()
                .size_full(),
            )
            .on_key_down(cx.listener(move |s, event: &KeyDownEvent, w, cx| {
                if matches!(
                    event.keystroke.key.as_str(),
                    "up" | "down" | "f4" | "enter" | "space"
                ) {
                    cx.stop_propagation();
                    w.prevent_default();
                    if !event.is_held {
                        keyboard(s, w, cx);
                    }
                }
            }))
            .on_click(cx.listener(move |s, event, w, cx| {
                if matches!(event, gpui::ClickEvent::Mouse(_)) {
                    toggle(s, w, cx);
                }
            }))
    }

    pub(super) fn refresh_menu(
        &mut self,
        id: &'static str,
        build: impl Fn(&Self, &App) -> Vec<Row>,
        cx: &Context<Self>,
    ) {
        if let Some(menu) = &self.menu
            && menu.id == id
        {
            self.menu = Some(Menu::new(id, menu.viewport, menu.field, build(self, cx)));
        }
    }

    pub(super) fn refresh_search(&mut self, cx: &Context<Self>) {
        match self.menu.as_ref().map(|m| m.id) {
            Some(ACTIONS_ID) => self.refresh_menu(ACTIONS_ID, Self::action_items, cx),
            Some(VIDEO_ID) => self.refresh_menu(VIDEO_ID, |s, cx| s.formats(false, cx), cx),
            Some(AUDIO_ID) => self.refresh_menu(AUDIO_ID, |s, cx| s.formats(true, cx), cx),
            _ => {}
        }
    }

    pub(super) fn dismiss_menu(&mut self, cx: &mut Context<Self>) {
        if let Some(menu) = self.menu.take() {
            if searchable(menu.id) {
                self.editor.focus = true;
            }
            cx.notify();
        }
    }

    pub(super) fn accept_menu(&mut self, cx: &mut Context<Self>) {
        let Some(menu) = &self.menu else { return };
        let Some((_, _, pick)) = menu.rows.get(menu.cursor) else {
            return;
        };
        match pick {
            Pick::Player(command) => self.command(command.clone(), cx),
            Pick::Binding(action) => self.choose_action(action, cx),
            Pick::Format { audio, codec } => {
                self.formats_selected[usize::from(*audio)] = Some(codec.clone());
            }
            Pick::Refresh => {
                self.refresh_outputs(cx);
                self.refresh_menu(OUTPUT_ID, Self::output_items, cx);
                return;
            }
        }
        self.dismiss_menu(cx);
    }

    pub(super) fn menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        let key = event.keystroke.key.as_str();
        // The entry handles text, IME, Enter and Escape via Edit events.
        if searchable(menu.id)
            && !self.focus.is_focused(window)
            && !matches!(key, "up" | "down" | "pagedown" | "pageup" | "tab" | "f4")
        {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        let visible = (menu.scroll.0.borrow().base_handle.bounds().size.height / px(ROW_HEIGHT))
            .floor()
            .max(1.) as usize;
        if let Some(next) = cursor_after(key, menu.cursor, menu.rows.len(), visible) {
            menu.cursor = next;
            menu.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
            cx.notify();
        } else if !event.is_held {
            match key {
                "enter" | "space" => self.accept_menu(cx),
                "escape" | "esc" | "f4" => self.dismiss_menu(cx),
                "tab" => {
                    self.dismiss_menu(cx);
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn popup(&self, cx: &Context<Self>) -> Option<Div> {
        let menu = self.menu.as_ref()?;
        let area = menu.bounds();
        let search = searchable(menu.id);
        // Codec lists contain hundreds of entries. Only construct visible rows
        // when a menu is open, even when the transport refreshes during playback.
        let list = div()
            .id("combo-list")
            .role(Role::ListBox)
            .flex_1()
            .min_h_0()
            .w_full();
        let list = if menu.rows.is_empty() {
            list.child(
                div()
                    .h(px(ROW_HEIGHT))
                    .line_height(px(ROW_HEIGHT))
                    .px(px(8.))
                    .text_color(rgb(MUTED))
                    .child("候補がありません"),
            )
        } else {
            list.child(
                gpui::uniform_list(
                    "combo-options",
                    menu.rows.len(),
                    cx.processor(|s, range: std::ops::Range<usize>, _, cx| {
                        let Some(menu) = s.menu.as_ref() else {
                            return Vec::new();
                        };
                        range
                            .filter_map(|i| {
                                let (name, selected, pick) = menu.rows.get(i)?;
                                let hint = match pick {
                                    Pick::Binding(action) => (*action).to_owned(),
                                    _ => name.clone(),
                                };
                                Some(
                                    button_base((menu.id, i), name.clone())
                                        .role(Role::ListBoxOption)
                                        .aria_selected(*selected)
                                        .justify_start()
                                        .rounded_none()
                                        .w_full()
                                        .h(px(ROW_HEIGHT))
                                        .pl(px(7.))
                                        .pr(px(10.))
                                        .gap(px(5.))
                                        .when(*selected, |s| s.text_color(rgb(ACCENT)))
                                        .when(menu.cursor == i, |s| s.bg(rgb(SELECTED)))
                                        .hover(|s| s.bg(rgb(HOVER)))
                                        .tooltip(tooltip(hint))
                                        .child(
                                            div().size(px(14.)).flex_none().when(*selected, |s| {
                                                s.child(Icon::Check.draw(14., ACCENT))
                                            }),
                                        )
                                        .child(
                                            div().flex_1().min_w_0().truncate().child(name.clone()),
                                        )
                                        .on_click(cx.listener(move |s, _, _, cx| {
                                            if let Some(menu) = &mut s.menu {
                                                menu.cursor = i;
                                                s.accept_menu(cx);
                                            }
                                        })),
                                )
                            })
                            .collect()
                    }),
                )
                .track_scroll(&menu.scroll)
                .size_full(),
            )
        };
        let field = menu.field;
        let above = area.bottom() <= field.top();
        let search_box = || {
            row()
                .h(px(SEARCH_HEIGHT))
                .px(px(2.))
                .child(self.editor.choices.clone())
        };
        Some(
            div()
                .absolute()
                .left(area.left())
                .top(area.top())
                .w(area.size.width)
                .h(area.size.height)
                .flex()
                .flex_col()
                .occlude()
                .bg(rgb(BG))
                .border_1()
                .border_color(rgb(OUTLINE))
                .rounded(px(2.))
                .shadow_md()
                .on_mouse_down_out(cx.listener(move |s, event: &gpui::MouseDownEvent, _, cx| {
                    if !field.contains(&event.position) {
                        // Let the clicked input retain focus.
                        s.menu = None;
                        cx.notify();
                    }
                }))
                .when(search && !above, |s| s.child(search_box()))
                .child(list)
                .when(search && above, |s| s.child(search_box()))
                .child(scroll_indicator(
                    menu.scroll.0.borrow().base_handle.clone(),
                    if search && !above {
                        SEARCH_HEIGHT + 2.
                    } else {
                        2.
                    },
                    if search && above {
                        SEARCH_HEIGHT + 2.
                    } else {
                        2.
                    },
                    2.,
                )),
        )
    }

    pub(super) fn sync_menu(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self
            .menu
            .as_ref()
            .is_some_and(|m| m.viewport != window.viewport_size() || !window.is_window_active())
        {
            self.dismiss_menu(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_preserves_a_custom_speed_and_selects_it_once() {
        for rate in [25, 53, 100, 167, 400] {
            let rows = speed_choices(rate);
            assert_eq!(rows.iter().filter(|(_, selected, _)| *selected).count(), 1);
            let (label, _, command) = rows.iter().find(|(_, selected, _)| *selected).unwrap();
            assert_eq!(label, &format!("{:.2}×", f64::from(rate) / 100.));
            assert!(matches!(command, Command::Speed(n) if *n == rate));
        }
    }

    #[test]
    fn filtering_actions_does_not_move_search_or_keep_a_stale_selection() {
        let viewport = size(px(394.), px(282.));
        let field = bounds(point(px(122.), px(119.)), size(px(258.), px(23.)));
        let rows = (0..15)
            .map(|i| (i.to_string(), i == 13, Pick::Binding("play")))
            .collect();
        let menu = Menu::new(ACTIONS_ID, viewport, field, rows);
        assert_eq!(menu.cursor, 13);
        let filtered = Menu::new(ACTIONS_ID, viewport, field, vec![]);
        assert_eq!(menu.bounds().top(), filtered.bounds().top());
        assert!(filtered.rows.get(filtered.cursor).is_none());
    }

    #[test]
    fn short_search_results_use_only_whole_rows_and_stay_next_to_the_field() {
        let viewport = size(px(548.), px(368.));
        for (id, y) in [(VIDEO_ID, 108.), (AUDIO_ID, 200.)] {
            let field = bounds(point(px(234.), px(y)), size(px(300.), px(23.)));
            let popup = |n| {
                let rows = (0..n)
                    .map(|i| (i.to_string(), false, Pick::Refresh))
                    .collect();
                Menu::new(id, viewport, field, rows).bounds()
            };
            let full = popup(99);
            for n in [0, 1, 3] {
                let short = popup(n);
                assert_eq!(
                    short.size.height,
                    px(2. + SEARCH_HEIGHT + ROW_HEIGHT * n.max(1) as f32)
                );
                if id == VIDEO_ID {
                    assert_eq!(short.top(), full.top());
                    assert_eq!(short.top(), field.bottom() + px(1.));
                } else {
                    assert_eq!(short.bottom(), full.bottom());
                    assert_eq!(short.bottom(), field.top() - px(1.));
                }
            }
        }
    }

    #[test]
    fn list_opens_on_the_side_that_fits_without_covering_the_field() {
        let viewport = size(px(394.), px(282.));
        let field = |y| bounds(point(px(122.), px(y)), size(px(258.), px(23.)));
        let first = list_bounds(viewport, field(66.), 2, false);
        assert!(first.top() >= field(66.).bottom());
        assert_eq!(first.left(), px(122.));
        assert_eq!(first.size.width, px(258.));
        let last = list_bounds(viewport, field(210.), 20, false);
        assert!(last.bottom() <= field(210.).top());
        assert!(last.top() >= px(HEADER));
        assert!(last.size.height >= px(100.));
    }

    #[test]
    fn large_lists_keep_whole_rows_visible_even_with_search_and_near_the_edge() {
        let viewport = size(px(394.), px(282.));
        for width in [80., 255., 530.] {
            let field = bounds(point(px(222.), px(114.)), size(px(width), px(23.)));
            let popup = list_bounds(viewport, field, 250, true);
            assert!(popup.top() >= field.bottom());
            assert!(popup.left() >= px(0.) && popup.right() <= viewport.width);
            assert!(popup.bottom() <= viewport.height);
            let rows = popup.size.height - px(2.) - px(SEARCH_HEIGHT);
            assert!(rows >= px(ROW_HEIGHT * 3.));
            assert_eq!(f32::from(rows) % ROW_HEIGHT, 0.);
        }
    }

    #[test]
    fn a_partially_scrolled_keyboard_target_cannot_push_the_popup_out_of_view() {
        let viewport = size(px(394.), px(282.));
        for y in [-64., -1., 261., 314.] {
            let field = bounds(point(px(122.), px(y)), size(px(258.), px(23.)));
            let popup = list_bounds(viewport, field, 20, false);
            assert!(popup.top() >= px(HEADER));
            assert!(popup.bottom() <= viewport.height);
        }
    }

    #[test]
    fn keys_move_a_pending_item_without_wrapping_or_committing() {
        assert_eq!(cursor_after("down", 3, 10, 4), Some(4));
        assert_eq!(cursor_after("up", 0, 10, 4), Some(0));
        assert_eq!(cursor_after("down", 9, 10, 4), Some(9));
        assert_eq!(cursor_after("pageup", 1, 10, 4), Some(0));
        assert_eq!(cursor_after("pagedown", 5, 10, 4), Some(9));
        assert_eq!(cursor_after("home", 7, 10, 4), Some(0));
        assert_eq!(cursor_after("end", 1, 10, 4), Some(9));
        assert_eq!(cursor_after("down", 0, 0, 4), None);
        assert_eq!(cursor_after("escape", 0, 10, 4), None);
    }
}
