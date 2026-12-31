//! The draft is local to the preferences window. Playback continues using
//! the live map until Apply, then Ctrl+S persists it with the other settings.
use super::{KEYS, PROFILES, Settings, setting};
use crate::ui::{
    entry::{Edit, Entry},
    icons::Icon,
    input,
    theme::*,
};
use gpui::{
    AnyElement, Context, Div, Entity, KeyDownEvent, MouseDownEvent, ScrollEvent, Window, div,
    point, prelude::*, px, rgb,
};
use vcat_controls::{Binding, Command, Config, DEFAULT_PROFILE, Device};

const ACTIONS: &[(&str, &str)] = &[
    ("toggle", "再生・一時停止"),
    ("play", "再生"),
    ("pause", "一時停止"),
    ("frame-step -1", "1コマ戻す"),
    ("frame-step 1", "1コマ進める"),
    ("go-to-frame", "コマ番号へ移動"),
    ("prev", "前の動画"),
    ("next", "次の動画"),
    ("speed-down", "減速"),
    ("speed-up", "加速"),
    ("speed 1.0", "等速に戻す"),
    ("repeat one", "1本リピート"),
    ("repeat all", "リスト全体をリピート"),
    ("repeat off", "リピート解除"),
    ("volume-up", "音量を上げる"),
    ("volume-down", "音量を下げる"),
    ("mute", "ミュート切替"),
    ("audio-next", "音声トラック切替"),
    ("subtitle-next", "字幕トラック切替"),
    ("open-file", "ファイルを開く"),
    ("open-folder", "フォルダーを開く"),
    ("fullscreen", "全画面切替"),
    ("toggle-settings", "環境設定"),
    ("settings playback", "再生設定"),
    ("settings video", "映像設定"),
    ("settings audio", "音声設定"),
    ("settings subtitle", "字幕設定"),
    ("settings keys", "キー・マウス設定"),
    ("settings profiles", "プロファイル設定"),
    ("settings plugins", "プラグイン設定"),
    ("toggle-list", "再生リスト"),
    ("search", "リスト内を検索"),
    ("toggle-review", "レビュー"),
    ("loop a", "開始点 A を設定"),
    ("loop b", "終了点 B を設定してリピート"),
    ("loop toggle", "A–B リピート切替"),
    ("loop clear", "区間を解除"),
    ("mark", "マーカーを追加"),
    ("mark-prev", "前のマーカー"),
    ("mark-next", "次のマーカー"),
    ("chapter-prev", "前のチャプター"),
    ("chapter-next", "次のチャプター"),
    ("compare pin", "現在のコマを比較用に固定"),
    ("compare toggle", "比較表示切替"),
    ("compare clear", "基準コマを解除"),
    ("snapshot", "フレームを PNG 保存"),
    ("copy-frame", "フレームをコピー"),
    ("zoom in", "拡大"),
    ("zoom out", "縮小"),
    ("zoom fit", "全体表示"),
    ("drag-pan", "ドラッグで表示位置を移動"),
    ("drag-split", "ドラッグで比較線を移動"),
    ("quit", "終了"),
];

fn action_name(text: &str) -> &str {
    ACTIONS
        .iter()
        .find(|(command, _)| *command == text)
        .map_or(text, |(_, name)| *name)
}

fn profile_label(name: &str) -> &str {
    if name == DEFAULT_PROFILE {
        "標準設定"
    } else {
        name
    }
}

struct Draft {
    offset: gpui::Point<gpui::Pixels>,
    original: String,
    original_command: String,
    key: String,
    capture: bool,
    choosing: bool,
}

pub(super) struct Editor {
    device: Device,
    draft: Option<Draft>,
    search: Entity<Entry>,
    choices: Entity<Entry>,
    command: Entity<Entry>,
    name: Entity<Entry>,
    pub(super) confirm: Option<Command>,
    page: Option<usize>,
    profile: String,
    focus: bool,
    pub(super) error: Option<String>,
}

