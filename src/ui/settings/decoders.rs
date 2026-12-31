//! The format selector is local to this window. Only choosing an implementation
//! changes playback. Keep the current stream and overrides easy to find.
use super::{
    combo::{self, Pick, Row},
    *,
};
use crate::decoders::{GPU, catalog};
use gpui::App;
use vcat_controls::Preference;

const VIDEO: &[&str] = &[
    "h264",
    "hevc",
    "av1",
    "vp9",
    "vp8",
    "mpeg2video",
    "mpeg4",
    "vc1",
    "wmv3",
    "prores",
    "ffv1",
];
const AUDIO: &[&str] = &[
    "aac",
    "mp3",
    "ac3",
    "eac3",
    "dts",
    "truehd",
    "flac",
    "opus",
    "vorbis",
    "alac",
    "mp2",
    "pcm_s16le",
];

fn format_name(name: &str) -> String {
    match name {
        "h264" => "H.264 / AVC".into(),
        "hevc" => "H.265 / HEVC".into(),
        "vc1" => "VC-1".into(),
        "mpeg2video" => "MPEG-2 Video".into(),
        "mpeg4" => "MPEG-4 Part 2".into(),
        "prores" => "Apple ProRes".into(),
        "ac3" => "AC-3 / Dolby Digital".into(),
        "eac3" => "E-AC-3 / Dolby Digital Plus".into(),
        "truehd" => "Dolby TrueHD".into(),
        "dts" => "DTS".into(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "pcm_s16le" => "PCM 16-bit LE".into(),
        other => other.to_ascii_uppercase(),
    }
}

fn label(audio: bool, codec: &str, name: &str) -> String {
    match name {
        "auto" if audio => "自動".into(),
        "auto" => "既定の設定に従う".into(),
        "cpu" => match catalog(false).get(codec).map(|f| f.software.as_slice()) {
            Some([only]) => format!("CPU（{only}）"),
            _ => "CPU（自動）".into(),
        },
        "gpu" => format!("{GPU} を優先"),
        "aac_fixed" | "ac3_fixed" | "mp3" | "mp2" | "mp1" => format!("{name}（固定小数点）"),
        "aac" | "ac3" | "mp3float" | "mp2float" | "mp1float" => format!("{name}（浮動小数点）"),
        _ if audio => name.into(),
        _ => format!("CPU（{name}）"),
    }
}

fn formats(audio: bool, cfg: &Config, active: &str, selected: &str, search: &str) -> Vec<Row> {
    let common = if audio { AUDIO } else { VIDEO };
    let known = catalog(audio);
    let rules = if audio {
        &cfg.audio_decoders
    } else {
        &cfg.video_decoders
    };
    let mut keys: Vec<_> = known
        .keys()
        .chain(rules.keys().filter(|k| !known.contains_key(*k)))
        .collect();
    let lower = search.trim().to_ascii_lowercase();
    let mut rows = Vec::new();
    keys.sort_by_cached_key(|&codec| {
        (
            codec != active,
            cfg.decoder(audio, codec) == "auto",
            common
                .iter()
                .position(|&c| c == codec)
                .unwrap_or(usize::MAX),
        )
    });
    for codec in keys {
        let mut title = format_name(codec);
        if !lower.is_empty()
            && !codec.contains(&lower)
            && !title.to_ascii_lowercase().contains(&lower)
            && !known
                .get(codec)
                .is_some_and(|c| c.software.iter().any(|name| name.contains(&lower)))
        {
            continue;
        }
        let rule = cfg.decoder(audio, codec);
        if codec == active {
            title.push_str("   使用中");
        }
        if rule != "auto" {
            title.push_str("   ·   ");
            title.push_str(rule);
        }
        rows.push((
            title,
            codec == selected,
            Pick::Format {
                audio,
                codec: codec.clone(),
            },
        ));
    }
    rows
}

fn choices(audio: bool, codec: &str, selected: &str) -> Vec<(String, bool, Command)> {
    let pick = |choice: &str| {
        (
            label(audio, codec, choice),
            choice == selected,
            Command::Decoder {
                audio,
                codec: codec.into(),
                decoder: choice.into(),
            },
        )
    };
    let Some(known) = catalog(audio).get(codec) else {
        return vec![pick("auto")];
    };
    known
        .choices(audio)
        // A single CPU implementation needs one row. Preserve an explicitly
        // pinned name from the CLI when it is already the selected choice.
        .filter(|&choice| {
            audio
                || known.software.len() != 1
                || match choice {
                    "cpu" => selected != known.software[0],
                    "gpu" | "auto" => true,
                    _ => selected == choice,
                }
        })
        .map(pick)
        .collect()
}

fn stream(view: &View, audio: bool) -> &'static str {
    if audio {
        view.state.audio_codec
    } else {
        view.state.video_codec
    }
}

