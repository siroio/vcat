//! The catalog is read on demand. Only explicit enable/reload commands run Lua.
use super::*;
use crate::{
    plugins::{Plugins, Script},
    ui::entry::{Edit, Entry},
};
use std::{
    fs,
    io::{ErrorKind, Write},
    path::Path,
};
use vcat_controls::{PluginValue, plugin_name};

fn discover(dir: &Path) -> std::io::Result<Vec<String>> {
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        result => result?,
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|s| s == "lua")
            && let Some(name) = path.file_stem().and_then(|n| n.to_str())
            && plugin_name(name).is_ok()
            && entry.file_type()?.is_file()
        {
            names.push(name.to_owned());
        }
    }
    names.sort_by_cached_key(|name| name.to_ascii_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    Ok(names)
}

fn add_sample(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::File::create_new(dir.join("step.lua"))?
        .write_all(include_bytes!("../../../examples/step.lua"))
}

// Keep the checkbox under the pointer in place. Missing scripts still need
// a row so a failed startup can be fixed without editing the TOML by hand.
fn listed<'a>(
    files: &'a [String],
    enabled: &'a [String],
) -> impl Iterator<Item = (&'a String, bool)> {
    let present = files.iter().map(|file| {
        enabled
            .iter()
            .find(|name| name.eq_ignore_ascii_case(file))
            .map_or((file, false), |name| (name, true))
    });
    let missing = enabled
        .iter()
        .filter(|name| !files.iter().any(|file| file.eq_ignore_ascii_case(name)))
        .map(|name| (name, true));
    present.chain(missing)
}

#[derive(Clone, Copy)]
enum Browse {
    Scan,
    Open,
    Sample,
}

#[derive(Default)]
pub(super) struct Manager {
    files: Option<Vec<String>>,
    loading: bool,
    detail: Option<String>,
    draft: Option<Draft>,
}

struct Draft {
    key: String,
    value: PluginValue,
    entry: Entity<Entry>,
}

impl Manager {
    pub(super) fn editing(&self) -> bool {
        self.draft.is_some()
    }
}

impl Settings {
    pub(super) fn sync_plugins(&mut self, page: usize, cx: &mut Context<Self>) {
        if page != PLUGINS {
            self.plugins.files = None;
            self.plugins.detail = None;
            self.plugins.draft = None;
        } else if self.plugins.files.is_none() {
            self.browse_plugins(Browse::Scan, cx);
        } else if let Some(name) = self.plugins.detail.as_ref() {
            let owner = self.owner.read(cx);
            let Some(Ok(script)) = owner.state.scripts.as_ref().and_then(|all| all.get(name))
            else {
                self.plugin_back(cx);
                return;
            };
            if let Some(draft) = self.plugins.draft.as_ref()
                && script
                    .defaults
                    .get(&draft.key)
                    .map(|default| Script::value(name, &draft.key, default, Some(owner.cfg())))
                    != Some(&draft.value)
            {
                self.plugins.draft = None;
                self.editor.error = Some("設定が更新されました。もう一度選択してください".into());
            }
        }
    }

