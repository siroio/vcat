//! Text and image subtitles on the same microsecond timeline as video.
mod ass;
#[cfg(test)]
mod render_tests;
pub use ass::{AssHeader, AssRenderer, AssScript};

use super::check;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr,
    sync::Arc,
};

unsafe extern "C" {
    fn vcat_sub_open(out: *mut *mut c_void, path: *const c_char, format: *const c_char) -> c_int;
    fn vcat_sub_close(input: *mut c_void);
    fn vcat_sub_track(
        input: *mut c_void,
        from: u32,
        lang: *mut *const c_char,
        title: *mut *const c_char,
        codec: *mut *const c_char,
        preferred: *mut c_int,
        kind: *mut c_int,
    ) -> c_int;
    fn vcat_sub_select(input: *mut c_void, stream: u32) -> c_int;
    fn vcat_sub_seek(input: *mut c_void, position_us: i64) -> c_int;
    fn vcat_sub_next(
        input: *mut c_void,
        start: *mut i64,
        end: *mut i64,
        text: *mut *const c_char,
    ) -> c_int;
    fn vcat_sub_bitmap(
        input: *mut c_void,
        geometry: *mut u32,
        pixels: *mut u8,
        len: usize,
    ) -> c_int;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Ass,
    Bitmap,
}

impl Kind {
    fn from_code(code: c_int) -> Self {
        match code {
            2 => Self::Ass,
            3 => Self::Bitmap,
            _ => Self::Text,
        }
    }
}

#[derive(Debug)]
pub struct Track {
    pub stream: u32,
    pub label: String,
    pub preferred: bool,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cue {
    pub start_us: i64,
    pub end_us: i64,
    pub text: String,
    /// Original Matroska-style event. Includes style, layer, overrides and drawings.
    pub ass: Option<Arc<str>>,
}

#[derive(Debug)]
pub struct Image {
    /// Top-down, premultiplied BGRA8 in a cropped rectangle on the original canvas.
    pub pixels: Vec<u8>,
    pub origin: (u32, u32),
    pub size: (u32, u32),
    pub canvas: (u32, u32),
}

#[derive(Debug, Clone)]
pub struct Bitmap {
    pub start_us: i64,
    pub end_us: i64,
    /// An empty PGS display set clears the previous image immediately.
    pub image: Option<Arc<Image>>,
}

#[derive(Debug)]
pub enum Event {
    /// Demux progress, including stretches with no subtitles.
    Position(i64),
    Cue(Cue),
    Bitmap(Bitmap),
}

pub struct Input(*mut c_void);
pub struct Reader {
    input: Input,
    kind: Kind,
}

impl Drop for Input {
    fn drop(&mut self) {
        // The C input owns its demuxer and all its packet, codec and subtitle allocations.
        unsafe { vcat_sub_close(self.0) }
    }
}

impl Input {
    pub fn embedded(path: &Path) -> Result<Self, String> {
        Self::open(path, None)
    }

    pub fn sidecar(path: &Path) -> Result<Reader, String> {
        Self::external(path)?.select(0)
    }

    /// VobSub index files can expose several language tracks in one .sub file.
    pub fn external(path: &Path) -> Result<Self, String> {
        let format = match path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str()
        {
            "srt" => c"srt",
            "vtt" | "webvtt" => c"webvtt",
            "ass" | "ssa" => c"ass",
            "sup" => c"sup",
            "idx" => c"vobsub",
            _ => {
                return Err(
                    "SRT、WebVTT、ASS、SSA、SUP または VobSub の IDX を指定してください".into(),
                );
            }
        };
        let info = path
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if !info.is_file() || info.len() == 0 {
            return Err("空でない字幕ファイルを指定してください".into());
        }
        if format != c"sup" && info.len() > 4 * 1024 * 1024 {
            return Err("テキスト字幕と IDX の上限は 4 MiB です".into());
        }
        Self::open(path, Some(format))
    }

    fn open(path: &Path, format: Option<&CStr>) -> Result<Self, String> {
        let path = CString::new(path.to_str().ok_or("invalid Unicode subtitle path")?)
            .map_err(|_| "NUL in subtitle path")?;
        let mut input = Self(ptr::null_mut());
        // The C bridge takes no ownership of these strings and returns a droppable
        // input even if initialization fails.
        let ret = unsafe {
            vcat_sub_open(
                &mut input.0,
                path.as_ptr(),
                format.map_or(ptr::null(), CStr::as_ptr),
            )
        };
        check(ret, "Open subtitles")?;
        Ok(input)
    }

