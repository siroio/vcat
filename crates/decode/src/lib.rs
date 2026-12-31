//! Direct FFmpeg decoding. Each decoder owns a local file handle and is driven
//! on its caller's thread. Audio and video share the video stream's time origin.

pub mod subtitles;

use std::{
    collections::{BTreeMap, VecDeque},
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr, slice,
};

// Up to 18 speculative outputs or 16 playback outputs. Only pointers
// live on the stack while FFmpeg decides which to release.
const MAX_RECENT: usize = 18;

#[derive(Clone, Copy)]
#[repr(C)]
enum DecoderMode {
    Normal,
    Worker,
    Index,
}

unsafe extern "C" {
    fn vcat_next_decoder(
        iter: *mut *mut c_void,
        audio: c_int,
        codec: *mut *const c_char,
        decoder: *mut *const c_char,
        hardware: *mut c_int,
        software: *mut c_int,
    ) -> c_int;
    fn vcat_probe(decoder: *mut *mut c_void, path: *const c_char) -> c_int;
    fn vcat_select_audio(decoder: *mut c_void, track: *mut c_int) -> c_int;
    fn vcat_codec_name(decoder: *mut c_void) -> *const c_char;
    fn vcat_decoder_name(decoder: *mut c_void) -> *const c_char;
    fn vcat_threads(decoder: *mut c_void) -> c_int;
    fn vcat_start(
        decoder: *mut c_void,
        device: *mut c_void,
        audio_rate: c_int,
        mode: DecoderMode,
        requested: *const c_char,
        threads: c_int,
        duration_us: *mut i64,
        fps: *mut f64,
    ) -> c_int;
    fn vcat_close(decoder: *mut c_void);
    fn vcat_keyframe_before(decoder: *mut c_void, time_us: i64) -> i64;
    fn vcat_seek(decoder: *mut c_void, time_us: i64) -> c_int;
    fn vcat_check_tail(
        decoder: *mut c_void,
        seek_us: i64,
        min_key_us: i64,
        limit_us: i64,
        guard_us: i64,
    ) -> i64;
    fn vcat_previous_tick(decoder: *mut c_void, us: i64, duration_us: i64) -> i64;
    fn vcat_clean_keyframe(frame: *const Frame) -> c_int;
    fn vcat_matches_boundary(frame: *const Frame, key: i64) -> c_int;
    fn vcat_has_audio(decoder: *mut c_void) -> c_int;
    fn vcat_chapter(
        decoder: *mut c_void,
        from: u32,
        start_us: *mut i64,
        title: *mut *const c_char,
    ) -> u32;
    fn vcat_audio_info(
        decoder: *mut c_void,
        from: c_int,
        language: *mut *const c_char,
        title: *mut *const c_char,
        name: *mut *const c_char,
    ) -> c_int;
    fn vcat_hardware(decoder: *mut c_void) -> c_int;
    fn vcat_can_prune(decoder: *mut c_void) -> c_int;
    fn vcat_rewind_slots(decoder: *mut c_void, sustained: c_int) -> c_int;
    fn vcat_dependency_pool_full(decoder: *mut c_void) -> c_int;
    fn vcat_playback_slots(decoder: *mut c_void) -> c_int;
    fn vcat_recycling_video(
        decoder: *mut c_void,
        frame: *mut Frame,
        recent: *mut *mut Frame,
        count: usize,
        output: VideoOutput,
        before_us: i64,
    ) -> c_int;
    fn vcat_video(
        decoder: *mut c_void,
        frame: *mut Frame,
        output: VideoOutput,
        before_us: i64,
    ) -> c_int;
    fn vcat_thumbnail(decoder: *mut c_void, frame: *mut Frame, target_us: i64) -> c_int;
    fn vcat_audio(
        decoder: *mut c_void,
        mask: u32,
        pts_us: *mut i64,
        samples: *mut *const f32,
    ) -> c_int;
    fn av_frame_free(frame: *mut *mut c_void);
    fn av_strerror(code: c_int, buf: *mut c_char, len: usize) -> c_int;
    fn avcodec_version() -> u32;
    fn avformat_version() -> u32;
}

