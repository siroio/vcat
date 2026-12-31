use super::*;
use crate::update::{self, Release};
use std::path::PathBuf;
use vcat_controls::Preference;

#[derive(Default)]
pub(super) struct Updater {
    beta: bool,
    status: Status,
}

#[derive(Default)]
enum Status {
    #[default]
    Idle,
    Busy(&'static str),
    Current,
    Available(Release),
    Ready(Release, PathBuf),
    Launched,
    Failed(String),
}

#[cfg(windows)]
const OPEN: &str = "セットアップを開いて終了";
#[cfg(target_os = "macos")]
const OPEN: &str = "ディスクイメージを開いて終了";

impl Settings {
    pub(super) fn updates(&self, cfg: &Config, cx: &Context<Self>) -> Vec<AnyElement> {
        let beta = cfg.options.include_prereleases;
        let status = if self.updater.beta == beta || matches!(self.updater.status, Status::Busy(_))
        {
            &self.updater.status
        } else {
            &Status::Idle
        };
        let mut items = vec![
            setting(
                "現在のバージョン",
                number(13.).child(env!("CARGO_PKG_VERSION")),
            ),
            checkbox(
                "先行版も確認する",
                beta,
                Command::Set(Preference::IncludePrereleases(!beta)),
                cx,
            ),
            rule(),
        ];
        let mut buttons = row().w_full().h(px(32.)).gap(px(7.));
        if let Status::Busy(message) = status {
            items.push(note(*message));
            return items;
        }
        match status {
            Status::Idle => items.push(note("「更新を確認」を押すと GitHub に接続します。")),
            Status::Current if !beta => items.push(note("新しい安定版はありません。")),
            Status::Current => items.push(note("vcat は最新です。")),
            Status::Failed(e) => {
                items.push(hint(e.clone()).text_color(rgb(ERROR)).into_any_element())
            }
            Status::Available(r) => {
                items.push(note(format!(
                    "v{} を利用できます（{:.1} MB）",
                    r.version,
                    r.size as f64 / 1_000_000.
                )));
                buttons = buttons.child(
                    push_button("download", "更新ファイルを取得")
                        .child("ダウンロード")
                        .on_click(cx.listener(|s, _, _, cx| s.download_update(cx))),
                );
            }
            Status::Ready(r, _) => {
                items.push(note(format!(
                    "v{} のダウンロードと SHA-256 の照合が完了しました。",
                    r.version
                )));
                #[cfg(target_os = "macos")]
                items.push(note(
                    "開いたら vcat を「アプリケーション」にドラッグして置き換えます。",
                ));
                #[cfg(windows)]
                items.push(note(
                    "他の vcat を終了してからセットアップを進めてください。",
                ));
                buttons = buttons.child(
                    push_button("open-update", OPEN)
                        .child(OPEN)
                        .on_click(cx.listener(|s, _, _, cx| s.open_update(cx))),
                );
            }
            Status::Launched => return items,
            Status::Busy(_) => unreachable!(),
        }
        if !matches!(status, Status::Available(_) | Status::Ready(..)) {
            buttons = buttons.child(
                push_button("check-updates", "更新を確認")
                    .child("更新を確認")
                    .on_click(cx.listener(|s, _, _, cx| s.check_updates(cx))),
            );
        }
        items.push(
            buttons
                .child(
                    push_button("releases", "GitHub でリリースを表示")
                        .child("リリース履歴")
                        .on_click(cx.listener(|_, _, _, cx| cx.open_url(update::RELEASES))),
                )
                .into_any_element(),
        );
        items
    }

    fn check_updates(&mut self, cx: &mut Context<Self>) {
        let beta = self.owner.read(cx).cfg().options.include_prereleases;
        self.updater.beta = beta;
        self.run_update(
            "更新を確認中…",
            move || Ok(update::check(beta)?.map_or(Status::Current, Status::Available)),
            cx,
        );
    }

    fn download_update(&mut self, cx: &mut Context<Self>) {
        let Status::Available(release) = &self.updater.status else {
            return;
        };
        let release = release.clone();
        self.run_update(
            "ダウンロードと検証を実行中…",
            move || {
                let path = release.download()?;
                Ok(Status::Ready(release, path))
            },
            cx,
        );
    }

    fn open_update(&mut self, cx: &mut Context<Self>) {
        let Status::Ready(release, path) = &self.updater.status else {
            return;
        };
        let (release, path) = (release.clone(), path.clone());
        self.run_update(
            "更新ファイルを開いています…",
            move || {
                release.open(&path)?;
                Ok(Status::Launched)
            },
            cx,
        );
    }

    fn run_update(
        &mut self,
        message: &'static str,
        operation: impl FnOnce() -> Result<Status, String> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.updater.status, Status::Busy(_)) {
            return;
        }
        self.updater.status = Status::Busy(message);
        cx.notify();
        let task = cx.background_executor().spawn(async move { operation() });
        let owner = self.owner.downgrade();
        cx.spawn(async move |this, cx| {
            let status = task.await.unwrap_or_else(Status::Failed);
            // The user chose "open and quit". The settings window may have
            // closed while the OS was asking for permission to run the setup.
            if matches!(status, Status::Launched) {
                let _ = owner.update(cx, |v, _| v.player.command(Command::Quit));
            }
            let _ = this.update(cx, |s, cx| {
                s.updater.status = status;
                cx.notify();
            });
        })
        .detach();
    }
}