    pub fn tracks(&self) -> Vec<Track> {
        let mut result = Vec::new();
        let mut from = 0;
        while result.len() < 64 {
            let (mut language, mut title, mut codec) = (ptr::null(), ptr::null(), ptr::null());
            let mut preferred = 0;
            let mut kind = 0;
            let next = unsafe {
                vcat_sub_track(
                    self.0,
                    from,
                    &mut language,
                    &mut title,
                    &mut codec,
                    &mut preferred,
                    &mut kind,
                )
            };
            if next <= 0 {
                break;
            }
            from = next as u32;
            // Metadata strings are non-null and owned by the open demuxer.
            let fields = [language, title, codec].map(|p| {
                unsafe { CStr::from_ptr(p) }
                    .to_string_lossy()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(128)
                    .collect::<String>()
            });
            result.push(Track {
                stream: from - 1,
                label: fields
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                preferred: preferred != 0,
                kind: Kind::from_code(kind),
            });
        }
        result
    }

    pub fn select(self, stream: u32) -> Result<Reader, String> {
        let kind = check(
            unsafe { vcat_sub_select(self.0, stream) },
            "Select subtitles",
        )?;
        Ok(Reader {
            input: self,
            kind: Kind::from_code(kind),
        })
    }
}

impl Reader {
    pub fn seek(&mut self, position_us: i64) -> Result<(), String> {
        check(
            unsafe { vcat_sub_seek(self.input.0, position_us.max(0)) },
            "Seek subtitles",
        )?;
        Ok(())
    }

    pub fn read(&mut self) -> Result<Option<Event>, String> {
        loop {
            let (mut start_us, mut end_us, mut text) = (0, 0, ptr::null());
            let ret = unsafe { vcat_sub_next(self.input.0, &mut start_us, &mut end_us, &mut text) };
            match check(ret, "Decode subtitles")? {
                0 => return Ok(None),
                1 => return Ok(Some(Event::Position(start_us))),
                4 => {
                    return Ok(Some(Event::Bitmap(Bitmap {
                        start_us,
                        end_us,
                        image: self.bitmap()?.map(Arc::new),
                    })));
                }
                kind => {
                    // The decoded rectangle is valid up to the next read/seek.
                    let raw = unsafe { CStr::from_ptr(text) };
                    if raw.to_bytes().len() > 64 * 1024 {
                        return Err("subtitle cue exceeds 64 KiB".into());
                    }
                    let value = raw.to_string_lossy();
                    let text = if kind == 3 {
                        plain_ass(&value)
                    } else {
                        value.trim().into()
                    };
                    let ass =
                        (self.kind == Kind::Ass && kind == 3).then(|| Arc::from(value.as_ref()));
                    if (!text.is_empty() || ass.is_some()) && end_us > start_us {
                        return Ok(Some(Event::Cue(Cue {
                            start_us,
                            end_us,
                            text,
                            ass,
                        })));
                    }
                }
            }
        }
    }

