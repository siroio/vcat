//! The application event loop and native menu live on the AppKit thread.
//! Opening media still goes through the player's serialized command queue.
use super::{PendingHandle, Source, View, pick};
use gpui::{App, Application, KeyBinding, Menu, MenuItem, WindowHandle, actions};
use std::path::PathBuf;
use vcat_controls::Command;

fn local_file(value: &str) -> Option<PathBuf> {
    let url = url::Url::parse(value).ok()?;
    if url.scheme() != "file" || url.host().is_some() {
        return None;
    }
    let path = url.to_file_path().ok()?;
    (path.is_absolute() && !path.as_os_str().as_encoded_bytes().contains(&0)).then_some(path)
}

pub(super) fn register(app: &Application, pending: &PendingHandle) {
    let send = pending.external_commands();
    let activate = send.clone();
    app.on_reopen(move |_| activate(Command::Activate));
    app.on_open_urls(move |urls| {
        // Opening a single selected item also builds the containing playlist.
        if let Some(path) = urls.iter().find_map(|value| local_file(value)) {
            send(Command::Open(path));
            send(Command::Activate);
        }
    });
}

actions!(
    vcat,
    [Open, Folder, Preferences, Close, Minimize, Hide, Quit]
);

fn open(main: WindowHandle<View>, source: Source, cx: &mut App) {
    cx.defer(move |cx| {
        let _ = main.update(cx, |_, _, cx| pick(cx.entity(), source, cx));
    });
}

pub(super) fn menus(main: WindowHandle<View>, cx: &mut App) {
    // A key equivalent can fire while GPUI has the active window borrowed.
    // Defer access until the action has finished dispatching.
    let quit = move |cx: &mut App| {
        cx.defer(move |cx| {
            let _ = main.update(cx, |v, _, _| v.player.command(Command::Quit));
        });
    };
    cx.on_action(move |_: &Quit, cx| quit(cx))
        .on_action(move |_: &Close, cx| {
            if let Some(window) = cx.active_window() {
                if window.window_id() == main.window_id() {
                    quit(cx);
                } else {
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    });
                }
            }
        })
        .on_action(|_: &Hide, cx| cx.hide())
        .on_action(|_: &Minimize, cx| {
            if let Some(active) = cx.active_window() {
                cx.defer(move |cx| {
                    let _ = active.update(cx, |_, window, _| window.minimize_window());
                });
            }
        })
        .on_action(move |_: &Preferences, cx| {
            cx.defer(move |cx| {
                let _ = main.update(cx, |v, _, cx| v.show_settings(Some(0), cx));
            });
        })
        .on_action(move |_: &Open, cx| open(main, Source::File, cx))
        .on_action(move |_: &Folder, cx| open(main, Source::Folder, cx));
    // Editing and media shortcuts are resolved by the existing TOML bindings.
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", Close, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-h", Hide, None),
    ]);
    cx.set_menus([
        Menu::new("vcat").items([
            MenuItem::action("環境設定…", Preferences),
            MenuItem::separator(),
            MenuItem::action("vcat を隠す", Hide),
            MenuItem::action("vcat を終了", Quit),
        ]),
        Menu::new("ファイル").items([
            MenuItem::action("ファイルを開く…", Open),
            MenuItem::action("フォルダーを開く…", Folder),
            MenuItem::separator(),
            MenuItem::action("ウィンドウを閉じる", Close),
        ]),
        Menu::new("ウィンドウ").items([MenuItem::action("しまう", Minimize)]),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_decodes_local_paths_once_and_rejects_remote_urls() {
        assert_eq!(
            local_file("file:///Users/me/%E5%8B%95%E7%94%BB%20A%23%2520.mov"),
            Some(PathBuf::from("/Users/me/動画 A#%20.mov"))
        );
        assert_eq!(
            local_file("file:///Volumes/USB/"),
            Some("/Volumes/USB/".into())
        );
        for url in [
            "https://example.com/a",
            "file://server/a",
            "file:///foo%00",
            "invalid",
        ] {
            assert_eq!(local_file(url), None);
        }
    }
}