fn check(code: c_int, operation: &str) -> Result<c_int, String> {
    if code >= 0 {
        return Ok(code);
    }
    let mut buf = [0; 128];
    // av_strerror always writes a terminated string, including on failure.
    unsafe { av_strerror(code, buf.as_mut_ptr(), buf.len()) };
    let reason = unsafe { CStr::from_ptr(buf.as_ptr()) }.to_string_lossy();
    Err(format!("{operation}: {reason} ({code})"))
}

/// An implementation registered by the linked FFmpeg build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderChoice {
    /// Canonical codec descriptor, independent of the implementation.
    pub codec: String,
    pub decoder: String,
    /// Supports the platform's surface path. Device and profile support may vary.
    pub hardware: bool,
    pub software: bool,
}

// SAFETY: callers pass only NUL-terminated names from the linked FFmpeg
// libraries' static AVCodecDescriptor and AVCodec registries, never metadata.
unsafe fn registry_name(name: *const c_char) -> &'static str {
    unsafe { CStr::from_ptr(name) }
        .to_str()
        .unwrap_or("unknown")
}

/// Enumerate audio or video decoders on demand, without opening a device or file.
pub fn decoder_choices(audio: bool) -> Vec<DecoderChoice> {
    let mut choices = Vec::new();
    let mut iter = ptr::null_mut();
    loop {
        let (mut codec, mut decoder) = (ptr::null(), ptr::null());
        let (mut hardware, mut software) = (0, 0);
        let found = unsafe {
            vcat_next_decoder(
                &mut iter,
                audio.into(),
                &mut codec,
                &mut decoder,
                &mut hardware,
                &mut software,
            )
        };
        if found == 0 {
            return choices;
        }
        choices.push(DecoderChoice {
            codec: unsafe { registry_name(codec) }.into(),
            decoder: unsafe { registry_name(decoder) }.into(),
            hardware: hardware != 0,
            software: software != 0,
        });
    }
}

struct Input {
    raw: *mut c_void,
    track: c_int,
    duration_us: i64,
    fps: f64,
}

/// A local file with stream metadata and any packets buffered during probing.
/// The decoder and its device are chosen later on the same thread.
pub struct Source<'a> {
    path: &'a Path,
    input: Input,
}