    fn bitmap(&self) -> Result<Option<Image>, String> {
        let mut rect = [0; 6];
        // The first call checks every palette, stride and rectangle, and
        // limits the allocation to one 4096x2160 display set. No read or
        // seek can change the AVSubtitle between the two calls.
        let present = check(
            unsafe { vcat_sub_bitmap(self.input.0, rect.as_mut_ptr(), ptr::null_mut(), 0) },
            "Subtitle dimensions",
        )?;
        if present == 0 {
            return Ok(None);
        }
        let [x, y, w, h, cw, ch] = rect;
        let mut pixels = vec![0; (w * h * 4) as usize];
        check(
            unsafe {
                vcat_sub_bitmap(
                    self.input.0,
                    rect.as_mut_ptr(),
                    pixels.as_mut_ptr(),
                    pixels.len(),
                )
            },
            "Subtitle bitmap",
        )?;
        Ok(Some(Image {
            pixels,
            origin: (x, y),
            size: (w, h),
            canvas: (cw, ch),
        }))
    }
}

// FFmpeg emits ASS event payloads with eight comma-separated fields before Text.
// Keep commas in the text itself, strip overrides, and skip vector drawing commands.
fn plain_ass(raw: &str) -> String {
    let fields = if raw.starts_with("Dialogue:") { 9 } else { 8 };
    let text = raw.splitn(fields + 1, ',').nth(fields).unwrap_or(raw);
    let mut chars = text.chars().peekable();
    let mut output = String::new();
    let mut drawing = false;
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'\\') => {
                let tags = chars.by_ref().take_while(|&c| c != '}').collect::<String>();
                for tag in tags.split('\\') {
                    if let Some(n) = tag
                        .strip_prefix('p')
                        .and_then(|s| s.trim().parse::<u32>().ok())
                    {
                        drawing = n > 0;
                    }
                }
            }
            _ if drawing => {}
            '\\' => match chars.peek() {
                Some('N' | 'n') => {
                    chars.next();
                    output.push('\n');
                }
                Some('h') => {
                    chars.next();
                    output.push(' ');
                }
                _ => output.push(c),
            },
            _ => output.push(c),
        }
    }
    output.trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn ass_overrides_do_not_leak_into_text() {
        assert_eq!(
            plain_ass(r"0,0,Default,,0,0,0,,{\i1}漢字, a\Nb\h{\i0}c{\p1}m 5 6{\p0}!"),
            "漢字, a\nb c!"
        );
    }

    #[test]
    fn sidecar_formats_and_timing() {
        let dir = std::env::temp_dir().join(format!("vcat 字幕-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for (ext, body) in [
            (
                "srt",
                "\u{feff}1\r\n00:00:01,125 --> 00:00:03,750\r\n<i>漢字</i>\r\n2行目\r\n",
            ),
            (
                "vtt",
                "WEBVTT\n\ncue-1\n00:01.125 --> 00:03.750 align:start\n漢字\n2行目\n\n",
            ),
            (
                "ass",
                "[Script Info]\nScriptType: v4.00+\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.12,0:00:03.75,Default,,0,0,0,,{\\i1}漢字\\N2行目\n",
            ),
        ] {
            let path = dir.join(format!("字幕 1.{ext}"));
            fs::write(&path, body).unwrap();
            let mut reader = Input::sidecar(&path).unwrap();
            let Some(Event::Cue(cue)) = reader.read().unwrap() else {
                panic!("{ext}");
            };
            assert_eq!(cue.text, "漢字\n2行目", "{ext}");
            assert_eq!(
                cue.start_us,
                if ext == "ass" { 1_120_000 } else { 1_125_000 },
                "{ext}"
            );
            assert_eq!(cue.end_us, 3_750_000, "{ext}");
            assert!(reader.read().unwrap().is_none());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn embedded_subtitles_align_with_video_and_survive_seek() {
        let dir = std::env::temp_dir().join(format!("vcat embedded-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let sidecar = dir.join("日本語.srt");
        fs::write(
            &sidecar,
            "1\n00:00:00,250 --> 00:00:01,250\n前半\n\n2\n00:00:02,000 --> 00:00:03,000\n後半\n",
        )
        .unwrap();
        for (filename, codec) in [("test.mkv", "srt"), ("test.mp4", "mov_text")] {
            let video = dir.join(filename);
            let res = Command::new(env!("VCAT_TEST_FFMPEG"))
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=size=32x32:rate=2:duration=4",
                    "-i",
                ])
                .arg(&sidecar)
                .args([
                    "-map",
                    "0:v",
                    "-map",
                    "1:s",
                    "-map",
                    "1:s",
                    "-c:v",
                    "mpeg4",
                    "-g",
                    "2",
                    "-c:s",
                    codec,
                    "-metadata:s:s:0",
                    "language=jpn",
                    "-metadata:s:s:1",
                    "language=eng",
                    "-output_ts_offset",
                    "5",
                ])
                .arg(&video)
                .output()
                .unwrap();
            assert!(
                res.status.success(),
                "{}",
                String::from_utf8_lossy(&res.stderr)
            );
            let input = Input::embedded(&video).unwrap();
            let tracks = input.tracks();
            assert_eq!(tracks.len(), 2);
            assert!(tracks[0].label.contains("jpn") && tracks[1].label.contains("eng"));
            let mut reader = input.select(tracks[1].stream).unwrap();
            let mut cues = Vec::new();
            while let Some(event) = reader.read().unwrap() {
                if let Event::Cue(cue) = event {
                    cues.push(cue);
                }
            }
            assert_eq!(cues.len(), 2, "{filename}: {cues:?}");
            assert_eq!(
                cues[0],
                Cue {
                    start_us: 250_000,
                    end_us: 1_250_000,
                    text: "前半".into(),
                    ass: None,
                },
                "{filename}"
            );
            reader.seek(1_000_000).unwrap();
            let mut after = Vec::new();
            while let Some(event) = reader.read().unwrap() {
                if let Event::Cue(cue) = event {
                    after.push(cue);
                }
            }
            assert_eq!(after.last(), cues.last());
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
