use super::*;
#[path = "../../../../tests/support/subtitles.rs"]
mod fixtures;
use fixtures::{ASS, pgs};
use std::{fs, process::Command};

fn ffmpeg(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn mux(path: &Path, sidecar: &Path, codec: &str) {
    let mut cmd = Command::new(env!("VCAT_TEST_FFMPEG"));
    cmd.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=size=320x180:rate=2:duration=4",
    ]);
    if codec == "dvdsub" {
        cmd.arg("-fix_sub_duration");
    }
    ffmpeg(
        cmd.args(["-copyts", "-i"])
            .arg(sidecar)
            .args([
                "-c:v",
                "mpeg4",
                "-g",
                "2",
                "-c:s",
                codec,
                "-output_ts_offset",
                "5",
            ])
            .arg(path),
    );
}

// The square's nominal alpha is 127. libass can spread one alpha unit
// onto neighbouring pixels, so test its exact footprint at half coverage.
fn assert_red_square(image: &Image, left: u32) {
    let (width, height) = image.size;
    assert!((50..=52).contains(&width) && (50..=52).contains(&height));
    let mut covered = 0;
    for (i, &[b, g, r, a]) in image.pixels.as_chunks::<4>().0.iter().enumerate() {
        if a < 64 {
            continue;
        }
        let x = image.origin.0 + i as u32 % width;
        let y = image.origin.1 + i as u32 / width;
        assert!(
            (left..left + 50).contains(&x) && (10..60).contains(&y),
            "({x}, {y})"
        );
        assert!(r >= a - 2 && g < 10 && b < 10);
        if x == left + 25 && y == 35 {
            assert!((125..=128).contains(&a));
        }
        covered += 1;
    }
    assert_eq!(covered, 50 * 50);
}

#[test]
fn ass_styles_motion_japanese_and_reverse_seek() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("vcat ASS-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("外付け.ass");
    fs::write(&path, ASS).unwrap();
    let video = dir.join("内蔵.mkv");
    mux(&video, &path, "copy");
    let embedded = Input::embedded(&video)?;
    let track = &embedded.tracks()[0];
    assert_eq!(track.kind, Kind::Ass);
    for mut reader in [Input::sidecar(&path)?, embedded.select(track.stream)?] {
        let header = reader.ass_header()?.unwrap();
        let mut cues = Vec::new();
        while let Some(event) = reader.read()? {
            if let Event::Cue(cue) = event {
                cues.push(cue);
            }
        }
        assert_eq!(cues.len(), 2);
        assert!(cues[0].animated() && !cues[1].animated());
        assert_eq!(cues[0].text, "");
        assert_eq!(cues[1].text, "漢字");
        let canvas = (320, 180);
        let mut renderer = AssRenderer::new(Arc::new(header.script(&cues)?), canvas)?;
        assert!(renderer.render(249_999)?.is_none());
        let start = renderer.render(250_000)?.unwrap();
        assert_red_square(&start, 10);
        let middle = renderer.render(750_000)?.unwrap();
        assert_red_square(&middle, 60);
        let kanji = renderer.render(1_250_000)?.unwrap();
        assert!((60..80).contains(&kanji.origin.0) && kanji.size.0 > 35);
        assert!(
            kanji
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[1] > 200 && p[2] < 40)
        );
        assert!(renderer.render(2_250_000)?.is_none());
        assert_eq!(renderer.render(250_000)?.unwrap().pixels, start.pixels);
        renderer.update(Arc::new(header.script(&cues[1..])?), canvas)?;
        assert!(renderer.render(250_000)?.is_none());
        assert_eq!(renderer.render(1_250_000)?.unwrap().pixels, kanji.pixels);
        // Container timestamps can fall between ASS centiseconds. A rounded
        // overlap must not leave both cues visible for the next static hold.
        cues[0].end_us = 1_253_000;
        cues[1].start_us = 1_253_000;
        renderer.update(Arc::new(header.script(&cues)?), canvas)?;
        let edge = renderer.render(1_252_999)?.unwrap();
        assert_red_square(&edge, 109);
        assert!(edge.pixels.as_chunks::<4>().0.iter().all(|p| p[1] < 10));
        assert_eq!(renderer.render(1_253_000)?.unwrap().pixels, kanji.pixels);
        assert_eq!(renderer.render(1_252_999)?.unwrap().pixels, edge.pixels);
    }
    fs::remove_dir_all(dir).unwrap();
    Ok(())
}

#[test]
fn inline_ass_fonts_do_not_swallow_events() -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("vcat-fonts-{}.ass", std::process::id()));
    // A bad font attachment should not hide a vector drawing in [Events].
    let fonts = "[Fonts]\nfontname: broken.ttf\n!!!!\n";
    for text in [
        format!("{ASS}{fonts}"),
        ASS.replace("[Events]", &format!("{fonts}[Events]")),
    ] {
        fs::write(&path, text).unwrap();
        let mut reader = Input::sidecar(&path)?;
        let header = reader.ass_header()?.unwrap();
        let Some(Event::Cue(cue)) = reader.read()? else {
            panic!("missing drawing");
        };
        let script = Arc::new(header.script(&[cue])?);
        let mut renderer = AssRenderer::new(script, (320, 180))?;
        assert_red_square(&renderer.render(250_000)?.unwrap(), 10);
    }
    fs::remove_file(path).unwrap();
    Ok(())
}