impl<'a> Source<'a> {
    pub fn probe(path: &'a Path) -> Result<Self, String> {
        let name = CString::new(path.to_str().ok_or("Invalid Unicode in file path")?)
            .map_err(|_| "NUL in file path")?;
        let mut input = Input {
            raw: ptr::null_mut(),
            track: 0,
            duration_us: 0,
            fps: 0.,
        };
        // Once allocated, even a partially initialized context belongs to input.
        let status = unsafe { vcat_probe(&mut input.raw, name.as_ptr()) };
        check(status, "Open media").map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self { path, input })
    }

    pub fn path(&self) -> &'a Path {
        self.path
    }

    /// Canonical name of the best video stream selected during the probe.
    pub fn video_codec(&self) -> Option<&'static str> {
        self.input.codec_name()
    }

    unsafe fn start(
        self,
        device: *mut c_void,
        rate: c_int,
        track: c_int,
        mode: DecoderMode,
        rules: &BTreeMap<String, String>,
        threads: u16,
    ) -> Result<Input, String> {
        if threads > 32 {
            return Err("Video decoder threads must be between 0 and 32".into());
        }
        let mut input = self.input;
        input.track = track;
        if rate != 0 {
            let status = unsafe { vcat_select_audio(input.raw, &mut input.track) };
            check(status, "Select audio").map_err(|e| format!("{}: {e}", self.path.display()))?;
        }
        let rule = if rules.is_empty() {
            None
        } else {
            input
                .codec_name()
                .and_then(|codec| rules.get(codec))
                .filter(|s| *s != "auto")
        };
        let requested = rule
            .map(|s| CString::new(s.as_str()))
            .transpose()
            .map_err(|_| "NUL in decoder name")?;
        let status = unsafe {
            vcat_start(
                input.raw,
                device,
                rate,
                mode,
                requested.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                threads.into(),
                &mut input.duration_us,
                &mut input.fps,
            )
        };
        check(status, "Open media").map_err(|e| match rule {
            Some(name) => format!(
                "{}: decoder '{name}' for {}: {e}",
                self.path.display(),
                input.codec_name().unwrap_or("unknown")
            ),
            None => format!("{}: {e}", self.path.display()),
        })?;
        Ok(input)
    }

    /// Open the best video stream without repeating the probe.
    ///
    /// # Safety
    /// Same device requirements as [`Decoder::open`].
    pub unsafe fn video(self, device: *mut c_void) -> Result<Decoder, String> {
        unsafe { self.video_with_options(device, &BTreeMap::new(), 0) }
    }

    /// Apply a per-codec rule to playback. Missing or `auto` keeps FFmpeg's
    /// default, `cpu` disables the device, `gpu` requests it when available,
    /// and an implementation name selects that CPU decoder. Zero threads
    /// leaves FFmpeg's default intact. Explicit CPU counts range from 1 to 32.
    ///
    /// # Safety
    /// Same device requirements as [`Decoder::open`].
    pub unsafe fn video_with_options(
        self,
        device: *mut c_void,
        rules: &BTreeMap<String, String>,
        threads: u16,
    ) -> Result<Decoder, String> {
        unsafe { self.video_with_mode(device, DecoderMode::Normal, rules, threads) }
    }

    unsafe fn video_with_mode(
        self,
        device: *mut c_void,
        mode: DecoderMode,
        rules: &BTreeMap<String, String>,
        threads: u16,
    ) -> Result<Decoder, String> {
        let input = unsafe { self.start(device, 0, 0, mode, rules, threads) }?;
        Ok(Decoder {
            input,
            seek_target: None,
        })
    }
}

impl Input {
    fn codec_name(&self) -> Option<&'static str> {
        let name = unsafe { vcat_codec_name(self.raw) };
        (!name.is_null()).then(|| unsafe { registry_name(name) })
    }

    fn decoder_name(&self) -> &'static str {
        unsafe { registry_name(vcat_decoder_name(self.raw)) }
    }

    fn seek(&mut self, time_us: i64) -> Result<(), String> {
        check(unsafe { vcat_seek(self.raw, time_us.max(0)) }, "Seek")?;
        Ok(())
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        unsafe { vcat_close(self.raw) };
    }
}

pub struct Decoder {
    input: Input,
    seek_target: Option<i64>,
}

/// A CPU decoder whose output may have undefined pixels. Restrict it to
/// timestamps so it cannot be used to render a preview or a display frame.
pub struct TimestampDecoder(Decoder);

impl TimestampDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        unsafe {
            Source::probe(path)?.video_with_mode(
                ptr::null_mut(),
                DecoderMode::Index,
                &BTreeMap::new(),
                0,
            )
        }
        .map(Self)
    }

    pub fn seek(&mut self, time_us: i64) -> Result<(), String> {
        self.0.seek(time_us)
    }

    pub fn next_timestamp(&mut self) -> Result<Option<i64>, String> {
        self.0.next_timestamp()
    }

    /// A demuxer or decoder update may change the resulting timeline.
    pub fn versions() -> (u32, u32) {
        unsafe { (avformat_version(), avcodec_version()) }
    }
}

#[derive(Clone, Copy)]
#[repr(C)]
enum VideoOutput {
    TimestampOnly,
    DisplayFrame,
    ThumbnailStart,
    DependencyFrame,
}

