//! libass directly on macOS or via FFmpeg's ASS filter on Windows. Feed the selected packet
//! window, never a filename that would make the filter scan the entire movie.
use super::{Cue, Image, Kind, Reader, check};
use std::{
    ffi::{CString, c_char, c_int, c_void},
    fmt::Write,
    ops::Range,
    ptr, slice,
    sync::Arc,
};

unsafe extern "C" {
    fn vcat_sub_header(input: *mut c_void, data: *mut *const u8) -> c_int;
    fn vcat_sub_font(
        input: *mut c_void,
        from: u32,
        data: *mut *const u8,
        size: *mut c_int,
    ) -> c_int;
    fn vcat_ass_open(
        out: *mut *mut c_void,
        script: *const c_char,
        width: c_int,
        height: c_int,
    ) -> c_int;
    fn vcat_ass_update(filter: *mut c_void, script: *const c_char) -> c_int;
    fn vcat_ass_free(filter: *mut c_void);
    fn vcat_ass_render(
        filter: *mut c_void,
        ms: i64,
        rect: *mut u32,
        pixels: *mut *const u8,
        stride: *mut c_int,
    ) -> c_int;
}

pub struct AssHeader {
    header: String,
    fonts: Arc<str>,
    ssa: bool,
}

pub struct AssScript {
    body: CString,
    fonts: Arc<str>,
    origin_us: i64,
    exact: Vec<TimedLine>,
}

struct TimedLine {
    interval: Range<i64>,
    bytes: Range<usize>,
}

impl Reader {
    pub fn ass_header(&self) -> Result<Option<AssHeader>, String> {
        if self.kind != Kind::Ass {
            return Ok(None);
        }
        let mut data = ptr::null();
        let size = unsafe { vcat_sub_header(self.input.0, &mut data) };
        if data.is_null() || !(1..=4 * 1024 * 1024).contains(&size) {
            return Err("ASS ヘッダーを読み込めません".into());
        }
        // Codec and attachment buffers belong to this reader and are copied
        // before its next read. No font data or filenames are written to disk.
        let bytes = unsafe { slice::from_raw_parts(data, size as usize) };
        // FFmpeg keeps inline [Fonts] sections in the header, even after
        // [Events]. Load them once with the attachments, or appended dialogue
        // is parsed as font data and timing updates reload the same fonts.
        let mut header = String::with_capacity(bytes.len());
        let mut fonts = String::new();
        let (mut ssa, mut events, mut in_fonts) = (false, false, false);
        for line in String::from_utf8_lossy(bytes)
            .trim_end_matches('\0')
            .lines()
        {
            let tag = line.trim();
            if tag.starts_with('[') {
                if tag.eq_ignore_ascii_case("[Fonts]") {
                    in_fonts = true;
                } else if tag.eq_ignore_ascii_case("[Events]") {
                    events = true;
                    in_fonts = false;
                } else if tag.eq_ignore_ascii_case("[V4 Styles]") {
                    ssa = true;
                    in_fonts = false;
                } else if tag.eq_ignore_ascii_case("[V4+ Styles]")
                    || tag.eq_ignore_ascii_case("[Script Info]")
                {
                    in_fonts = false;
                }
            }
            let dest = if in_fonts { &mut fonts } else { &mut header };
            dest.push_str(line);
            dest.push('\n');
        }
        if !events {
            header.push_str("[Events]\n");
        }
        if !fonts.is_empty() {
            header.shrink_to_fit();
        }
        let (mut from, mut size) = (0, 0);
        let mut remaining = 16 * 1024 * 1024;
        loop {
            let next = unsafe { vcat_sub_font(self.input.0, from, &mut data, &mut size) };
            if next <= 0 {
                break;
            }
            from = next as u32;
            if size > remaining {
                continue;
            }
            remaining -= size;
            if fonts.is_empty() {
                fonts.push_str("\n[Fonts]\n");
            }
            writeln!(fonts, "fontname: embedded-{next}.ttf").unwrap();
            let bytes = unsafe { slice::from_raw_parts(data, size as usize) };
            encode_font(bytes, &mut fonts);
        }
        Ok(Some(AssHeader {
            header,
            fonts: fonts.into(),
            ssa,
        }))
    }
}

// ASS's printable 6-bit attachment encoding uses 80 columns, no padding.
fn encode_font(bytes: &[u8], out: &mut String) {
    out.reserve(bytes.len() * 4 / 3 + bytes.len() / 60 + 4);
    for line in bytes.chunks(60) {
        for group in line.chunks(3) {
            let mut buf = [0; 4];
            buf[1..=group.len()].copy_from_slice(group);
            let word = u32::from_be_bytes(buf);
            for i in 0..=group.len() {
                out.push((((word >> (18 - i * 6)) & 63) as u8 + 33) as char);
            }
        }
        out.push('\n');
    }
}

impl Cue {
    pub fn animated(&self) -> bool {
        let Some(event) = self.ass.as_deref() else {
            return false;
        };
        // Nonempty Effect includes legacy Banner and Scroll. All other
        // motion comes from override tags, including karaoke timing.
        event
            .split(',')
            .nth(7)
            .is_some_and(|effect| !effect.is_empty())
            || event.split('\\').skip(1).any(|tag| {
                tag.starts_with(['k', 'K'])
                    || tag.starts_with("t(")
                    || tag.starts_with("move")
                    || tag.starts_with("fad")
            })
    }
}