impl Settings {
    fn format<'a>(&'a self, audio: bool, view: &View) -> &'a str {
        self.formats_selected[usize::from(audio)]
            .as_deref()
            .unwrap_or_else(|| {
                let current = stream(view, audio);
                if !current.is_empty() {
                    current
                } else if audio {
                    "aac"
                } else {
                    "h264"
                }
            })
    }

    pub(super) fn formats(&self, audio: bool, cx: &App) -> Vec<Row> {
        let view = self.owner.read(cx);
        formats(
            audio,
            view.cfg(),
            stream(view, audio),
            self.format(audio, view),
            self.editor.choices.read(cx).value(),
        )
    }

    fn decoder_rows(&self, view: &View, audio: bool, cx: &Context<Self>) -> Vec<AnyElement> {
        let (id, title, id2, decoder) = if audio {
            (
                combo::AUDIO_ID,
                "音声形式",
                "audio-decoder",
                "音声デコーダー",
            )
        } else {
            (
                combo::VIDEO_ID,
                "映像形式",
                "video-decoder",
                "映像デコーダー",
            )
        };
        let codec = self.format(audio, view);
        let selected = view.cfg().decoder(audio, codec);
        let supported = catalog(audio)
            .get(codec)
            .is_some_and(|impls| impls.choices(audio).any(|name| name == selected));
        let text = if supported {
            label(audio, codec, selected)
        } else {
            format!("{selected}（使用不可）")
        };
        let mut items = vec![
            setting(
                title,
                self.combo_button(
                    id,
                    title,
                    format_name(codec),
                    move |s, cx| s.formats(audio, cx),
                    cx,
                )
                .flex_1(),
            ),
            setting(
                decoder,
                self.combo_button(
                    id2,
                    decoder,
                    text,
                    move |s, cx| {
                        let view = s.owner.read(cx);
                        let codec = s.format(audio, view);
                        choices(audio, codec, view.cfg().decoder(audio, codec))
                            .into_iter()
                            .map(|(name, on, cmd)| (name, on, Pick::Player(cmd)))
                            .collect()
                    },
                    cx,
                )
                .flex_1(),
            ),
        ];
        let current = stream(view, audio);
        if !current.is_empty() {
            let state = &view.state;
            let run = if audio {
                let (channels, rate) = state.audio_format;
                format!(
                    "{}   /   {channels} ch   /   {}",
                    state.audio_decoder,
                    super::mixer::rate_name(rate)
                )
            } else if state.hardware {
                format!("{}   /   {GPU}", state.video_decoder)
            } else {
                format!(
                    "{}   /   CPU  {} スレッド",
                    state.video_decoder, state.video_threads
                )
            };
            let run = if current == codec {
                run
            } else {
                format!("{}   /   {run}", format_name(current))
            };
            let fallback = !audio && !state.hardware && view.cfg().decoder(false, current) == "gpu";
            let run = if fallback {
                format!("{run}（GPU 不可）")
            } else {
                run
            };
            items.push(
                row()
                    .h(px(23.))
                    .w_full()
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(div().w(px(LABEL_WIDTH)).flex_none().child("使用中"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(if fallback { ACCENT } else { SUBTLE }))
                            .child(run),
                    )
                    .into_any_element(),
            );
        }
        items
    }

    pub(super) fn decoders(&self, view: &View, cx: &Context<Self>) -> Vec<AnyElement> {
        let cfg = view.cfg();
        let default = |hw| {
            if hw {
                format!("自動（{GPU} を優先）")
            } else {
                "CPU のみ".to_owned()
            }
        };
        let threads = |n| {
            if n == 0 {
                "自動".to_owned()
            } else {
                format!("{n}")
            }
        };
        let mut items = vec![
            self.combo(
                "hardware",
                "映像の既定",
                default(cfg.hwdec),
                move |v| {
                    [true, false]
                        .map(|hw| (default(hw), hw == v.cfg().hwdec, Command::Hwdec(hw)))
                        .into()
                },
                cx,
            ),
            self.combo(
                "threads",
                "CPU スレッド数",
                threads(cfg.options.threads),
                move |v| {
                    (0..=32)
                        .map(|n| {
                            (
                                threads(n),
                                n == v.cfg().options.threads,
                                Command::Set(Preference::VideoThreads(n)),
                            )
                        })
                        .collect()
                },
                cx,
            ),
            rule(),
        ];
        items.extend(self.decoder_rows(view, false, cx));
        items.push(rule());
        items.extend(self.decoder_rows(view, true, cx));
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_search_finds_aliases_overrides_and_implementations() {
        let mut cfg = Config::default();
        cfg.set_decoder(false, "av1", "cpu").unwrap();
        let rows = formats(false, &cfg, "h264", "av1", "");
        assert!(rows[0].0.contains("H.264"));
        assert!(rows[1].1 && rows[1].0.contains("cpu"));
        for (audio, search, target) in [
            (false, "H.265", "hevc"),
            (true, "aac_FIXED", "aac"),
            (true, "mp3float", "mp3"),
        ] {
            let matches = formats(audio, &cfg, "", "", search);
            assert!(
                matches.iter().any(
                    |(_, _, pick)| matches!(pick, Pick::Format { codec, .. } if codec == target)
                )
            );
        }
    }

    #[test]
    fn a_single_software_decoder_is_not_listed_twice() {
        for value in ["auto", "cpu", "h264"] {
            let items = choices(false, "h264", value);
            assert_eq!(items.iter().filter(|item| item.1).count(), 1);
            assert_eq!(
                items.iter().filter(|item| item.0.contains("CPU")).count(),
                1
            );
        }
        let items = choices(true, "aac", "aac_fixed");
        assert!(items.iter().any(|item| item.1 && item.0.contains("固定")));
    }
}