impl Decoder {
    /// Open the best video stream. Pass null to force CPU decoding.
    ///
    /// # Safety
    /// On Windows a non-null device must be a valid ID3D11Device for this
    /// call. D3D11VA retains a COM reference and enables context protection.
    /// On macOS any non-null token requests VideoToolbox and is never dereferenced.
    pub unsafe fn open(path: &Path, device: *mut c_void) -> Result<Self, String> {
        unsafe { Source::probe(path)?.video(device) }
    }

    /// Open a CPU decoder for on-demand previews. Request
    /// two threads to balance decoding speed and memory for queued frames.
    pub fn open_worker(path: &Path) -> Result<Self, String> {
        unsafe {
            Source::probe(path)?.video_with_mode(
                ptr::null_mut(),
                DecoderMode::Worker,
                &BTreeMap::new(),
                0,
            )
        }
    }

    pub fn codec_name(&self) -> &'static str {
        self.input.codec_name().unwrap_or("unknown")
    }

    pub fn decoder_name(&self) -> &'static str {
        self.input.decoder_name()
    }

    /// Thread count reported by the open FFmpeg decoder context.
    pub fn threads(&self) -> u16 {
        unsafe { vcat_threads(self.input.raw) as u16 }
    }

    /// Decode one frame in presentation order, including delayed frames at EOF.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, String> {
        self.next_video(VideoOutput::DisplayFrame, 0)
    }

    /// Disposable outputs from a fixed pool, including the current picture.
    /// Zero for VideoToolbox, whose dynamic buffers use the regular cache.
    pub fn playback_slots(&self) -> usize {
        unsafe { vcat_playback_slots(self.input.raw) as usize }.min(16)
    }

    /// Decode one picture, allowing the decoder to recycle earlier output
    /// from the front of the queue. The caller's tags stay with their frames.
    pub fn next_frame_recycling<T>(
        &mut self,
        recent: &mut VecDeque<(T, Frame)>,
    ) -> Result<Option<Frame>, String> {
        self.next_recycling(recent, |(_, f)| f, VideoOutput::DisplayFrame, 0)
    }

    /// Only lend speculative pictures from the new window. The decoder
    /// may retire a prefix, even if a packet contains hidden references.
    pub fn next_dependency_recycling<T>(
        &mut self,
        before_us: i64,
        recent: &mut VecDeque<T>,
        frame: impl Fn(&mut T) -> &mut Frame,
    ) -> Result<Option<Frame>, String> {
        self.next_recycling(recent, frame, VideoOutput::DependencyFrame, before_us)
    }

    fn next_recycling<T>(
        &mut self,
        recent: &mut VecDeque<T>,
        frame: impl Fn(&mut T) -> &mut Frame,
        kind: VideoOutput,
        before_us: i64,
    ) -> Result<Option<Frame>, String> {
        if self.seek_target.is_some() || recent.len() > MAX_RECENT {
            recent.clear();
        }
        if recent.is_empty() {
            return self.next_video(kind, before_us);
        }
        let count = recent.len();
        let mut frames = [ptr::null_mut(); MAX_RECENT];
        for (slot, frame) in frames.iter_mut().zip(recent.iter_mut().map(&frame)) {
            *slot = frame;
        }
        let mut output = Frame::default();
        // SAFETY: the exclusive frame borrows and the pointer table are
        // valid throughout this synchronous call. C releases and clears only
        // a contiguous prefix, including when decoding fails.
        let status = unsafe {
            vcat_recycling_video(
                self.input.raw,
                &mut output,
                frames.as_mut_ptr(),
                count,
                kind,
                before_us,
            )
        };
        while recent
            .front_mut()
            .is_some_and(|item| frame(item).owner.is_null())
        {
            recent.pop_front();
        }
        Ok((check(status, "Decode video")? > 0).then_some(output))
    }

    /// Advance one frame in the same order as `next_frame`, returning only its
    /// presentation time in microseconds. No pixel conversion or copy is made.
    pub fn next_timestamp(&mut self) -> Result<Option<i64>, String> {
        Ok(self
            .next_video(VideoOutput::TimestampOnly, 0)?
            .map(|frame| frame.pts_us))
    }

    /// Seek a CPU decoder to the first frame at or after `time_us`, falling
    /// back to the last frame at EOF. Returns width, height and tightly packed
    /// BGRA8, corrected for sample aspect ratio and bounded by 224 × 126.
    pub fn thumbnail(&mut self, time_us: i64) -> Result<(u32, u32, Vec<u8>), String> {
        if self.hardware() {
            return Err("Thumbnails require a CPU decoder".into());
        }
        let end = self.duration_us().map_or(i64::MAX, |d| d - 1);
        let target = time_us.clamp(0, end);
        self.seek(target)?;
        let mut frame = self
            .next_video(VideoOutput::ThumbnailStart, 0)?
            .ok_or("No video frames")?;
        check(
            unsafe { vcat_thumbnail(self.input.raw, &mut frame, target) },
            "Decode thumbnail",
        )?;
        let pixels = frame.bgra().ok_or("No thumbnail pixels")?;
        Ok((frame.width, frame.height, pixels.to_vec()))
    }

    fn next_video(&mut self, output: VideoOutput, before_us: i64) -> Result<Option<Frame>, String> {
        let target = self.seek_target.take().unwrap_or(0);
        let mut probe = target;
        let mut rewind = 125_000_i64;
        loop {
            let mut frame = Frame::default();
            let status = unsafe { vcat_video(self.input.raw, &mut frame, output, before_us) };
            let found = check(status, "Decode video")? > 0;
            if probe == 0 || (found && frame.pts_us <= target) {
                return Ok(found.then_some(frame));
            }
            // A DTS seek can land past the target, or on a frame with no
            // timestamp. Retry farther back until there is a reliable anchor.
            probe = (target - rewind).max(0);
            self.input.seek(probe)?;
            rewind = rewind.saturating_mul(2);
        }
    }

    /// Check the previous samples before retaining an adjacent keyframe
    /// or skipping distant non-reference pictures. Only a decoded key
    /// matching both the packet and requested PTS can be used directly.
    pub fn seek_checked(
        &mut self,
        start_us: i64,
        history: std::ops::RangeInclusive<i64>,
        cutoff_us: i64,
    ) -> Result<CheckedSeek, String> {
        let (keep_from_us, target_us) = history.into_inner();
        let nearby = keep_from_us..target_us.saturating_add(1);
        if let Some(key) = self.check_tail(target_us, nearby, None).map(SeekBoundary) {
            if self.keyframe_hint(target_us) != Some(target_us) {
                self.seek(start_us)?;
                return Ok(CheckedSeek::Start(Some(key)));
            }
            if self.seek(target_us).is_ok()
                && let Ok(Some(frame)) = self.next_frame()
                && frame.pts_us == target_us
                && key.matches(&frame)
            {
                return Ok(CheckedSeek::Exact(frame));
            }
            self.seek(start_us)?;
            return Ok(CheckedSeek::Start(None));
        }
        let prune = cutoff_us > 0
            && self
                .check_tail(start_us, 0..cutoff_us, Some(target_us))
                .is_some();
        self.seek(start_us)?;
        Ok(if prune {
            CheckedSeek::Prune
        } else {
            CheckedSeek::Start(None)
        })
    }

    // May move the demuxer. Always seek afterwards, even on failure.
    fn check_tail(
        &mut self,
        time_us: i64,
        window: std::ops::Range<i64>,
        guard: Option<i64>,
    ) -> Option<i64> {
        // SAFETY: this video decoder exclusively owns the open demuxer.
        let end = unsafe {
            vcat_check_tail(
                self.input.raw,
                time_us,
                window.start,
                window.end,
                guard.unwrap_or(0),
            )
        };
        (end >= 0).then_some(end)
    }

    /// Seek to a keyframe at or before the target. Decode forward for an exact position.
    pub fn seek(&mut self, time_us: i64) -> Result<(), String> {
        self.input.seek(time_us)?;
        self.seek_target = Some(time_us.max(0));
        Ok(())
    }

    pub fn duration_us(&self) -> Option<i64> {
        (self.input.duration_us > 0).then_some(self.input.duration_us)
    }

    /// Chapter starts on the video timeline (microseconds) and optional titles.
    /// Untitled chapters have an empty string. Reading metadata does not seek.
    pub fn chapters(&self) -> Vec<(i64, String)> {
        let mut chapters = Vec::new();
        let mut from = 0;
        loop {
            let mut start = 0;
            let mut title = ptr::null();
            from = unsafe { vcat_chapter(self.input.raw, from, &mut start, &mut title) };
            if from == 0 {
                break;
            }
            // The open format context owns the UTF-8 metadata.
            let title = unsafe { CStr::from_ptr(title) }.to_string_lossy();
            chapters.push((start.max(0), title.trim().replace(char::is_control, " ")));
        }
        chapters.sort_by_key(|&(start, _)| start);
        chapters
    }

    /// Whether the open file has an audio stream with an available decoder.
    pub fn has_audio(&self) -> bool {
        unsafe { vcat_has_audio(self.input.raw) != 0 }
    }

    /// Available tracks in stream order. The first label corresponds to track 1.
    pub fn audio_tracks(&self) -> Vec<String> {
        let mut labels = Vec::new();
        let mut from = 0;
        loop {
            let mut language = ptr::null();
            let mut title = ptr::null();
            let mut codec = ptr::null();
            from = unsafe {
                vcat_audio_info(self.input.raw, from, &mut language, &mut title, &mut codec)
            };
            if from == 0 {
                return labels;
            }
            // The open format context owns the metadata and codec strings.
            let fields =
                [language, title, codec].map(|s| unsafe { CStr::from_ptr(s) }.to_string_lossy());
            let label = fields
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty() && *s != "und")
                .collect::<Vec<_>>()
                .join(" · ");
            labels.push(label.replace(char::is_control, " "));
        }
    }

    /// Nominal rate for timing estimates. Frame identity comes from decode order and PTS.
    pub fn fps(&self) -> f64 {
        self.input.fps
    }

    /// Before the first frame, reports whether a hardware device was configured.
    /// After that, reports the actual most recent frame format.
    pub fn hardware(&self) -> bool {
        unsafe { vcat_hardware(self.input.raw) != 0 }
    }

    /// Whether a dependency scan can skip non-reference pictures.
    pub fn can_prune(&self) -> bool {
        // SAFETY: this only reads the live decoder and stream.
        unsafe { vcat_can_prune(self.input.raw) != 0 }
    }

    /// Earlier outputs that can be borrowed from a fixed decoder pool in
    /// addition to one candidate. Never requests extra hardware allocations.
    pub fn rewind_slots(&self) -> usize {
        unsafe { vcat_rewind_slots(self.input.raw, 1) as usize }
    }

    /// Approximate start of the dependency chain in video-relative microseconds.
    /// Only consult the container index. Zero is the start of the video.
    pub fn keyframe_hint(&self, time_us: i64) -> Option<i64> {
        let time = unsafe { vcat_keyframe_before(self.input.raw, time_us) };
        (time >= 0).then_some(time)
    }

    /// Expected preceding tick for validating a rounded Matroska interval.
    /// Do not use this prediction for frame selection or numbering.
    pub fn previous_tick(&self, us: i64, duration_us: i64) -> Option<i64> {
        // SAFETY: the input and its stream are borrowed for this call.
        let t = unsafe { vcat_previous_tick(self.input.raw, us, duration_us) };
        (t >= 0).then_some(t)
    }

    /// Whether another speculative decode first needs a free output slice.
    pub fn dependency_pool_full(&self) -> bool {
        unsafe { vcat_dependency_pool_full(self.input.raw) != 0 }
    }

    /// Conservative limit outside a restartable dependency scan.
    pub fn step_slots(&self) -> usize {
        unsafe { vcat_rewind_slots(self.input.raw, 0) as usize }
    }
}

