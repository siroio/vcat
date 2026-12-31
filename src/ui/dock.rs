//! The dock is constructed on first use. A large folder only lays out visible rows.
use super::{
    View,
    entry::{Edit, Entry},
    icons::Icon,
    ruler,
    theme::*,
};
use gpui::{
    Context, Div, Entity, FontWeight, ScrollHandle, ScrollStrategy, Stateful,
    UniformListScrollHandle, Window, div, prelude::*, px, rgb, uniform_list,
};
use vcat_controls::{Command, Device, Dock, InputAction, LoopAction, Playlist, Review};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Field {
    Search,
    Frame,
    Label,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Frames,
    Region,
    Comparison,
    Markers,
    Chapters,
}

pub(super) struct Panel {
    expanded: Option<Section>,
    search: Entity<Entry>,
    frame: Entity<Entry>,
    label: Entity<Entry>,
    list: UniformListScrollHandle,
    review_scroll: ScrollHandle,
    order: Option<Playlist>,
    matches: Option<Vec<usize>>,
    dirty: bool,
    return_focus: bool,
    error: Option<&'static str>,
}
impl Panel {
    fn reveal(&mut self, section: Section) {
        self.expanded = Some(section);
        // Each section is one scroll child. Keep the header and first control
        // together when the window is too short for the whole inspector.
        self.review_scroll.scroll_to_top_of_item(section as usize);
    }
    fn new(cx: &mut Context<View>) -> Self {
        let mut entry = |kind, placeholder, limit| {
            let e = cx.new(|cx| Entry::new(placeholder, limit, cx));
            cx.subscribe(&e, move |v, input, edit, cx| {
                let Some(panel) = v.panel.as_mut() else {
                    return;
                };
                panel.error = None;
                match edit {
                    Edit::Changed => {
                        if kind == Field::Search {
                            panel.dirty = true;
                        }
                    }
                    Edit::Cancel => {
                        if kind == Field::Search {
                            panel.dirty = true;
                        }
                        panel.return_focus = true;
                        input.update(cx, |field, cx| field.set(String::new(), cx));
                    }
                    Edit::Submit => {
                        panel.return_focus = true;
                        v.submit(kind, cx);
                    }
                }
                cx.notify();
            })
            .detach();
            e
        };
        Self {
            expanded: Some(Section::Frames),
            search: entry(Field::Search, "ファイル名で検索", 140),
            frame: entry(Field::Frame, "コマ番号", 15),
            label: entry(Field::Label, "マーカー名（任意）", 100),
            list: UniformListScrollHandle::new(),
            review_scroll: ScrollHandle::new(),
            order: None,
            matches: None,
            dirty: true,
            return_focus: false,
            error: None,
        }
    }
    fn update_queue(&mut self, list: &Playlist, cx: &Context<View>) {
        let changed = self.order.as_ref().is_none_or(|old| !old.same_order(list));
        if changed || self.dirty {
            let q = self.search.read(cx).value().trim().to_lowercase();
            self.matches = (!q.is_empty()).then(|| {
                list.entries()
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        p.file_name()?
                            .to_string_lossy()
                            .to_lowercase()
                            .contains(&q)
                            .then_some(i)
                    })
                    .collect()
            });
            if self.matches.is_some() {
                self.list.scroll_to_item_strict(0, ScrollStrategy::Top);
            }
        }
        if changed
            || self.dirty
            || self
                .order
                .as_ref()
                .is_none_or(|old| old.index() != list.index())
        {
            if self.matches.is_none() {
                self.list
                    .scroll_to_item(list.index(), ScrollStrategy::Center);
            }
            self.order = Some(list.clone());
        }
        self.dirty = false;
    }
    fn row(&self, i: usize) -> Option<usize> {
        self.matches.as_ref().map_or(Some(i), |v| v.get(i).copied())
    }
}

fn label(text: &'static str) -> Div {
    div()
        .font_weight(FontWeight::NORMAL)
        .text_size(px(13.))
        .text_color(rgb(SUBTLE))
        .child(text)
}