#[derive(Clone, Copy)]
enum Field {
    Search,
    Command,
    Profile,
}

impl Editor {
    pub(super) fn new(cx: &mut Context<Settings>) -> Self {
        let mut field = |kind: Field, placeholder, limit| {
            let entry = cx.new(|cx| Entry::new(placeholder, limit, cx));
            cx.subscribe(&entry, move |s, input, event, cx| {
                s.editor.error = None;
                match event {
                    Edit::Changed => {
                        if matches!(kind, Field::Search) {
                            s.top(KEYS);
                        }
                    }
                    Edit::Cancel => {
                        if !matches!(kind, Field::Command) {
                            input.update(cx, |e, cx| e.set(String::new(), cx));
                        }
                        if s.editor.draft.as_ref().is_some_and(|d| d.choosing) {
                            s.choose_action(None, cx);
                        } else {
                            s.cancel_edit(cx);
                        }
                    }
                    Edit::Submit => match kind {
                        Field::Command => s.apply_binding(false, cx),
                        Field::Profile => s.new_profile(cx),
                        Field::Search => s.editor.focus = true,
                    },
                }
                cx.notify();
            })
            .detach();
            entry
        };
        Self {
            device: Device::Keyboard,
            draft: None,
            search: field(Field::Search, "操作を検索", 100),
            choices: field(Field::Search, "操作名・コマンドで検索", 100),
            command: field(Field::Command, "例  frame-step -5", 32_768),
            name: field(Field::Profile, "新しいプロファイル名", 65),
            confirm: None,
            page: None,
            profile: String::new(),
            focus: false,
            error: None,
        }
    }

    pub(super) fn editing(&self) -> bool {
        self.draft.is_some()
    }
}

impl Settings {
    fn top(&self, page: usize) {
        self.scroll[page].set_offset(point(px(0.), px(0.)));
    }

    pub(super) fn sync_editor(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let cfg = self.owner.read(cx).cfg();
        let changed = cfg.profile != self.editor.profile;
        if changed || self.editor.page != Some(page) {
            self.editor.page = Some(page);
            self.editor.profile.clone_from(&cfg.profile);
            self.editor.draft = None;
            self.editor.confirm = None;
            self.editor.error = None;
            self.editor.focus = true;
            self.expanded = None;
            if page == PROFILES
                && let Some(index) = cfg.profiles.iter().position(|name| name == &cfg.profile)
            {
                self.scroll[PROFILES].scroll_to_item(index);
            }
            if changed {
                self.editor
                    .name
                    .update(cx, |e, cx| e.set(String::new(), cx));
                self.top(KEYS);
            }
        } else if let Some(draft) = self.editor.draft.as_ref()
            && !draft.original.is_empty()
            && cfg
                .input(self.editor.device, &draft.original)
                .map_or("", |b| b.text.as_str())
                != draft.original_command
        {
            // A concurrent CLI edit takes precedence over a stale draft.
            self.editor.draft = None;
            self.editor.focus = true;
            self.editor.error = Some("割り当てが更新されました。もう一度選択してください".into());
        }
        if std::mem::take(&mut self.editor.focus) {
            self.focus.focus(window, cx);
        }
    }