/// The permitted shortcut after a timestamp or saved-position seek.
pub enum CheckedSeek {
    Exact(Frame),
    Start(Option<SeekBoundary>),
    Prune,
}

/// Candidate from the demuxer, in the stream's own time base.
pub struct SeekBoundary(i64);

impl SeekBoundary {
    /// Confirm the first decoded picture has exactly the checked PTS.
    pub fn matches(&self, frame: &Frame) -> bool {
        // SAFETY: the frame keeps its FFmpeg owner alive for this call.
        unsafe { vcat_matches_boundary(frame, self.0) != 0 }
    }
}

/// Owns one FFmpeg frame. Copy D3D11 textures before caching to avoid
/// exhausting decoder slices. VideoToolbox buffers may be retained directly.
#[repr(C)]
#[derive(Default)]
pub struct Frame {
    owner: *mut c_void,
    texture: *mut c_void,
    bytes: *const u8,
    len: usize,
    index: u32,
    pub width: u32,
    pub height: u32,
    pruned: c_int,
    pub pts_us: i64,
    pub duration_us: i64,
    /// FFmpeg AVColorSpace and AVColorRange for the original video.
    pub color_space: i32,
    pub color_range: i32,
    /// Sample aspect ratio, or a zero numerator when unspecified.
    pub sar_num: i32,
    pub sar_den: i32,
    /// FFmpeg AVColorTransferCharacteristic and AVColorPrimaries.
    pub color_trc: i32,
    pub color_primaries: i32,
    /// MaxCLL or mastering display peak, in cd/m². Zero means unspecified.
    pub peak_nits: f32,
    rgb10: c_int,
}

