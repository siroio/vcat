pub const ASS: &str = r#"[Script Info]
ScriptType: v4.00+
PlayResX: 320
PlayResY: 180
YCbCr Matrix: None
[V4+ Styles]
Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding
Style: Default,Yu Gothic UI,30,&H000000FF,&H0000FF00,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,0,0,7,0,0,0,1
[Events]
Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text
Dialogue: 0,0:00:00.25,0:00:01.25,Default,,0,0,0,,{\alpha&H80&\move(10,10,110,10)\p1}m 0 0 l 50 0 50 50 0 50{\p0}
Dialogue: 1,0:00:01.25,0:00:02.25,Default,,0,0,0,,{\pos(65,10)\c&H00FF00&\bord2}漢字
"#;

// Original 8x4 test tile, opaque white and translucent red. The second
// composition is a clear, not an event with an arbitrary default duration.
pub fn pgs(offset_seconds: u32) -> Vec<u8> {
    let mut data = Vec::new();
    let mut push = |time: u32, tag: u8, block: &[u8]| {
        data.extend_from_slice(b"PG");
        data.extend((time + offset_seconds * 90_000).to_be_bytes());
        data.extend([0, 0, 0, 0, tag]);
        data.extend((block.len() as u16).to_be_bytes());
        data.extend(block);
    };
    push(
        22_500,
        0x16,
        &[
            1, 64, 0, 180, 0x10, 0, 0, 0x80, 0, 0, 1, 0, 0, 0, 0, 0, 30, 0, 40,
        ],
    );
    push(22_500, 0x17, &[1, 0, 0, 30, 0, 40, 0, 8, 0, 4]);
    push(
        22_500,
        0x14,
        &[
            0, 0, 0, 16, 128, 128, 0, 1, 235, 128, 128, 255, 2, 81, 240, 90, 128,
        ],
    );
    let mut object = vec![0, 0, 0, 0xc0, 0, 0, 44, 0, 8, 0, 4];
    object.extend([1, 1, 1, 1, 2, 2, 2, 2, 0, 0].repeat(4));
    push(22_500, 0x15, &object);
    push(22_500, 0x80, &[]);
    push(157_500, 0x16, &[1, 64, 0, 180, 0x10, 0, 1, 0, 0, 0, 0]);
    push(157_500, 0x80, &[]);
    data
}