#[test]
fn legacy_ssa_preserves_v4_styles() -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("vcat 旧字幕-{}.ssa", std::process::id()));
    fs::write(&path, r#"[Script Info]
ScriptType: v4.00
PlayResX: 320
PlayResY: 180
[V4 Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, TertiaryColour, BackColour, Bold, Italic, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, AlphaLevel, Encoding
Style: Default,Yu Gothic UI,30,255,65280,0,0,0,0,1,0,0,5,0,0,0,0,1
[Events]
Format: Marked, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: Marked=0,0:00:00.00,0:00:01.00,Default,,0,0,0,,{\pos(65,10)}漢字
"#).unwrap();
    let mut reader = Input::sidecar(&path)?;
    let header = reader.ass_header()?.unwrap();
    let Some(Event::Cue(cue)) = reader.read()? else {
        panic!()
    };
    let mut renderer = AssRenderer::new(Arc::new(header.script(&[cue])?), (320, 180))?;
    let image = renderer.render(500_000)?.unwrap();
    assert!((60..80).contains(&image.origin.0));
    assert!(
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[2] > 200 && p[1] < 40)
    );
    drop(reader);
    fs::remove_file(path).unwrap();
    Ok(())
}

#[test]
fn pgs_display_uses_the_composition_time_not_the_last_packet() -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("vcat 組み立て-{}.sup", std::process::id()));
    let mut data = pgs(0);
    let mut rest = data.as_mut_slice();
    while !rest.is_empty() {
        let len = u16::from_be_bytes([rest[11], rest[12]]) as usize;
        if rest[10] == 0x80 {
            let timestamp = u32::from_be_bytes(rest[2..6].try_into().unwrap());
            rest[2..6].copy_from_slice(&(timestamp + 900).to_be_bytes());
        }
        rest = &mut rest[13 + len..];
    }
    fs::write(&path, data).unwrap();
    let mut reader = Input::sidecar(&path)?;
    for us in [250_000, 1_750_000] {
        let Some(Event::Bitmap(set)) = reader.read()? else {
            panic!()
        };
        assert_eq!(set.start_us, us);
    }
    drop(reader);
    fs::remove_file(path).unwrap();
    Ok(())
}

#[test]
fn pgs_and_dvd_embedded_and_sidecar_palettes_and_clear() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("vcat 画像字幕-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let sidecar = dir.join("字幕.sup");
    fs::write(&sidecar, pgs(0)).unwrap();
    for codec in ["copy", "dvdsub"] {
        let video = dir.join(format!("{codec}.mkv"));
        mux(&video, &sidecar, codec);
        let input = Input::embedded(&video)?;
        let track = &input.tracks()[0];
        assert_eq!(track.kind, Kind::Bitmap);
        let external = if codec == "copy" {
            Input::sidecar(&sidecar)?
        } else {
            let idx = dir.join("字幕.idx");
            ffmpeg(
                Command::new(env!("VCAT_TEST_FFMPEG"))
                    .args(["-v", "error", "-i"])
                    .arg(&video)
                    .args(["-map", "0:s", "-map", "0:s", "-c:s", "copy", "-f", "vob"])
                    .arg(idx.with_extension("sub")),
            );
            fs::write(
                &idx,
                concat!(
                    "# VobSub index file, v7 (do not modify this line!)\n",
                    "size: 320x180\n",
                    "palette: 000000, 0000ff, 00ff00, ff0000, ffff00, ff00ff, 00ffff, ffffff, ",
                    "808000, 8080ff, 800080, 80ff80, 008080, ff8080, 555555, aaaaaa\n",
                    "id: ja, index: 0\ntimestamp: 00:00:00:250, filepos: 000000000\n",
                    "id: en, index: 1\ntimestamp: 00:00:00:500, filepos: 000000800\n",
                ),
            )
            .unwrap();
            let input = Input::external(&idx)?;
            let tracks = input.tracks();
            assert_eq!(tracks.len(), 2);
            assert!(tracks[0].label.contains("ja") && tracks[1].label.contains("en"));
            let mut second = input.select(tracks[1].stream)?;
            let Some(Event::Bitmap(other)) = second.read()? else {
                panic!()
            };
            assert!(other.image.is_some());
            assert_eq!(other.start_us, 500_000);
            Input::sidecar(&idx)?
        };
        for mut reader in [external, input.select(track.stream)?] {
            let mut sets = Vec::new();
            while let Some(e) = reader.read()? {
                if let Event::Bitmap(set) = e {
                    sets.push(set);
                }
            }
            let set = &sets[0];
            assert_eq!(set.start_us, 250_000, "{codec} {sets:?}");
            let image = set.image.as_ref().unwrap();
            assert_eq!(
                (image.canvas, image.size, image.origin),
                ((320, 180), (8, 4), (30, 40))
            );
            let pixels = image.pixels.as_chunks::<4>().0;
            assert_eq!(pixels[0], [255; 4]);
            let [b, g, r, a] = pixels[4];
            assert!(
                (125..=140).contains(&a) && r > 120 && g < 5 && b < 5,
                "{codec} {:?}",
                pixels[4]
            );
            if codec == "copy" {
                assert_eq!(sets.len(), 2);
                assert_eq!(sets[1].start_us, 1_750_000);
                assert!(sets[1].image.is_none());
            } else {
                assert!(set.end_us.abs_diff(1_750_000) < 20_000);
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
    Ok(())
}