impl AssHeader {
    pub fn script(&self, cues: &[Cue]) -> Result<AssScript, String> {
        let mut body = self.header.clone();
        // Rebase to the earliest event so negative container timestamps and
        // a common non-centisecond offset survive ASS's h:mm:ss.cc clock.
        let origin_us = cues.iter().map(|c| c.start_us).min().unwrap_or(0);
        let timestamp = |us: i64, round: i64| {
            let cs = us.saturating_sub(origin_us).saturating_add(round) / 10_000;
            format!(
                "{}:{:02}:{:02}.{:02}",
                cs / 360_000,
                cs / 6000 % 60,
                cs / 100 % 60,
                cs % 100
            )
        };
        // Matroska can preserve milliseconds beyond the ASS centisecond
        // clock. Rounding two adjacent events onto each other could make a
        // static caption from the previous interval linger until the next cue.
        let precise = cues.iter().any(|c| {
            [c.start_us, c.end_us]
                .into_iter()
                .any(|t| t.saturating_sub(origin_us) % 10_000 != 0)
        });
        let mut exact = Vec::new();
        let mut ordered: Vec<_> = cues.iter().collect();
        ordered.sort_by_key(|c| {
            c.ass
                .as_deref()
                .and_then(|raw| raw.split_once(',')?.0.parse::<u32>().ok())
        });
        for cue in ordered {
            // The decoder emits ReadOrder,Layer,Style,Name,Margins,Effect,Text.
            // Preserve the entire tail, including commas in overrides and text.
            let (_, event) = cue
                .ass
                .as_deref()
                .and_then(|s| s.split_once(','))
                .ok_or("ASS イベントを読み込めません")?;
            let (layer, tail) = event
                .split_once(',')
                .ok_or("ASS レイヤーを読み込めません")?;
            let line = body.len();
            writeln!(
                body,
                "Dialogue: {},{},{},{}",
                if self.ssa { "Marked=0" } else { layer },
                timestamp(cue.start_us, 0),
                timestamp(cue.end_us, 9_999),
                tail
            )
            .unwrap();
            if precise {
                exact.push(TimedLine {
                    interval: cue.start_us..cue.end_us,
                    bytes: line..body.len(),
                });
            }
        }
        Ok(AssScript {
            body: CString::new(body).map_err(|_| "ASS に無効な文字が含まれています")?,
            fonts: self.fonts.clone(),
            origin_us,
            exact,
        })
    }
}

pub struct AssRenderer {
    filter: *mut c_void,
    script: Arc<AssScript>,
    canvas: (u32, u32),
    valid: Range<i64>,
}

impl Drop for AssRenderer {
    fn drop(&mut self) {
        unsafe { vcat_ass_free(self.filter) }
    }
}

impl AssRenderer {
    pub fn new(script: Arc<AssScript>, canvas: (u32, u32)) -> Result<Self, String> {
        let mut renderer = Self {
            filter: ptr::null_mut(),
            script,
            canvas,
            valid: 0..0,
        };
        let with_fonts;
        let script = if renderer.script.fonts.is_empty() {
            &renderer.script.body
        } else {
            let mut data = renderer.script.body.as_bytes().to_vec();
            data.extend(renderer.script.fonts.as_bytes());
            with_fonts = CString::new(data).unwrap();
            &with_fonts
        };
        check(
            unsafe {
                vcat_ass_open(
                    &mut renderer.filter,
                    script.as_ptr(),
                    canvas.0 as i32,
                    canvas.1 as i32,
                )
            },
            "ASS renderer",
        )?;
        Ok(renderer)
    }

    pub fn update(&mut self, script: Arc<AssScript>, canvas: (u32, u32)) -> Result<(), String> {
        if self.canvas != canvas || !Arc::ptr_eq(&self.script.fonts, &script.fonts) {
            *self = Self::new(script, canvas)?;
        } else if !Arc::ptr_eq(&self.script, &script) {
            check(
                unsafe { vcat_ass_update(self.filter, script.body.as_ptr()) },
                "ASS update",
            )?;
            self.script = script;
            self.valid = 0..0;
        }
        Ok(())
    }

    pub fn render(&mut self, us: i64) -> Result<Option<Image>, String> {
        // Only off-grid container timestamps need an exact active set.
        // Keep the original event times for motion and karaoke interpolation.
        if let Some(first) = self.script.exact.first()
            && !self.valid.contains(&us)
        {
            let body = self.script.body.as_bytes();
            let mut active = body[..first.bytes.start].to_vec();
            let mut valid = i64::MIN..i64::MAX;
            for line in &self.script.exact {
                if line.interval.contains(&us) {
                    active.extend_from_slice(&body[line.bytes.clone()]);
                }
                for t in [line.interval.start, line.interval.end] {
                    if t <= us {
                        valid.start = valid.start.max(t);
                    } else {
                        valid.end = valid.end.min(t);
                    }
                }
            }
            if active.len() == first.bytes.start {
                return Ok(None);
            }
            let script = CString::new(active).unwrap();
            check(
                unsafe { vcat_ass_update(self.filter, script.as_ptr()) },
                "ASS timing",
            )?;
            self.valid = valid;
        }
        let ms = us.saturating_sub(self.script.origin_us).div_euclid(1000);
        let (mut rect, mut data, mut pitch) = ([0; 4], ptr::null(), 0);
        let present = check(
            unsafe { vcat_ass_render(self.filter, ms, rect.as_mut_ptr(), &mut data, &mut pitch) },
            "ASS rendering",
        )?;
        if present == 0 {
            return Ok(None);
        }
        let [x, y, w, h] = rect;
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for row in 0..h as usize {
            // Each cropped row points inside the current BGRA frame. The
            // filter retains it until the next mutable call or destruction.
            let bytes =
                unsafe { slice::from_raw_parts(data.add(row * pitch as usize), w as usize * 4) };
            pixels.extend_from_slice(bytes);
        }
        Ok(Some(Image {
            pixels,
            origin: (x, y),
            size: (w, h),
            canvas: self.canvas,
        }))
    }
}