impl Frame {
    /// An intact progressive hardware keyframe with an original presentation time.
    pub fn is_clean_keyframe(&self) -> bool {
        // SAFETY: self keeps the FFmpeg owner alive for this call.
        unsafe { vcat_clean_keyframe(self) != 0 }
    }

    /// Non-reference pictures were eligible for discard before the guard.
    pub fn pruned_prefix(&self) -> bool {
        self.pruned != 0
    }

    /// Whether the frame refers to a platform video surface instead of CPU pixels.
    #[inline]
    pub fn has_surface(&self) -> bool {
        !self.texture.is_null()
    }

    /// Borrow the ID3D11Texture2D and array slice until this frame is dropped.
    #[cfg(windows)]
    pub fn d3d11(&self) -> Option<(*mut c_void, u32)> {
        self.has_surface().then_some((self.texture, self.index))
    }

    /// Borrow the CVPixelBufferRef until this frame is dropped. Retain the
    /// buffer separately before using it asynchronously or in the cache.
    #[cfg(target_os = "macos")]
    pub fn videotoolbox(&self) -> Option<*mut c_void> {
        self.has_surface().then_some(self.texture)
    }

    /// Tightly packed BGRA8, top row first. A fallback for HDR sources whose
    /// pixel format cannot be converted to RGB10 by this libswscale build.
    pub fn bgra(&self) -> Option<&[u8]> {
        self.pixels(false)
    }