    fn browse_plugins(&mut self, action: Browse, cx: &mut Context<Self>) {
        if self.plugins.loading {
            return;
        }
        self.plugins.loading = true;
        self.editor.error = None;
        let scan = cx.background_executor().spawn(async move {
            let dir = Plugins::directory()?;
            let result = match action {
                Browse::Open => fs::create_dir_all(&dir),
                Browse::Sample => add_sample(&dir),
                Browse::Scan => Ok(()),
            };
            result
                .and_then(|_| discover(&dir))
                .map(|list| (dir, list))
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = scan.await;
            let _ = this.update(cx, |s, cx| {
                s.plugins.loading = false;
                if s.owner.read(cx).page != Some(PLUGINS) {
                    return;
                }
                match result {
                    Ok((dir, files)) => {
                        s.plugins.files = Some(files);
                        if matches!(action, Browse::Open) {
                            cx.open_with_system(&dir);
                        }
                    }
                    Err(error) => {
                        s.plugins.files.get_or_insert_with(Vec::new);
                        s.editor.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_plugin(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.plugins.detail = name;
        self.plugins.draft = None;
        self.scroll[PLUGINS].set_offset(point(px(0.), px(0.)));
        self.cancel_edit(cx);
    }

    pub(super) fn plugin_back(&mut self, cx: &mut Context<Self>) -> bool {
        if self.plugins.detail.is_none() {
            return false;
        }
        self.show_plugin(None, cx);
        true
    }

    fn edit_plugin(
        &mut self,
        key: String,
        value: PluginValue,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.apply_plugin_edit(cx) {
            return;
        }
        let entry = cx.new(|cx| Entry::new("値を入力", 256, cx));
        entry.update(cx, |field, cx| {
            field.set(value.to_string(), cx);
            field.focus_for_edit(window, cx);
        });
        cx.subscribe(&entry, |s, _, event, cx| {
            s.editor.error = None;
            match event {
                Edit::Changed => (),
                Edit::Submit => {
                    if s.apply_plugin_edit(cx) {
                        s.cancel_edit(cx);
                    }
                }
                Edit::Cancel => {
                    s.plugins.draft = None;
                    s.cancel_edit(cx);
                }
            }
            cx.notify();
        })
        .detach();
        self.plugins.draft = Some(Draft { key, value, entry });
        cx.notify();
    }

    pub(super) fn apply_plugin_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(name), Some(draft)) = (&self.plugins.detail, &self.plugins.draft) else {
            return true;
        };
        let text = draft.entry.read(cx).value();
        match draft.value.parse_input(text) {
            Ok(value) if value != draft.value => self.command(
                Command::PluginOption(name.clone(), draft.key.clone(), Some(text.into())),
                cx,
            ),
            Ok(_) => (),
            Err(error) => {
                self.editor.error = Some(error.into());
                cx.notify();
                return false;
            }
        }
        self.plugins.draft = None;
        self.editor.error = None;
        cx.notify();
        true
    }

    pub(super) fn plugins_page(&self, cfg: &Config, cx: &Context<Self>) -> Vec<AnyElement> {
        let scripts = self.owner.read(cx).state.scripts.as_deref();
        if let Some(name) = self.plugins.detail.as_ref()
            && let Some(Ok(script)) = scripts.and_then(|s| s.get(name))
        {
            return self.plugin_detail(name, script, cfg, cx);
        }
        let files = self.plugins.files.as_deref().unwrap_or_default();
        let mut items = vec![
            row().w_full().h(px(31.)).gap(px(6.))
                .child(push_button("plugins-folder", "フォルダーを開く").child("フォルダーを開く")
                    .on_click(cx.listener(|s, _, _, cx| s.browse_plugins(Browse::Open, cx))))
                .child(push_button("plugins-reload", "再読み込み").child("再読み込み")
                    .tooltip(tooltip("一覧を更新し、有効なスクリプトを読み直します"))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.command(Command::ReloadPlugins, cx);
                        s.browse_plugins(Browse::Scan, cx);
                    })))
                .when(self.plugins.files.is_some() && !files.iter().any(|f| f.eq_ignore_ascii_case("step")), |r| r.child(
                    push_button("plugins-example", "サンプル追加").child("サンプル追加")
                        .tooltip(tooltip("コマ移動のサンプル step.lua を追加します。実行には有効化が必要です"))
                        .on_click(cx.listener(|s, _, _, cx| s.browse_plugins(Browse::Sample, cx)))))
                .into_any_element(),
            rule(),
        ];
        if cfg.plugins.is_empty() && files.is_empty() {
            items.push(note(if self.plugins.loading {
                "読み込み中…"
            } else {
                "フォルダーに .lua ファイルを置いて「再読み込み」を押してください。"
            }));
        }
        for (index, (name, on)) in listed(files, &cfg.plugins).enumerate() {
            let toggle = Command::EnablePlugin(name.clone(), !on);
            let status = scripts.and_then(|s| s.get(name));
            let mut line = row().w_full().h(px(29.)).gap(px(8.)).child(
                button(("plugin", index), name.clone())
                    .role(Role::CheckBox)
                    .aria_toggled(on.into())
                    .flex_1()
                    .min_w_0()
                    .h(px(24.))
                    .gap(px(7.))
                    .child(
                        centered()
                            .flex_none()
                            .size(px(14.))
                            .rounded(px(2.))
                            .border_1()
                            .border_color(rgb(OUTLINE))
                            .bg(rgb(INSET))
                            .when(on, |b| b.child(Icon::Check.draw(14., TEXT))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("{name}.lua")),
                    )
                    .tooltip(tooltip(format!("{name}.lua の有効・無効を切り替え")))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.editor.error = None;
                        s.command(toggle.clone(), cx);
                    })),
            );
            if let Some(Ok(_)) = status {
                let id = name.clone();
                line = line.child(
                    push_button(("plugin-settings", index), "設定")
                        .child("設定")
                        .on_click(
                            cx.listener(move |s, _, _, cx| s.show_plugin(Some(id.clone()), cx)),
                        ),
                );
            }
            items.push(line.into_any_element());
            if let Some(Err(error)) = status {
                items.push(
                    hint(error.clone())
                        .text_color(rgb(ERROR))
                        .into_any_element(),
                );
            }
        }
        items.push(note("信頼できるスクリプトだけを有効にしてください。"));
        items
    }

    fn plugin_detail(
        &self,
        name: &str,
        script: &Script,
        cfg: &Config,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut items = vec![
            row()
                .w_full()
                .h(px(31.))
                .gap(px(10.))
                .child(
                    push_button("plugin-back", "一覧に戻る")
                        .child("一覧に戻る")
                        .on_click(cx.listener(|s, _, _, cx| {
                            if s.apply_plugin_edit(cx) {
                                s.plugin_back(cx);
                            }
                        })),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(format!("{name}.lua")),
                )
                .into_any_element(),
            rule(),
        ];
        for (index, (key, default)) in script.defaults.iter().enumerate() {
            let value = Script::value(name, key, default, Some(cfg));
            let label = script.labels.get(key).unwrap_or(key);
            let mut line = row().w_full().h(px(30.)).gap(px(6.)).child(
                div()
                    .id(("option-label", index))
                    .w(px(125.))
                    .truncate()
                    .tooltip(tooltip(if label == key {
                        key.clone()
                    } else {
                        format!("{label}  ({key})")
                    }))
                    .child(label.clone()),
            );
            let reset = Command::PluginOption(name.into(), key.clone(), None);
            let edited = cfg
                .plugin_options
                .get(name)
                .is_some_and(|v| v.contains_key(key));
            if let Some(draft) = self
                .plugins
                .draft
                .as_ref()
                .filter(|draft| draft.key == *key)
            {
                line = line
                    .child(div().flex_1().min_w_0().child(draft.entry.clone()))
                    .child(
                        push_button(("plugin-apply", index), "適用")
                            .child("適用")
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.apply_plugin_edit(cx);
                            })),
                    );
            } else {
                let field = button(("option", index), label.clone())
                    .h(px(23.))
                    .flex_1()
                    .min_w_0()
                    .border_1()
                    .border_color(rgb(OUTLINE))
                    .bg(rgb(INSET))
                    .px(px(8.));
                let field = match value {
                    PluginValue::Boolean(on) => {
                        let command = Command::PluginOption(
                            name.into(),
                            key.clone(),
                            Some((!*on).to_string()),
                        );
                        field
                            .role(Role::CheckBox)
                            .aria_toggled((*on).into())
                            .justify_start()
                            .gap(px(7.))
                            .child(
                                centered()
                                    .size(px(14.))
                                    .rounded(px(2.))
                                    .border_1()
                                    .border_color(rgb(EDGE))
                                    .when(*on, |check| check.child(Icon::Check.draw(14., TEXT))),
                            )
                            .child(if *on { "オン" } else { "オフ" })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.apply_plugin_edit(cx) {
                                    s.command(command.clone(), cx);
                                }
                            }))
                    }
                    value => {
                        let (key, value) = (key.clone(), value.clone());
                        let text = value.to_string();
                        field
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .when(text.is_empty(), |s| s.text_color(rgb(MUTED)))
                                    .child(if text.is_empty() {
                                        "未入力".to_owned()
                                    } else {
                                        text
                                    }),
                            )
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.edit_plugin(key.clone(), value.clone(), w, cx)
                            }))
                    }
                };
                line = line.child(field).child(div().w(px(62.)).when(edited, |s| {
                    s.child(
                        push_button(("option-reset", index), "初期値に戻す")
                            .child("初期値")
                            .tooltip(tooltip(format!("初期値に戻す  {default}")))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if s.apply_plugin_edit(cx) {
                                    s.command(reset.clone(), cx);
                                }
                            })),
                    )
                }));
            }
            items.push(line.into_any_element());
        }
        if !script.commands.is_empty() {
            if !script.defaults.is_empty() {
                items.push(rule());
            }
            for (index, command) in script.commands.iter().enumerate() {
                let cmd = Command::Plugin(command.clone());
                items.push(
                    row()
                        .w_full()
                        .h(px(29.))
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("plugin {command}")),
                        )
                        .child(
                            push_button(("run-plugin", index), "実行")
                                .child("実行")
                                .tooltip(tooltip("引数なしでコマンドを実行します"))
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if s.apply_plugin_edit(cx) {
                                        s.command(cmd.clone(), cx);
                                    }
                                })),
                        )
                        .into_any_element(),
                );
            }
        } else if script.defaults.is_empty() {
            items.push(note("このプラグインには変更できる設定がありません。"));
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_an_item_preserves_file_order_and_can_disable_missing_scripts() {
        let files = ["compare".to_owned(), "step".to_owned()];
        let enabled = ["Step".to_owned(), "removed".to_owned()];
        let rows = listed(&files, &enabled)
            .map(|(n, on)| (n.as_str(), on))
            .collect::<Vec<_>>();
        assert_eq!(
            rows,
            [("compare", false), ("Step", true), ("removed", true)]
        );
    }

    #[test]
    fn browsing_lists_only_usable_files_without_loading_code() {
        let dir = std::env::temp_dir().join(format!("vcat-plugins-{}", std::process::id()));
        assert!(discover(&dir).unwrap().is_empty());
        assert!(!dir.exists());
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("broken.lua"), "while true do end").unwrap();
        fs::write(dir.join("not valid.lua"), "invalid").unwrap();
        fs::write(dir.join("note.log"), "test").unwrap();
        fs::create_dir(dir.join("notafile.lua")).unwrap();
        assert_eq!(discover(&dir).unwrap(), ["broken"]);
        add_sample(&dir).unwrap();
        assert_eq!(discover(&dir).unwrap(), ["broken", "step"]);
        let sample = dir.join("step.lua");
        fs::write(&sample, "different").unwrap();
        assert!(add_sample(&dir).is_err());
        assert_eq!(fs::read_to_string(&sample).unwrap(), "different");
        fs::remove_dir_all(dir).unwrap();
    }
}