    pub(super) fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.editor.draft.take() {
            self.scroll[KEYS].set_offset(draft.offset);
        }
        self.editor.confirm = None;
        self.editor.error = None;
        self.editor.focus = true;
        cx.notify();
    }

    fn start_edit(&mut self, key: String, cx: &mut Context<Self>) {
        let cfg = self.owner.read(cx).cfg();
        let text = cfg
            .input(self.editor.device, &key)
            .map(|b| b.text.clone())
            .unwrap_or_default();
        self.editor
            .command
            .update(cx, |e, cx| e.set(text.clone(), cx));
        self.editor.draft = Some(Draft {
            offset: self.scroll[KEYS].offset(),
            original: key.clone(),
            original_command: text,
            capture: key.is_empty(),
            key,
            choosing: false,
        });
        self.editor.focus = true;
        self.editor.error = None;
        self.top(KEYS);
        cx.notify();
    }

    fn set_input(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.editor.draft else {
            return;
        };
        match self.editor.device.normalize(&key) {
            Ok(key) => {
                draft.key = key;
                draft.capture = false;
                self.editor.error = None;
            }
            Err(error) => self.editor.error = Some(error),
        }
        self.editor.focus = true;
        cx.notify();
    }

    pub(super) fn capture_key(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = input::chord(&event.keystroke.key, event.keystroke.modifiers);
        if self
            .editor
            .draft
            .as_ref()
            .is_some_and(|draft| draft.capture)
        {
            cx.stop_propagation();
            if event.is_held {
                return;
            }
            if key == "esc" {
                self.cancel_edit(cx);
            } else if self.editor.device == Device::Keyboard {
                self.set_input(key, cx);
            }
        } else if key == "ctrl+s" {
            cx.stop_propagation();
            if !event.is_held && self.editor.confirm.is_none() {
                if self.editor.editing() {
                    self.apply_binding(true, cx);
                } else if self.apply_plugin_edit(cx) {
                    self.command(Command::SaveSettings, cx);
                }
            }
        }
    }

    pub(super) fn editor_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if self.editor.draft.is_none() && self.editor.confirm.is_none() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "esc" | "escape" => {
                if let Some(draft) = &mut self.editor.draft
                    && draft.choosing
                {
                    draft.choosing = false;
                    self.top(KEYS);
                    cx.notify();
                } else {
                    self.cancel_edit(cx);
                }
            }
            "enter" if self.editor.editing() => self.apply_binding(false, cx),
            "pageup" | "pagedown" | "home" | "end" => return false,
            _ => (),
        }
        true
    }

    pub(super) fn conflict(&self, cfg: &Config) -> Option<String> {
        let draft = self.editor.draft.as_ref()?;
        if draft.key == draft.original || draft.key.is_empty() {
            return None;
        }
        let binding = cfg.input(self.editor.device, &draft.key)?;
        Some(format!(
            "「{}」に割り当て済みです",
            action_name(&binding.text)
        ))
    }

    pub(super) fn apply_binding(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some(draft) = &self.editor.draft else {
            return;
        };
        let device = self.editor.device;
        let text = self.editor.command.read(cx).value().trim();
        if draft.capture || draft.key.is_empty() {
            self.editor.error = Some("割り当てる入力を指定してください".into());
        } else if text.is_empty() {
            self.editor.error = Some("操作を選ぶかコマンドを入力してください".into());
        } else if Binding::parse(device, &draft.key, text).is_err() {
            self.editor.error = Some("コマンドまたは引数を確認してください".into());
        } else {
            self.command(Command::Bind(device, draft.key.clone(), text.into()), cx);
            if !draft.original.is_empty() && draft.original != draft.key {
                self.command(
                    Command::Bind(device, draft.original.clone(), String::new()),
                    cx,
                );
            }
            if save {
                self.command(Command::SaveSettings, cx);
            }
            self.cancel_edit(cx);
        }
        cx.notify();
    }

    fn new_profile(&mut self, cx: &mut Context<Self>) {
        let name = self.editor.name.read(cx).value().trim();
        if name.is_empty() {
            self.editor.error = Some("プロファイル名を入力してください".into());
        } else if name.chars().count() > 64 {
            self.editor.error = Some("プロファイル名は64文字以内で入力してください".into());
        } else if name == profile_label(DEFAULT_PROFILE)
            || self.owner.read(cx).cfg().profiles.iter().any(|n| n == name)
        {
            self.editor.error = Some("同名のプロファイルがあります".into());
        } else {
            self.editor.focus = true;
            self.editor.error = None;
            self.command(Command::SaveProfile(name.into()), cx);
        }
        cx.notify();
    }

    pub(super) fn editor_toolbar(&self, page: usize, cx: &Context<Self>) -> Option<Div> {
        let bar = row().w_full().h(px(29.)).px(px(14.)).pb(px(5.)).gap(px(6.));
        match page {
            KEYS if self.editor.draft.as_ref().is_some_and(|d| d.choosing) => Some(
                bar.child(
                    button("back-to-edit", "操作の選択を中止")
                        .gap(px(4.))
                        .child(Icon::Previous.draw(14., SUBTLE))
                        .child("戻る")
                        .on_click(cx.listener(|s, _, _, cx| s.choose_action(None, cx))),
                )
                .child(div().flex_1().min_w_0().child(self.editor.choices.clone())),
            ),
            KEYS if !self.editor.editing() => {
                let mut tabs = row().h_full().bg(rgb(BG)).rounded(px(2.));
                for (title, device) in [("キーボード", Device::Keyboard), ("マウス", Device::Mouse)]
                {
                    let on = self.editor.device == device;
                    tabs = tabs.child(
                        button(title, title)
                            .h_full()
                            .px(px(9.))
                            .when(on, |s| s.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
                            .aria_toggled(on.into())
                            .child(title)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.editor.device = device;
                                s.editor.search.update(cx, |e, cx| e.set(String::new(), cx));
                                s.top(KEYS);
                                s.cancel_edit(cx);
                            })),
                    );
                }
                Some(
                    bar.child(tabs)
                        .child(div().flex_1().min_w_0().child(self.editor.search.clone()))
                        .child(
                            push_button("new-input", "割り当てを追加")
                                .gap(px(3.))
                                .child(Icon::Plus.draw(13., TEXT))
                                .child("追加")
                                .on_click(
                                    cx.listener(|s, _, _, cx| s.start_edit(String::new(), cx)),
                                ),
                        ),
                )
            }
            PROFILES if self.editor.confirm.is_none() => Some(
                bar.child(div().flex_1().min_w_0().child(self.editor.name.clone()))
                    .child(
                        push_button("new-profile", "現在の設定を別の名前で保存")
                            .child("名前を付けて保存")
                            .on_click(cx.listener(|s, _, _, cx| s.new_profile(cx))),
                    ),
            ),
            _ => None,
        }
    }

    pub(super) fn shortcuts(&self, cfg: &Config, cx: &Context<Self>) -> Vec<AnyElement> {
        let device = self.editor.device;
        if let Some(draft) = &self.editor.draft {
            return self.binding_editor(draft, cx);
        }
        let filter = self.editor.search.read(cx).value().trim().to_lowercase();
        let defaults = device.defaults().iter().map(|(key, _)| *key);
        let buttons = ["middle", "back", "forward"]
            .into_iter()
            .filter(|_| device == Device::Mouse);
        let standard = defaults.chain(buttons);
        let custom = cfg
            .inputs(device)
            .map(|(key, _)| key)
            .filter(|key| !standard.clone().any(|k| k == *key));
        let mut items = Vec::new();
        for (i, key) in standard.clone().chain(custom).enumerate() {
            let binding = cfg.input(device, key);
            let command = binding.map_or("", |b| b.text.as_str());
            let title = if binding.is_some() {
                action_name(command)
            } else {
                "未割り当て"
            };
            let label = input::display(device, key);
            if !filter.is_empty()
                && ![key, &label, title, command]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&filter))
            {
                continue;
            }
            let key = key.to_owned();
            items.push(
                button(("shortcut", i), format!("{label}  {title}"))
                    .w_full()
                    .h(px(24.))
                    .px(px(5.))
                    .gap(px(6.))
                    .tooltip(tooltip(if command.is_empty() {
                        "割り当てを追加".to_owned()
                    } else {
                        format!("編集  {command}")
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(binding.is_none(), |s| s.text_color(rgb(MUTED)))
                            .child(title.to_owned()),
                    )
                    .child(
                        div()
                            .max_w(gpui::relative(0.58))
                            .truncate()
                            .when(device == Device::Keyboard, |s| s.font_family(LATIN))
                            .text_color(rgb(SUBTLE))
                            .child(label),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| s.start_edit(key.clone(), cx)))
                    .into_any_element(),
            );
        }
        if items.is_empty() {
            items.push(super::note("該当する操作はありません"));
        }
        items
    }

    fn choose_action(&mut self, text: Option<&str>, cx: &mut Context<Self>) {
        if let Some(draft) = &mut self.editor.draft {
            draft.choosing = false;
            if let Some(text) = text {
                self.editor
                    .command
                    .update(cx, |e, cx| e.set(text.into(), cx));
            }
            self.editor.error = None;
            self.editor.focus = true;
            self.top(KEYS);
            cx.notify();
        }
    }

    fn binding_editor(&self, draft: &Draft, cx: &Context<Self>) -> Vec<AnyElement> {
        let device = self.editor.device;
        let keyboard = device == Device::Keyboard;
        let text = self.editor.command.read(cx).value().trim();
        if draft.choosing {
            let filter = self.editor.choices.read(cx).value().trim().to_lowercase();
            let mut items: Vec<_> = ACTIONS
                .iter()
                .filter(|(action, name)| {
                    (!action.starts_with("drag-")
                        || (device == Device::Mouse && draft.key.ends_with("left")))
                        && (filter.is_empty()
                            || action.contains(&filter)
                            || name.to_lowercase().contains(&filter))
                })
                .enumerate()
                .map(|(i, &(action, label))| {
                    button(("choose-action", i), label)
                        .w_full()
                        .h(px(24.))
                        .px(px(6.))
                        .justify_between()
                        .child(label)
                        .when(action == text, |s| {
                            s.bg(rgb(SELECTED)).child(Icon::Check.draw(14., ACCENT))
                        })
                        .tooltip(tooltip(action))
                        .on_click(cx.listener(move |s, _, _, cx| s.choose_action(Some(action), cx)))
                        .into_any_element()
                })
                .collect();
            if items.is_empty() {
                items.push(super::note("該当する操作はありません"));
            }
            return items;
        }
        if draft.capture {
            let message = if keyboard {
                "割り当てるキーを押してください"
            } else {
                "ここでクリックまたはホイール操作"
            };
            let target = centered()
                .w_full()
                .h(px(100.))
                .bg(rgb(INSET))
                .rounded(px(2.))
                .border_1()
                .border_color(rgb(ACCENT))
                .child(message)
                .when(!keyboard, |s| {
                    s.on_any_mouse_down(cx.listener(|s, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        s.set_input(input::mouse(ev), cx);
                    }))
                    .on_scroll(cx.listener(|s, ev: &ScrollEvent, _, cx| {
                        cx.stop_propagation();
                        if let Some(key) = input::wheel(ev) {
                            s.set_input(key, cx);
                        }
                    }))
                });
            return vec![
                target.into_any_element(),
                super::hint("Esc でキャンセル")
                    .mt(px(5.))
                    .into_any_element(),
            ];
        }
        let label = input::display(device, &draft.key);
        let preset = action_name(text);
        let title = if text.is_empty() {
            "操作を選択"
        } else if preset == text {
            "カスタム"
        } else {
            preset
        };
        let mut rows = vec![
            setting(
                if keyboard { "キー" } else { "マウス" },
                row()
                    .min_w_0()
                    .flex_1()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(keyboard, |s| s.font_family(LATIN))
                            .child(label),
                    )
                    .child(push_button("capture", "入力を変更").child("変更").on_click(
                        cx.listener(|s, _, _, cx| {
                            if let Some(edit) = &mut s.editor.draft {
                                edit.capture = true;
                                s.editor.focus = true;
                                s.editor.error = None;
                                cx.notify();
                            }
                        }),
                    )),
            ),
            setting(
                "操作",
                button("action-menu", "操作を選択")
                    .flex_1()
                    .min_w_0()
                    .h(px(23.))
                    .px(px(8.))
                    .gap(px(5.))
                    .bg(rgb(INSET))
                    .border_1()
                    .border_color(rgb(OUTLINE))
                    .child(div().flex_1().min_w_0().truncate().child(title.to_owned()))
                    .child(Icon::Down.draw(15., MUTED))
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(edit) = &mut s.editor.draft {
                            edit.choosing = true;
                            s.editor
                                .choices
                                .update(cx, |e, cx| e.set(String::new(), cx));
                            s.editor.focus = true;
                            s.editor.error = None;
                            s.top(KEYS);
                            cx.notify();
                        }
                    })),
            ),
            setting(
                "コマンド",
                div().flex_1().min_w_0().child(self.editor.command.clone()),
            ),
        ];
        let mut buttons = row().w_full().mt(px(8.)).gap(px(6.)).justify_end();
        if let Some((_, preset)) = device.defaults().iter().find(|(key, _)| *key == draft.key)
            && text != *preset
        {
            buttons = buttons.child(
                push_button("default-binding", "この入力を既定の操作に戻す")
                    .child("既定に戻す")
                    .on_click(cx.listener(move |s, _, _, cx| s.choose_action(Some(preset), cx))),
            );
        }
        if !draft.original_command.is_empty() {
            let key = draft.original.clone();
            buttons = buttons.child(
                push_button("clear-binding", "割り当てを解除")
                    .child("割り当てを解除")
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.command(Command::Bind(device, key.clone(), String::new()), cx);
                        s.cancel_edit(cx);
                    })),
            );
        }
        rows.push(buttons.into_any_element());
        rows
    }

    pub(super) fn profiles(&self, cfg: &Config, cx: &Context<Self>) -> Vec<AnyElement> {
        if let Some(command) = &self.editor.confirm {
            let question = match command {
                Command::Profile(name) => format!(
                    "未保存の変更を破棄して「{}」を適用しますか？",
                    profile_label(name)
                ),
                Command::DeleteProfile(name) => format!("プロファイル「{name}」を削除しますか？"),
                _ => unreachable!(),
            };
            return vec![
                div()
                    .w_full()
                    .my(px(10.))
                    .child(question)
                    .into_any_element(),
            ];
        }
        let dirty = self.owner.read(cx).state.dirty;
        cfg.profiles
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let active = name == &cfg.profile;
                let removable = !active && name != DEFAULT_PROFILE;
                let label = profile_label(name).to_owned();
                let select = name.clone();
                let remove = name.clone();
                row()
                    .w_full()
                    .h(px(28.))
                    .mb(px(1.))
                    .px(px(5.))
                    .gap(px(6.))
                    .bg(rgb(if active { SELECTED } else { BG }))
                    .child(
                        centered()
                            .size(px(16.))
                            .when(active, |s| s.child(Icon::Check.draw(15., ACCENT))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .when(!active || dirty, |r| {
                        r.child(
                            button(("profile", i), format!("「{label}」を適用"))
                                .h(px(22.))
                                .px(px(7.))
                                .child(if active { "元に戻す" } else { "適用" })
                                .tooltip(tooltip(label))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    let command = Command::Profile(select.clone());
                                    s.editor.error = None;
                                    if s.owner.read(cx).state.dirty {
                                        s.editor.confirm = Some(command);
                                        s.editor.focus = true;
                                        s.top(PROFILES);
                                    } else {
                                        s.command(command, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(removable, |r| {
                        r.child(
                            button(("delete-profile", i), "プロファイルを削除")
                                .size(px(22.))
                                .child(Icon::Close.draw(14., MUTED))
                                .tooltip(tooltip("削除"))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    s.editor.confirm = Some(Command::DeleteProfile(remove.clone()));
                                    s.editor.focus = true;
                                    s.editor.error = None;
                                    s.top(PROFILES);
                                    cx.notify();
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooser_uses_real_commands_and_names_every_default() {
        for (command, _) in ACTIONS {
            Binding::parse(Device::Mouse, "ctrl+left", command).unwrap();
        }
        for device in [Device::Keyboard, Device::Mouse] {
            for (_, action) in device.defaults() {
                assert_ne!(action_name(action), *action);
            }
        }
    }
}