    /// CPU HDR frames in little-endian X2BGR10, with R in bits 0..9. The
    /// transfer curve is still PQ or HLG. Hardware surfaces stay on the GPU.
    pub fn rgb10(&self) -> Option<&[u8]> {
        self.pixels(true)
    }

    fn pixels(&self, rgb10: bool) -> Option<&[u8]> {
        // The private byte count is independent of the public dimensions.
        (!self.bytes.is_null() && (self.rgb10 != 0) == rgb10)
            .then(|| unsafe { slice::from_raw_parts(self.bytes, self.len) })
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        if !self.owner.is_null() {
            unsafe { av_frame_free(&mut self.owner) };
        }
    }
}

mod tempo;
pub use tempo::AudioStream;

pub struct AudioDecoder {
    mask: u32,
    input: Input,
    // Wide arithmetic keeps i64 PTS × sample rate in range.
    rate: i128,
    trim_before: i128,
    next_sample: Option<i128>,
}

pub struct AudioFrame {
    pub pts_us: i64,
    /// Interleaved samples in ascending speaker-mask order at the requested rate.
    pub samples: Vec<f32>,
}

impl AudioDecoder {
    pub fn open(path: &Path, sample_rate: u32) -> Result<Self, String> {
        Self::open_track(path, sample_rate, None)
    }

