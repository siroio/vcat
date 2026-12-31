use super::{Answer, Player};
use crate::{
    frame_index::{FrameIndex, Target},
    video::Movie,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use vcat_controls::{Command, Dock, LoopAction, Marker, Review};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub a: Option<i64>,
    pub b: Option<i64>,
    pub active: bool,
}
impl Span {
    pub fn range(self) -> Option<(i64, i64)> {
        self.active.then_some((self.a?, self.b?))
    }
    fn edit(self, action: LoopAction, now: i64, duration: Option<i64>) -> Result<Self, String> {
        use LoopAction::*;
        let mut new = self;
        match action {
            A => {
                new.a = Some(now);
                if new.b.is_some_and(|end| end <= now) {
                    new.b = None;
                    new.active = false;
                }
            }
            B => {
                new.a.get_or_insert(0);
                new.b = Some(now);
                new.active = true;
            }
            Range(a, b) => {
                new = Self {
                    a: Some(a),
                    b: Some(b),
                    active: true,
                }
            }
            Clear => new = Self::default(),
            Off => new.active = false,
            On => new.active = true,
            Toggle => new.active = !new.active,
        }
        if new.active && (new.a.is_none() || new.b.is_none()) {
            return Err("先に A と B を設定してください".into());
        }
        if let (Some(a), Some(b)) = (new.a, new.b) {
            if a < 0 || b <= a {
                return Err("B は A より後に設定してください".into());
            }
            if duration.is_some_and(|end| b > end) {
                return Err("B が動画の終端を超えています".into());
            }
        }
        Ok(new)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reference {
    pub occurrence: usize,
    pub us: i64,
    pub number: Option<u64>,
    pub bytes: usize,
    pub split: u8,
    pub visible: bool,
    pub difference_gain: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewInfo {
    pub reference: Option<Reference>,
    pub span: Span,
    pub markers: Arc<[Marker]>,
    pub chapters: Arc<[(i64, String)]>,
    pub zoom: u16,
    pub x: i16,
    pub y: i16,
}
impl Default for ReviewInfo {
    fn default() -> Self {
        Self {
            span: Span::default(),
            reference: None,
            markers: Arc::default(),
            chapters: Arc::default(),
            zoom: 100,
            x: 0,
            y: 0,
        }
    }
}

#[derive(Default)]
pub(super) struct ReviewState {
    pub info: Arc<ReviewInfo>,
    pub map: FrameIndex,
    pub pending: Option<u64>,
    chapters_loaded: bool,
    markers_loaded: bool,
}

fn frame_stamp(movie: &Movie, map: &FrameIndex, n: u64) -> Option<(i64, usize)> {
    if let Some(stamp) = map.time(n) {
        return Some(stamp);
    }
    let us = movie.known_time(n)?;
    // Equal timestamps are contiguous in display order.
    let mut start = 1;
    let mut end = n;
    while start < end {
        let mid = start + (end - start) / 2;
        if movie.known_time(mid)? < us {
            start = mid + 1
        } else {
            end = mid
        }
    }
    Some((us, (n - start) as usize))
}

fn output_names(path: &Path, us: i64, k: usize) -> Result<impl Iterator<Item = PathBuf>, String> {
    let stem = path
        .file_stem()
        .ok_or("video has no file name")?
        .to_string_lossy();
    let dir = path.with_file_name("vcat-frames");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let t = us.max(0);
    let base = format!(
        "{stem}_{:02}-{:02}-{:02}.{:06}_{}",
        t / 3_600_000_000,
        t / 60_000_000 % 60,
        t / 1_000_000 % 60,
        t % 1_000_000,
        k + 1
    );
    Ok((0..10000).map(move |i| {
        if i == 0 {
            dir.join(format!("{base}.png"))
        } else {
            dir.join(format!("{base}-{i}.png"))
        }
    }))
}

impl Player {
    pub(super) fn note(&mut self, msg: impl Into<Arc<str>>) {
        self.notice = (self.notice.0.wrapping_add(1), msg.into());
    }
    pub(super) fn review_details(&mut self) -> Result<(), String> {
        self.load_chapters()?;
        self.load_markers()
    }
    pub(super) fn load_chapters(&mut self) -> Result<(), String> {
        if self.review.chapters_loaded {
            return Ok(());
        }
        let movie = self.movie.as_ref().ok_or("open a video first")?;
        Arc::make_mut(&mut self.review.info).chapters = movie.decoder.chapters().into();
        self.review.chapters_loaded = true;
        Ok(())
    }
    pub(super) fn load_markers(&mut self) -> Result<(), String> {
        if self.review.markers_loaded {
            return Ok(());
        }
        self.movie.as_ref().ok_or("open a video first")?;
        let file = self.playlist.as_ref().unwrap().current();
        Arc::make_mut(&mut self.review.info).markers = Marker::load(file)?.into();
        self.review.markers_loaded = true;
        Ok(())
    }
    pub(super) fn cancel_jump(&mut self) {
        if self.review.pending.take().is_some() {
            self.review.map.cancel();
        }
    }
    // Ordinary viewing does not need a second decoder for a time seek.
    // Reuse known timestamps, but scan only when a frame number is requested.
    pub(super) fn resolve_visible_frame(&mut self) -> Result<(), String> {
        if self.frame_numbers || self.dock == Dock::Review {
            return self.identify_after_seek();
        }
        if self.review.pending.is_none() && self.review.map.target.is_some() {
            self.review.map.cancel();
        }
        if let Some(m) = self.movie.as_mut()
            && let Some(s) = m.current()
            && s.number.is_none()
            && let Some(n) = self.review.map.number(s.us, s.occurrence())
        {
            m.identify_current(n);
        }
        Ok(())
    }

    pub(super) fn identify_after_seek(&mut self) -> Result<(), String> {
        if self.review.pending.is_some() {
            return Ok(());
        }
        let Some(m) = self.movie.as_mut() else {
            return Ok(());
        };
        let Some(sample) = m.current() else {
            return Ok(());
        };
        if sample.number.is_some() {
            return Ok(());
        }
        if let Some(n) = self.review.map.number(sample.us, sample.occurrence()) {
            m.identify_current(n);
        } else {
            let path = self.playlist.as_ref().unwrap().current();
            self.review.map.request(
                path,
                Target::Time(sample.us, sample.occurrence()),
                self.config.resume,
            )?;
            self.last_error.clear();
        }
        Ok(())
    }
    fn jump_to(&mut self, us: i64, occurrence: usize, number: Option<u64>) -> Result<(), String> {
        let movie = self.movie.as_mut().ok_or("open a video first")?;
        let display = self.display.as_mut().ok_or("no display")?;
        // The shorter GPU scan can now fill the history before the idle
        // CPU index decoder would time out. Keep its timestamps only.
        if number.is_some() && movie.long_prunable_seek(us) {
            self.review.map.release_idle();
        }
        movie.seek_with_index(us, occurrence, number, Some(&self.review.map), display)?;
        self.resolve_visible_frame()?;
        self.notify("seek");
        Ok(())
    }
    fn frame_seek(&mut self, n: u64) -> Answer {
        self.cancel_jump();
        let movie = self.movie.as_mut().ok_or("open a video first")?;
        let playing = movie.playing();
        self.recovery.cancel_resume();
        movie.pause();
        if playing {
            self.notify("pause");
        }
        let movie = self.movie.as_ref().unwrap();
        if let Some((us, k)) = frame_stamp(movie, &self.review.map, n) {
            self.jump_to(us, k, Some(n))?;
            return Ok(String::new());
        }
        self.review.map.request(
            self.playlist.as_ref().unwrap().current(),
            Target::Number(n),
            self.config.resume,
        )?;
        self.review.pending = Some(n);
        Ok("indexing".into())
    }
    pub(super) fn poll_index(&mut self) {
        let result = self.review.map.poll();
        if matches!(result, Ok(false)) {
            return;
        }
        if let Err(e) = result {
            self.review.pending = None;
            self.last_error = e;
        } else if let Some(n) = self.review.pending {
            if let Some((us, k)) = self.review.map.time(n) {
                self.review.pending = None;
                if let Err(err) = self.jump_to(us, k, Some(n)) {
                    self.last_error = err
                }
                self.poll_subtitles();
            } else if self.review.map.target.is_none() {
                self.review.pending = None;
                self.last_error = "コマ番号が動画の終端を超えています".into();
            }
        } else if let Some(m) = self.movie.as_mut()
            && let Some(sample) = m.current()
            && sample.number.is_none()
        {
            if let Some(n) = self.review.map.number(sample.us, sample.occurrence()) {
                m.identify_current(n);
            } else if self.review.map.target.is_none()
                && let Err(e) = self.identify_after_seek()
            {
                self.last_error = e;
            }
        }
        self.update();
    }

    fn set_view(&mut self, zoom: u16, x: i16, y: i16) -> Result<(), String> {
        let (x, y) = if zoom == 100 { (0, 0) } else { (x, y) };
        self.display.as_mut().ok_or("no display")?.set_view(
            zoom as f32 / 100.,
            x as f32 / 100.,
            y as f32 / 100.,
        )?;
        let info = Arc::make_mut(&mut self.review.info);
        (info.zoom, info.x, info.y) = (zoom, x, y);
        Ok(())
    }
    pub(super) fn refresh_reference(&mut self) {
        let Some(movie) = &mut self.movie else { return };
        if let Some(e) = movie.comparison_error.take() {
            Arc::make_mut(&mut self.review.info).reference = None;
            self.note(format!("比較を解除しました。{e}"));
            self.refresh_memory();
            return;
        }
        let Some(other) = &movie.companion else {
            return;
        };
        let sample = other.current();
        if let Some(pin) = self.review.info.reference {
            let updated = Reference {
                occurrence: sample.occurrence(),
                us: sample.us,
                number: sample.number,
                bytes: sample.image.bytes(),
                ..pin
            };
            if updated != pin {
                Arc::make_mut(&mut self.review.info).reference = Some(updated);
                if updated.bytes != pin.bytes {
                    self.refresh_memory();
                }
            }
        }
    }
    pub(super) fn clear_reference(&mut self) -> Result<(), String> {
        if let Some(movie) = &mut self.movie {
            movie.companion = None;
        }
        if self.review.info.reference.is_some() {
            self.display
                .as_mut()
                .ok_or("no display")?
                .clear_reference()?;
            Arc::make_mut(&mut self.review.info).reference = None;
        }
        Ok(())
    }
    fn change_markers(
        &mut self,
        edit: impl FnOnce(&mut Vec<Marker>) -> bool,
    ) -> Result<(), String> {
        let file = self.playlist.as_ref().unwrap().current();
        let list = Marker::update(file, edit)?;
        Arc::make_mut(&mut self.review.info).markers = list.into();
        self.notify("markers");
        Ok(())
    }

    pub(super) fn review_command(&mut self, action: Review) -> Answer {
        #[cfg(windows)]
        const COMPARISON_UNAVAILABLE: &str = "比較には映像設定で HDR10 出力をオフにしてください";
        #[cfg(target_os = "macos")]
        const COMPARISON_UNAVAILABLE: &str = "比較には映像設定で EDR 出力をオフにしてください";
        use Review::*;
        match action {
            Panel(mode) => {
                self.dock = mode;
                if let Some(movie) = &mut self.movie {
                    movie.review_mode = mode == Dock::Review;
                }
                self.resolve_visible_frame()?;
                if mode == Dock::Review && self.movie.is_some() {
                    self.review_details()?;
                }
                return Ok(String::new());
            }
            Select(_) | Move(_, _) | Remove(_) | Reverse | Sort => {
                self.complete_scan(true);
                if matches!(action, Select(_)) {
                    self.checkpoint();
                }
                let queue = self.playlist.as_mut().ok_or("no playlist")?;
                match action {
                    Select(n) => {
                        if n != queue.index() + 1 || self.movie.is_none() {
                            queue.select(n)?;
                            self.load_current(false)?;
                        }
                    }
                    Move(a, b) => queue.move_entry(a, b)?,
                    Remove(n) => queue.remove_entry(n)?,
                    Reverse => queue.reverse(),
                    Sort => queue.sort(),
                    _ => unreachable!(),
                }
                return Ok(String::new());
            }
            FrameSeek(n) => return self.frame_seek(n),
            SaveFrame(_) | CopyFrame | Mark(_) | Pin | Loop(LoopAction::A | LoopAction::B)
                if self.review.pending.is_some() =>
            {
                return Err("コマ番号を照合中です。移動完了後に実行してください".into());
            }
            Mark(_) | GoMark(_) | DeleteMark(_) | NextMark | PrevMark => self.load_markers()?,
            Chapter(_) | NextChapter | PrevChapter => self.load_chapters()?,
            _ => {}
        }
        let movie = self.movie.as_ref().ok_or("open a video first")?;
        let current = movie.current().ok_or("no current frame")?;
        let (time, occurrence) = (current.us, current.occurrence());
        let info = &self.review.info;
        match action {
            CompareFile(path) => {
                let display = self.display.as_mut().ok_or("no display")?;
                if display.native_hdr_active() {
                    return Err(COMPARISON_UNAVAILABLE.into());
                }
                if self.config.frame_limit_mib == 0 {
                    return Err("比較には 1 コマ以上の履歴容量が必要です".into());
                }
                let path = std::path::absolute(path).map_err(|e| e.to_string())?;
                let movie = self.movie.as_mut().unwrap();
                movie.compare_file(&path, &self.config, display)?;
                let b = movie.companion.as_ref().unwrap().current();
                Arc::make_mut(&mut self.review.info).reference = Some(Reference {
                    occurrence: b.occurrence(),
                    us: b.us,
                    number: b.number,
                    bytes: b.image.bytes(),
                    split: 50,
                    visible: true,
                    difference_gain: None,
                });
                self.refresh_memory();
                self.notify("compare");
            }
            CompareOffset(n) => {
                let display = self.display.as_mut().ok_or("no display")?;
                self.movie.as_mut().unwrap().compare_offset(n, display)?;
                self.refresh_reference();
                self.notify("compare");
            }
            Pin => {
                let display = self.display.as_mut().ok_or("no display")?;
                if display.native_hdr_active() {
                    return Err(COMPARISON_UNAVAILABLE.into());
                }
                if current.image.bytes() > self.config.frame_limit_mib.saturating_mul(1024 * 1024) {
                    return Err("比較には 1 コマ以上の履歴容量が必要です".into());
                }
                let reference = Reference {
                    occurrence,
                    us: time,
                    number: current.number,
                    bytes: display.pin_reference()?,
                    split: 50,
                    visible: true,
                    difference_gain: None,
                };
                self.movie.as_mut().unwrap().companion = None;
                Arc::make_mut(&mut self.review.info).reference = Some(reference);
                self.refresh_memory();
                self.notify("compare");
                self.note("左に基準コマを固定しました");
            }
            Compare(_) | Difference(_) | HideComparison | ToggleComparison => {
                let mut reference = info
                    .reference
                    .ok_or("基準コマを固定するか、比較用の動画を開いてください")?;
                match action {
                    Difference(gain) => {
                        reference.difference_gain = Some(gain);
                        reference.visible = true;
                    }
                    Compare(split) => {
                        reference.difference_gain = None;
                        reference.split = split;
                        reference.visible = true;
                    }
                    HideComparison => reference.visible = false,
                    _ => reference.visible = !reference.visible,
                }
                let display = self.display.as_mut().ok_or("no display")?;
                if reference.visible && display.native_hdr_active() {
                    return Err(COMPARISON_UNAVAILABLE.into());
                }
                let movie = self.movie.as_mut().unwrap();
                movie.comparison_visible(reference.visible, display)?;
                display.comparison_mode(
                    reference.visible.then_some(reference.split as f32 / 100.),
                    reference.difference_gain,
                )?;
                Arc::make_mut(&mut self.review.info).reference = Some(reference);
                self.notify("compare");
            }
            ClearReference => {
                self.clear_reference()?;
                self.refresh_memory();
                self.notify("compare");
            }
            Loop(change) => {
                let span = info.span.edit(change, time, movie.decoder.duration_us())?;
                Arc::make_mut(&mut self.review.info).span = span;
                if let Some((a, b)) = span.range()
                    && movie.playing()
                    && (time < a || time >= b)
                {
                    self.execute(Command::Seek(a))?;
                }
                self.note(match change {
                    LoopAction::A => "A を設定しました",
                    LoopAction::Clear => "区間を解除しました",
                    _ if span.active => "A–B リピート オン",
                    _ => "A–B リピート オフ",
                });
            }
            Mark(label) => {
                self.change_markers(|markers| {
                    match markers
                        .binary_search_by_key(&(time, occurrence), |m| (m.time, m.occurrence))
                    {
                        Ok(i) if !label.is_empty() && markers[i].label != label => {
                            markers[i].label = label
                        }
                        Ok(_) => return false,
                        Err(i) => markers.insert(
                            i,
                            Marker {
                                time,
                                occurrence,
                                label,
                            },
                        ),
                    }
                    true
                })?;
                self.note("マーカーを保存しました");
            }
            DeleteMark(n) => {
                // An insertion in another player can shift this index. Delete
                // only the picture the user picked in the displayed list.
                let selected = n
                    .checked_sub(1)
                    .and_then(|i| info.markers.get(i))
                    .ok_or("marker out of range")?;
                let target = (selected.time, selected.occurrence);
                self.change_markers(|markers| {
                    let Ok(i) = markers.binary_search_by_key(&target, |m| (m.time, m.occurrence))
                    else {
                        return false;
                    };
                    markers.remove(i);
                    true
                })?;
                self.note("マーカーを削除しました");
            }
            GoMark(_) | NextMark | PrevMark => {
                let points = &info.markers;
                let target = (time, occurrence);
                let mark = match action {
                    GoMark(n) => points.get(n.saturating_sub(1)),
                    NextMark => points.iter().find(|p| (p.time, p.occurrence) > target),
                    _ => points
                        .iter()
                        .rev()
                        .find(|p| (p.time, p.occurrence) < target),
                }
                .ok_or("指定方向にマーカーがありません")?;
                let (us, k) = (mark.time, mark.occurrence);
                self.cancel_jump();
                self.jump_to(us, k, self.review.map.number(us, k))?;
            }
            Chapter(_) | NextChapter | PrevChapter => {
                let chapters = &info.chapters;
                let &(us, _) = match action {
                    Chapter(n) => chapters.get(n.saturating_sub(1)),
                    NextChapter => chapters.iter().find(|(us, _)| *us > time),
                    _ => chapters.iter().rev().find(|(us, _)| *us < time),
                }
                .ok_or("指定方向にチャプターがありません")?;
                return self.execute(Command::Seek(us));
            }
            SaveFrame(output) => {
                let display = self.display.as_ref().ok_or("no display")?;
                let path = if let Some(path) = output {
                    if !path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("png"))
                    {
                        return Err("snapshot requires a .png path".into());
                    }
                    display.save_png(&path)?;
                    path
                } else {
                    let file = self.playlist.as_ref().unwrap().current();
                    display.save_png_first_available(output_names(file, time, occurrence)?)?
                };
                self.note(format!(
                    "PNG 保存   {}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ));
                return Ok(path.to_string_lossy().into_owned());
            }
            CopyFrame => {
                self.display.as_ref().ok_or("no display")?.copy_frame()?;
                self.note("フレームをコピーしました");
            }
            Zoom(z) => self.set_view(z, info.x, info.y)?,
            ZoomIn => self.set_view((info.zoom + 25).min(800), info.x, info.y)?,
            ZoomOut => self.set_view(info.zoom.saturating_sub(25).max(100), info.x, info.y)?,
            Pan(x, y) => self.set_view(info.zoom, x, y)?,
            _ => unreachable!(),
        }
        Ok(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn regions_have_exclusive_end_and_survive_temporarily_disabling() {
        use LoopAction::*;
        let a = Span::default().edit(A, 20, None).unwrap();
        assert!(a.edit(B, 20, None).is_err());
        let ab = a.edit(B, 21, None).unwrap();
        assert_eq!(ab.range(), Some((20, 21)));
        let off = ab.edit(Toggle, 100, None).unwrap();
        assert_eq!(off.range(), None);
        assert_eq!(off.edit(On, 100, None).unwrap(), ab);
        assert_eq!(ab.edit(A, 23, None).unwrap().b, None);
        assert_eq!(ab.edit(Clear, 20, None).unwrap(), Span::default());
        assert!(ab.edit(Range(30, 45), 0, Some(44)).is_err());
        assert!(a.edit(On, 0, None).is_err());
    }
}
