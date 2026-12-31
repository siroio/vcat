//! Lazy view of the decoders in the FFmpeg libraries that are actually loaded.
//! Normal file opening goes straight to the stream's codec, without building this list.
use std::{collections::BTreeMap, fmt::Write, sync::OnceLock};

#[cfg(windows)]
pub const GPU: &str = "D3D11VA";
#[cfg(target_os = "macos")]
pub const GPU: &str = "VideoToolbox";
#[cfg(windows)]
pub const AUDIO_BACKEND: &str = "WASAPI";
#[cfg(target_os = "macos")]
pub const AUDIO_BACKEND: &str = "Core Audio";

#[derive(Default)]
pub struct Implementations {
    pub hardware: bool,
    pub software: Vec<String>,
}

impl Implementations {
    pub fn choices(&self, audio: bool) -> impl Iterator<Item = &str> {
        std::iter::once("auto")
            .chain((!audio && self.hardware).then_some("gpu"))
            .chain((!audio && !self.software.is_empty()).then_some("cpu"))
            .chain(self.software.iter().map(String::as_str))
    }
}

type Catalog = BTreeMap<String, Implementations>;

pub fn catalog(audio: bool) -> &'static Catalog {
    static REGISTRY: [OnceLock<Catalog>; 2] = [const { OnceLock::new() }; 2];
    REGISTRY[usize::from(audio)].get_or_init(|| {
        let mut codecs = Catalog::new();
        for item in vcat_decode::decoder_choices(audio) {
            let format = codecs.entry(item.codec).or_default();
            format.hardware |= item.hardware;
            if item.software {
                format.software.push(item.decoder);
            }
        }
        codecs
    })
}

pub fn validate(audio: bool, codec: &str, decoder: &str) -> Result<(), String> {
    let kind = if audio { "音声" } else { "映像" };
    let choices = catalog(audio)
        .get(codec)
        .ok_or_else(|| format!("対応していない{kind}形式です（{codec}）"))?;
    if choices.choices(audio).any(|name| name == decoder) {
        Ok(())
    } else {
        Err(format!("{codec} には {decoder} を指定できません"))
    }
}

/// One ready-to-use preference key per line. Only query this on demand.
pub fn listing() -> String {
    let mut out = String::new();
    for (audio, name) in [(false, "video"), (true, "audio")] {
        for (codec, choices) in catalog(audio) {
            let _ = write!(out, "{name}.decoders.{codec}");
            for choice in choices.choices(audio) {
                out.push('\t');
                out.push_str(choice);
            }
            out.push('\n');
        }
    }
    out.pop();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcat_controls::parse_command;

    #[test]
    fn runtime_choices_are_accepted_by_the_cli_and_fit_one_reply() {
        let list = listing();
        assert!(list.len() < 128 * 1024 - 1);
        assert!(list.contains("video.decoders.h264\tauto"));
        assert!(list.contains("audio.decoders.aac\tauto"));
        for row in list.lines() {
            let mut fields = row.split('\t');
            let key = fields.next().unwrap();
            let (audio, codec) = vcat_controls::decoder_key(key)
                .unwrap_or_else(|| panic!("unusable decoder key {key}"));
            for name in fields {
                let cmd = format!("set {key} {name}");
                parse_command(&cmd).unwrap_or_else(|e| panic!("{cmd}: {e}"));
                validate(audio, codec, name).unwrap();
            }
        }
    }

    #[test]
    fn no_cross_codec_or_backend_substitutions() {
        for (audio, codec, choice) in [
            (true, "aac", "mp3"),
            (true, "aac", "gpu"),
            (false, "h264", "hevc"),
            (false, "h264", "h264_cuvid"),
            (false, "missing", "cpu"),
            (false, "ffv1", "gpu"),
        ] {
            assert!(validate(audio, codec, choice).is_err());
        }
    }
}