    /// Select one available audio track by one-based number or use FFmpeg's default.
    pub fn open_track(path: &Path, sample_rate: u32, track: Option<usize>) -> Result<Self, String> {
        Self::open_mask(path, sample_rate, track, 3, &BTreeMap::new())
    }

    fn open_mask(
        path: &Path,
        sample_rate: u32,
        track: Option<usize>,
        mask: u32,
        rules: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        if mask == 0 || mask > 0x3ffff || mask.count_ones() > 8 {
            return Err("Expected one to eight standard speaker positions".into());
        }
        let track = match track {
            None => 0,
            Some(0) => return Err("Audio tracks start at 1".into()),
            Some(n) => c_int::try_from(n).map_err(|_| "Invalid audio track")?,
        };
        let rate = c_int::try_from(sample_rate)
            .ok()
            .filter(|&r| r > 0)
            .ok_or("Invalid output sample rate")?;
        let input = unsafe {
            Source::probe(path)?.start(ptr::null_mut(), rate, track, DecoderMode::Normal, rules, 0)
        }?;
        Ok(Self {
            input,
            mask,
            rate: i128::from(sample_rate),
            trim_before: 0,
            next_sample: None,
        })
    }

    /// The one-based track selected at open, including automatic selection.
    pub fn track(&self) -> usize {
        self.input.track as usize
    }

    /// Decode a short preroll for the codec and resampler. The first output
    /// sample is at or after the requested position on the video timeline.
    pub fn seek(&mut self, time_us: i64) -> Result<(), String> {
        let target = time_us.max(0);
        self.input.seek(target - 100_000)?;
        self.trim_before = (i128::from(target) * self.rate + 999_999) / 1_000_000;
        self.next_sample = None;
        Ok(())
    }

    pub fn next_frame(&mut self) -> Result<Option<AudioFrame>, String> {
        loop {
            let mut pts_us = 0;
            let mut samples = ptr::null();
            let count = unsafe { vcat_audio(self.input.raw, self.mask, &mut pts_us, &mut samples) };
            let count = check(count, "Decode audio")? as usize;
            if count == 0 {
                return Ok(None);
            }

            // Millisecond container timestamps (e.g. Matroska) otherwise
            // cause audible gaps or overlaps between consecutive packets.
            let timestamp = (i128::from(pts_us) * self.rate + 500_000).div_euclid(1_000_000);
            let start = self
                .next_sample
                .filter(|&next| (timestamp - next).abs() * 1000 <= self.rate)
                .unwrap_or(timestamp);
            let end = start + count as i128;
            self.next_sample = Some(end);
            if end <= self.trim_before {
                continue;
            }
            let first = start.max(self.trim_before);
            let skip = (first - start) as usize;
            // Round up so floor(pts_us * rate / 1e6) recovers the exact sample.
            let pts_us = i64::try_from((first * 1_000_000 + self.rate - 1) / self.rate)
                .map_err(|_| "Audio timestamp out of range")?;
            let channels = self.mask.count_ones() as usize;
            // The C context owns this packed f32 buffer and verifies its mask.
            let data = unsafe { slice::from_raw_parts(samples, count * channels) };
            return Ok(Some(AudioFrame {
                pts_us,
                samples: data[skip * channels..].to_vec(),
            }));
        }
    }
}