fn group() -> Div {
    div()
        .flex_none()
        .flex()
        .flex_col()
        .pt(px(6.))
        .pb(px(8.))
        .gap(px(5.))
}
fn key(id: &'static str, text: &'static str) -> Stateful<Div> {
    push_button(id, text).gap(px(4.))
}
fn icon_button(
    id: impl Into<gpui::ElementId>,
    tip: impl Into<gpui::SharedString>,
    icon: Icon,
) -> Stateful<Div> {
    let tip = tip.into();
    button(id, tip.clone())
        .size(px(22.))
        .child(icon.draw(14., SUBTLE))
        .tooltip(tooltip(tip))
}
fn review_button(
    cx: &Context<View>,
    id: &'static str,
    title: &'static str,
    action: Review,
) -> Stateful<Div> {
    key(id, title)
        .tooltip(tooltip(title))
        .on_click(cx.listener(move |v, _, w, cx| {
            v.focus.focus(w, cx);
            v.review(action.clone())
        }))
}
fn time_text(t: Option<i64>) -> String {
    t.map_or_else(
        || "--:--.---".into(),
        |t| ruler::clock(t, false) + &ruler::milliseconds(t),
    )
}

impl View {
    pub(super) fn review(&self, action: Review) {
        self.player.command(Command::Review(action));
    }
    pub(super) fn toggle_dock(&self, mode: Dock) {
        self.review(Review::Panel(if self.state.dock == mode {
            Dock::Off
        } else {
            mode
        }));
    }
    pub(super) fn dock_width(&self, w: f32) -> f32 {
        if self.state.dock == Dock::Off {
            0.
        } else {
            (w * 0.25).clamp(252., 300.).round()
        }
    }
    fn submit(&mut self, field: Field, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        let cmd = match field {
            Field::Frame => {
                let s = panel.frame.read(cx).value().trim();
                match s.parse::<u64>() {
                    Ok(n) if n > 0 => Review::FrameSeek(n),
                    _ => {
                        panel.error = Some("1 以上のコマ番号を入力してください");
                        cx.notify();
                        return;
                    }
                }
            }
            Field::Search => {
                if let Some(list) = &self.state.playlist {
                    panel.update_queue(list, cx);
                }
                let Some(i) = panel.row(0) else { return };
                Review::Select(i + 1)
            }
            Field::Label => {
                let name = panel.label.read(cx).value().trim().to_owned();
                panel.label.update(cx, |e, cx| e.set(String::new(), cx));
                Review::Mark(name)
            }
        };
        panel.return_focus = true;
        panel.error = None;
        self.review(cmd);
        cx.notify();
    }

    pub(super) fn dock_panel(
        &mut self,
        w: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let panel = self.panel.get_or_insert_with(|| {
            let mut panel = Panel::new(cx);
            if self.state.review.reference.is_some() {
                panel.reveal(Section::Comparison);
            }
            panel
        });
        if std::mem::take(&mut panel.return_focus) {
            self.focus.focus(window, cx);
        }
        let mode = self.state.dock;
        if let Some(field) = self.focus_field
            && matches!(
                (mode, field),
                (Dock::List, Field::Search) | (Dock::Review, Field::Frame)
            )
        {
            let edit = if field == Field::Search {
                &panel.search
            } else {
                panel.reveal(Section::Frames);
                &panel.frame
            };
            edit.update(cx, |input, cx| input.focus_for_edit(window, cx));
            self.focus_field = None;
        }
        let mut tabs = row().w_full().h(px(28.)).bg(rgb(BG));
        for (id, title, target) in [
            ("list-tab", "再生リスト", Dock::List),
            ("review-tab", "レビュー", Dock::Review),
        ] {
            tabs = tabs.child(tab(id, title, mode == target).on_click(cx.listener(
                move |v, _, w, cx| {
                    v.focus.focus(w, cx);
                    v.review(Review::Panel(target))
                },
            )));
        }
        let summary = self
            .state
            .playlist
            .as_ref()
            .filter(|_| mode == Dock::List)
            .map(|list| {
                panel.update_queue(list, cx);
                panel.matches.as_ref().map_or_else(
                    || format!("{} 件", list.len()),
                    |found| format!("{} / {} 件", found.len(), list.len()),
                )
            });
        tabs = tabs.child(
            row()
                .flex_1()
                .h_full()
                .pr(px(3.))
                .justify_end()
                .border_b_1()
                .border_color(rgb(OUTLINE))
                .when_some(summary, |s, count| {
                    s.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(MUTED))
                            .mr(px(5.))
                            .child(count),
                    )
                })
                .child(
                    icon_button("hide-panel", "パネルを閉じる  Esc", Icon::Close).on_click(
                        cx.listener(|v, _, w, cx| {
                            v.focus.focus(w, cx);
                            v.review(Review::Panel(Dock::Off))
                        }),
                    ),
                ),
        );
        let (scroll, top) = if mode == Dock::Review {
            (panel.review_scroll.clone(), 30.)
        } else {
            (panel.list.0.borrow().base_handle.clone(), 66.)
        };
        let body = if mode == Dock::List {
            self.queue_panel(cx).into_any_element()
        } else {
            self.review_panel(cx).into_any_element()
        };
        div()
            .w(px(w))
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_none()
            .flex_col()
            .bg(rgb(PANEL))
            .border_l_1()
            .border_color(rgb(OUTLINE))
            .child(tabs)
            .child(body)
            .child(scroll_indicator(scroll, top, 3., 3.))
            .id("right-panel")
            .on_scroll(|_, _, cx| cx.stop_propagation())
    }

    fn queue_panel(&mut self, cx: &mut Context<Self>) -> Div {
        let Some(list) = self.state.playlist.as_ref() else {
            return centered()
                .flex_1()
                .text_color(rgb(MUTED))
                .child("動画を開くと一覧が表示されます");
        };
        let panel = self.panel.as_ref().unwrap();
        let count = panel.matches.as_ref().map_or(list.len(), Vec::len);
        let mut queue = div().flex().flex_col().flex_1().min_h_0().child(
            row()
                .px(px(7.))
                .py(px(6.))
                .gap(px(4.))
                .child(div().flex_1().min_w_0().child(panel.search.clone()))
                .when(list.len() > 1, |s| {
                    s.child(
                        key("sort", "名前順に並べる")
                            .px(px(6.))
                            .child("名前順")
                            .on_click(cx.listener(|v, _, _, _| v.review(Review::Sort))),
                    )
                    .child(
                        key("reverse", "現在の順番を逆にする")
                            .px(px(6.))
                            .child("逆順")
                            .on_click(cx.listener(|v, _, _, _| v.review(Review::Reverse))),
                    )
                }),
        );
        if count == 0 {
            queue = queue.child(
                centered()
                    .flex_1()
                    .text_color(rgb(MUTED))
                    .child("一致する動画がありません"),
            );
        } else {
            queue = queue.child(
                uniform_list(
                    "playlist-rows",
                    count,
                    cx.processor(|v, range: std::ops::Range<usize>, _, cx| {
                        range.filter_map(|row| v.queue_row(row, cx)).collect()
                    }),
                )
                .track_scroll(&panel.list)
                .min_h_0()
                .flex_1()
                .w_full(),
            );
        }
        queue
    }

    fn queue_row(&self, i: usize, cx: &mut Context<Self>) -> Option<Div> {
        let list = self.state.playlist.as_ref()?;
        let panel = self.panel.as_ref()?;
        let index = panel.row(i)?;
        let n = index + 1;
        let active = index == list.index();
        let title = list
            .entries()
            .get(index)?
            .file_name()?
            .to_string_lossy()
            .into_owned();
        let title = gpui::SharedString::from(title);
        let mut item = row()
            .group("playlist-row")
            .relative()
            .w_full()
            .h(px(24.))
            .when(active, |s| s.bg(rgb(SELECTED)))
            .child(
                button(("queue-item", index), "この動画を開く")
                    .w_full()
                    .h_full()
                    .min_w_0()
                    .rounded_none()
                    .justify_start()
                    .pr(px(8.))
                    .aria_label(title.clone())
                    .when(title.chars().count() > 14, |s| {
                        s.tooltip(tooltip(title.clone()))
                    })
                    .child(
                        centered()
                            .w(px(20.))
                            .when(active, |s| s.child(Icon::Play.draw(12., ACCENT))),
                    )
                    .child(div().min_w_0().flex_1().truncate().child(title))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.focus.focus(w, cx);
                        v.review(Review::Select(n))
                    })),
            );
        // Don't reserve a column for controls that aren't visible.
        let reorder = panel.matches.is_none() && list.len() > 1;
        if reorder || !active {
            let mut actions = row()
                .absolute()
                .right_0()
                .pr(px(6.))
                .top_0()
                .h_full()
                .bg(rgb(HOVER))
                // The file button extends under this strip. Keep down events
                // on the strip so editing the queue cannot also open a file.
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .invisible()
                .group_hover("playlist-row", |s| s.visible());
            if reorder {
                for (can, id, label, icon, to) in [
                    (index > 0, "up-item", "前に移動", Icon::Up, n - 1),
                    (n < list.len(), "down-item", "後ろに移動", Icon::Down, n + 1),
                ] {
                    actions =
                        if can {
                            actions.child(icon_button((id, index), label, icon).on_click(
                                cx.listener(move |v, _, _, _| v.review(Review::Move(n, to))),
                            ))
                        } else {
                            actions.child(div().w(px(22.)).flex_none())
                        };
                }
            }
            if !active {
                actions = actions.child(
                    icon_button(("remove", index), "リストから外す", Icon::Close)
                        .on_click(cx.listener(move |v, _, _, _| v.review(Review::Remove(n)))),
                );
            }
            item = item.child(actions);
        }
        Some(item)
    }

    fn review_panel(&self, cx: &Context<Self>) -> Stateful<Div> {
        let panel = self.panel.as_ref().unwrap();
        let state = &self.state;
        let info = &state.review;
        let mut body = div()
            .id("review-page")
            .track_scroll(&panel.review_scroll)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt(px(3.))
            .pb(px(7.));
        if state.size.0 == 0 {
            return body.child(label("動画を開くと操作できます").mt(px(18.)));
        }
        let status = if let Some(n) = state.pending_frame {
            format!("#{} / {}", state.indexed, n)
        } else if state.indexing {
            format!("照合中  {}", state.indexed)
        } else {
            state
                .frame
                .map_or_else(|| "—".into(), |n| format!("#{n:06}"))
        };

        use Section::*;
        for (section, title, enabled) in [
            (Frames, "フレーム", false),
            (Region, "A–B リピート", info.span.active),
            (
                Comparison,
                "コマ比較",
                info.reference
                    .is_some_and(|r| r.visible && !state.native_hdr_active),
            ),
            (Markers, "マーカー", false),
            (Chapters, "チャプター", false),
        ] {
            if section == Chapters && info.chapters.is_empty() {
                continue;
            }
            let open = panel.expanded == Some(section);
            let arrow = if open { Icon::Down } else { Icon::Right };
            let header = button(title, title)
                .w_full()
                .h(px(25.))
                .aria_expanded(open)
                .rounded_none()
                .justify_start()
                .gap(px(5.))
                .pl(px(6.))
                .pr(px(11.))
                .bg(rgb(if open { CONTROL } else { PANEL }))
                .child(arrow.draw(14., MUTED))
                .child(
                    div()
                        .flex_1()
                        .text_color(rgb(if open { TEXT } else { SUBTLE }))
                        .child(title),
                )
                .when(section == Frames, |s| {
                    s.child(number(13.).text_color(rgb(TEXT)).child(status.clone()))
                })
                .when(enabled && !open, |s| {
                    s.child(div().size(px(5.)).rounded_full().bg(rgb(SIGNAL)))
                })
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.focus.focus(w, cx);
                    if let Some(p) = &mut v.panel {
                        if open {
                            p.expanded = None;
                        } else {
                            p.reveal(section);
                        }
                        p.error = None;
                        cx.notify();
                    }
                }));
            let mut item = div()
                .w_full()
                .flex_none()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(rgb(RULE))
                .child(header);
            if open {
                let content = match section {
                    Frames => self.frame_controls(panel, cx),
                    Region => self.loop_controls(cx),
                    Comparison => self.compare_controls(cx),
                    Markers => self.marker_controls(panel, cx),
                    Chapters => self.chapter_controls(cx),
                };
                item = item.child(content.pl(px(10.)).pr(px(11.)));
            }
            body = body.child(item);
        }
        body
    }

    fn frame_controls(&self, panel: &Panel, cx: &Context<Self>) -> Div {
        let info = &self.state.review;

        group()
            .child(
                row()
                    .gap(px(7.))
                    .child(div().flex_1().min_w_0().child(panel.frame.clone()))
                    .child(
                        key("goto", "移動")
                            .w(px(53.))
                            .child("移動")
                            .on_click(cx.listener(|v, _, _, cx| v.submit(Field::Frame, cx))),
                    ),
            )
            .when_some(panel.error, |s, error| {
                s.child(div().text_color(rgb(ERROR)).text_size(px(12.)).child(error))
            })
            .child(
                row()
                    .gap(px(5.))
                    .child(label("拡大率").flex_1())
                    .child(
                        icon_button("zoom-out", "縮小", Icon::Minus)
                            .on_click(cx.listener(|v, _, _, _| v.review(Review::ZoomOut))),
                    )
                    .child(
                        button("fit-video", "拡大を解除")
                            .tooltip(tooltip(self.key_hint("拡大を解除", Review::Zoom(100))))
                            .h(px(22.))
                            .w(px(62.))
                            .bg(rgb(INSET))
                            .child(
                                number(13.)
                                    .text_color(rgb(if info.zoom > 100 { ACCENT } else { TEXT }))
                                    .child(format!("{}%", info.zoom)),
                            )
                            .on_click(cx.listener(|v, _, _, _| v.review(Review::Zoom(100)))),
                    )
                    .child(
                        icon_button("zoom-in", "拡大", Icon::Plus)
                            .on_click(cx.listener(|v, _, _, _| v.review(Review::ZoomIn))),
                    ),
            )
            .child(
                row()
                    .gap(px(6.))
                    .child(
                        review_button(cx, "png", "元解像度で保存", Review::SaveFrame(None))
                            .tooltip(tooltip(
                                self.key_hint("元解像度で保存", Review::SaveFrame(None)),
                            ))
                            .flex_1()
                            .child(Icon::Camera.draw(14., SUBTLE))
                            .child("PNG 保存"),
                    )
                    .child(
                        review_button(cx, "copy", "画像コピー", Review::CopyFrame)
                            .tooltip(tooltip(self.key_hint("画像コピー", Review::CopyFrame)))
                            .flex_1()
                            .child(Icon::Copy.draw(14., SUBTLE))
                            .child("コピー"),
                    ),
            )
    }

    fn loop_controls(&self, cx: &Context<Self>) -> Div {
        let info = &self.state.review;
        let span = info.span;
        let mut points = row().w_full().gap(px(6.));
        for (which, letter, time, tooltip_text) in [
            (LoopAction::A, "A", span.a, "開始位置を指定"),
            (LoopAction::B, "B", span.b, "終了位置を指定"),
        ] {
            points = points.child(
                button(letter, tooltip_text)
                    .h(px(26.))
                    .flex_1()
                    .gap(px(7.))
                    .bg(rgb(INSET))
                    .border_1()
                    .border_color(rgb(if time.is_some() { 0x5f8455 } else { OUTLINE }))
                    .child(
                        number(13.)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(SIGNAL))
                            .child(letter),
                    )
                    .child(
                        number(12.)
                            .text_color(rgb(if time.is_some() { TEXT } else { MUTED }))
                            .child(time_text(time)),
                    )
                    .tooltip(tooltip(self.key_hint(tooltip_text, Review::Loop(which))))
                    .on_click(cx.listener(move |v, _, _, _| v.review(Review::Loop(which)))),
            );
        }
        group()
            .child(
                row()
                    .gap(px(6.))
                    .child(label("リピート").flex_1())
                    .child(
                        button("toggle-region", "リピート切替")
                            .tooltip(tooltip(
                                self.key_hint("リピート切替", Review::Loop(LoopAction::Toggle)),
                            ))
                            .h(px(25.))
                            .px(px(9.))
                            .gap(px(5.))
                            .text_size(px(12.))
                            .bg(rgb(if span.active { 0x344030 } else { RULE }))
                            .text_color(rgb(if span.active { SIGNAL } else { SUBTLE }))
                            .child(Icon::Loop.draw(14., if span.active { SIGNAL } else { SUBTLE }))
                            .child(if span.active { "オン" } else { "オフ" })
                            .on_click(
                                cx.listener(|v, _, _, _| {
                                    v.review(Review::Loop(LoopAction::Toggle))
                                }),
                            ),
                    )
                    .child(
                        icon_button(
                            "clear-region",
                            self.key_hint("区間を解除", Review::Loop(LoopAction::Clear)),
                            Icon::Close,
                        )
                        .on_click(
                            cx.listener(|v, _, _, _| v.review(Review::Loop(LoopAction::Clear))),
                        ),
                    ),
            )
            .child(points)
    }

    fn compare_controls(&self, cx: &Context<Self>) -> Div {
        let state = &self.state;
        let reference = state.review.reference;
        let mut compare = group().child(
            row()
                .gap(px(4.))
                .child(
                    review_button(cx, "pin", "現在のコマを基準にする", Review::Pin)
                        .tooltip(tooltip(
                            self.key_hint("現在のコマを基準にする", Review::Pin),
                        ))
                        .flex_1()
                        .child("コマを固定"),
                )
                .child(
                    key("compare-open", "比較用の動画を選択")
                        .flex_1()
                        .child("動画を開く")
                        .on_click(cx.listener(|_, _, _, cx| {
                            super::pick(cx.entity(), super::Source::Comparison, cx)
                        })),
                )
                .when(reference.is_some(), |r| {
                    r.child(
                        icon_button("unpin", "比較を解除", Icon::Close)
                            .on_click(cx.listener(|v, _, _, _| v.review(Review::ClearReference))),
                    )
                }),
        );
        let Some(pin) = reference else { return compare };
        if let Some(file) = &state.compare_file {
            let name = file
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let n = state.compare_offset;
            compare = compare
                .child(
                    row()
                        .gap(px(5.))
                        .child(div().flex_1().min_w_0().truncate().child(name))
                        .child(
                            number(12.)
                                .text_color(rgb(SUBTLE))
                                .child(time_text(Some(pin.us))),
                        ),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(label("コマ補正").flex_1())
                        .child(
                            review_button(
                                cx,
                                "compare-earlier",
                                "参照動画を1コマ戻す",
                                Review::CompareOffset((n - 1).max(-1000)),
                            )
                            .child("−"),
                        )
                        .child(
                            review_button(
                                cx,
                                "compare-zero",
                                "補正を解除",
                                Review::CompareOffset(0),
                            )
                            .w(px(56.))
                            .child(format!("{n:+}")),
                        )
                        .child(
                            review_button(
                                cx,
                                "compare-later",
                                "参照動画を1コマ進める",
                                Review::CompareOffset((n + 1).min(1000)),
                            )
                            .child("+"),
                        ),
                );
        } else {
            let frame = pin
                .number
                .map_or_else(|| time_text(Some(pin.us)), |n| format!("#{n:06}"));
            compare = compare.child(
                row()
                    .child(label("基準コマ").flex_1())
                    .child(number(12.).text_color(rgb(SIGNAL)).child(frame)),
            );
        }
        let visible = pin.visible && !state.native_hdr_active;
        let gain = pin.difference_gain.filter(|_| visible);
        let (difference_title, next_gain) = match gain {
            Some(1) => ("差分", 4),
            Some(4) => ("差分×4", 16),
            Some(16) => ("差分×16", 1),
            _ => ("差分", 1),
        };
        let mut modes = row().gap(px(4.));
        for (title, cmd, active) in [
            (
                "現在",
                Review::HideComparison,
                !visible || (gain.is_none() && pin.split == 0),
            ),
            (
                "左右",
                Review::Compare(50),
                visible && gain.is_none() && (1..100).contains(&pin.split),
            ),
            (
                "基準",
                Review::Compare(100),
                visible && gain.is_none() && pin.split == 100,
            ),
            (
                difference_title,
                Review::Difference(next_gain),
                gain.is_some(),
            ),
        ] {
            let hint = if let Review::Difference(n) = &cmd {
                format!("RGB 差分を表示　{n}倍（クリックで倍率を変更）")
            } else if matches!(&cmd, Review::Compare(50)) {
                self.shortcut(Device::Mouse, InputAction::Split)
                    .map_or_else(
                        || title.to_string(),
                        |key| format!("境界を移動　{}", key.replace("左クリック", "ドラッグ")),
                    )
            } else {
                self.key_hint(title, cmd.clone())
            };
            modes = modes.child(
                review_button(cx, title, title, cmd)
                    .tooltip(tooltip(hint))
                    .flex_1()
                    .when(active, |b| {
                        b.bg(rgb(SELECTED))
                            .text_color(rgb(ACCENT))
                            .border_color(rgb(OUTLINE))
                    })
                    .child(title),
            );
        }
        compare.child(modes).when(state.native_hdr_active, |d| {
            d.child(label(if cfg!(target_os = "macos") {
                "EDR 出力中は比較を休止します"
            } else {
                "HDR10 出力中は比較を休止します"
            }))
        })
    }
    fn marker_controls(&self, panel: &Panel, cx: &Context<Self>) -> Div {
        let info = &self.state.review;
        let mut marks = group()
            .when(!info.markers.is_empty(), |s| {
                s.child(
                    row()
                        .gap(px(7.))
                        .child(label("移動").flex_1())
                        .child(
                            icon_button("mark-prev", "前のマーカー", Icon::StepBack)
                                .on_click(cx.listener(|v, _, _, _| v.review(Review::PrevMark))),
                        )
                        .child(
                            icon_button("mark-next", "次のマーカー", Icon::StepForward)
                                .on_click(cx.listener(|v, _, _, _| v.review(Review::NextMark))),
                        ),
                )
            })
            .child(
                row()
                    .gap(px(7.))
                    .child(div().flex_1().min_w_0().child(panel.label.clone()))
                    .child(
                        key("new-mark", "マーカーを追加")
                            .tooltip(tooltip(
                                self.key_hint("マーカーを追加", Review::Mark(String::new())),
                            ))
                            .w(px(53.))
                            .text_color(rgb(ACCENT))
                            .child("追加")
                            .on_click(cx.listener(|v, _, _, cx| v.submit(Field::Label, cx))),
                    ),
            );
        for (i, m) in info.markers.iter().enumerate() {
            let n = i + 1;
            let title = if m.label.is_empty() {
                format!("マーカー {n}")
            } else {
                m.label.clone()
            };
            marks = marks.child(
                row()
                    .group("marker-row")
                    .gap(px(3.))
                    .child(
                        button(("mark", i), "記録したコマへ移動")
                            .flex_1()
                            .min_w_0()
                            .h(px(23.))
                            .gap(px(9.))
                            .justify_start()
                            .child(
                                number(12.)
                                    .text_color(rgb(ACCENT))
                                    .child(time_text(Some(m.time))),
                            )
                            .child(div().flex_1().text_size(px(13.)).truncate().child(title))
                            .on_click(cx.listener(move |v, _, _, _| v.review(Review::GoMark(n)))),
                    )
                    .child(
                        icon_button(("delete-mark", i), "マーカーを削除", Icon::Close)
                            .invisible()
                            .group_hover("marker-row", |s| s.visible())
                            .on_click(
                                cx.listener(move |v, _, _, _| v.review(Review::DeleteMark(n))),
                            ),
                    ),
            );
        }

        marks
    }
    fn chapter_controls(&self, cx: &Context<Self>) -> Div {
        let info = &self.state.review;
        let mut section = group();
        for (i, (us, title)) in info.chapters.iter().enumerate() {
            section = section.child(
                button(("chapter", i), "チャプターへ移動")
                    .h(px(23.))
                    .w_full()
                    .gap(px(9.))
                    .justify_start()
                    .child(
                        number(12.)
                            .text_color(rgb(SUBTLE))
                            .child(time_text(Some(*us))),
                    )
                    .child(div().flex_1().truncate().text_size(px(13.)).child(
                        if title.is_empty() {
                            format!("チャプター {}", i + 1)
                        } else {
                            title.clone()
                        },
                    ))
                    .on_click(cx.listener(move |v, _, _, _| v.review(Review::Chapter(i + 1)))),
            );
        }

        section
    }
}
