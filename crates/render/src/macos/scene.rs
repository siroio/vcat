//! Geometry and color conversion constants shared by onscreen and export passes.
type Vec4 = [f32; 4];

/// Mirrors VCLayout in metal.m. Dimensions describe the actual texture planes.
/// Pixel aspect ratio affects the viewport, never the source UV coordinates.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct Layout {
    pub y: [u32; 2],
    pub uv: [u32; 2],
    pub depth: u32,
    pub full_range: u32,
    pub bytes: usize,
    pub shared: u32,
}
const _: () = assert!(size_of::<Layout>() == 40);

#[derive(Clone, Copy)]
pub(super) struct Video {
    pub size: (u32, u32),
    pub layout: Layout,
    pub aspect: (u32, u32),
    pub matrix: i32,
    pub range: i32,
    pub transfer: i32,
    pub primaries: i32,
    pub peak: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Crop {
    span: f32,
    origin: [f32; 2],
}

impl Crop {
    pub const FULL: Self = Self {
        span: 1.,
        origin: [0.; 2],
    };

    pub fn new(zoom: f32, x: f32, y: f32) -> Result<Self, String> {
        if ![zoom, x, y].into_iter().all(f32::is_finite) {
            return Err("Zoom and pan must be finite".into());
        }
        let span = zoom.clamp(1., 8.).recip();
        let offset = |p: f32| (p.clamp(-1., 1.) + 1.) * 0.5 * (1. - span);
        Ok(Self {
            span,
            origin: [offset(x), offset(y)],
        })
    }

    /// Map cropped subtitle pixels into the fitted video rectangle. The shader
    /// clips the resulting rectangle to the video, preserving the original UVs.
    pub fn subtitle(
        self,
        frame: Vec4,
        origin: (u32, u32),
        size: (u32, u32),
        canvas: (u32, u32),
    ) -> Vec4 {
        let [x, y, w, h] = frame;
        let sx = w / self.span;
        let sy = h / self.span;
        [
            x + (origin.0 as f32 / canvas.0 as f32 - self.origin[0]) * sx,
            y + (origin.1 as f32 / canvas.1 as f32 - self.origin[1]) * sy,
            size.0 as f32 / canvas.0 as f32 * sx,
            size.1 as f32 / canvas.1 as f32 * sy,
        ]
    }
}

fn fit((w, h): (u32, u32), aspect: f32) -> Vec4 {
    let (w, h) = (w as f32, h as f32);
    let width = (h * aspect).round().clamp(1., w);
    let height = (w / aspect).round().clamp(1., h);
    [
        ((w - width) * 0.5).floor(),
        ((h - height) * 0.5).floor(),
        width,
        height,
    ]
}

pub(super) fn preview_rect((w, h): (u32, u32), aspect: f32, x: f32) -> Vec4 {
    const MARGIN: u32 = 8;
    const BORDER: u32 = 3;
    const INSET: u32 = 2 * (MARGIN + BORDER);
    if w.min(h) <= INSET {
        return [0.; 4];
    }
    let [_, _, mut width, mut height] = fit(((w - INSET).min(224), (h - INSET).min(126)), aspect);
    width += (2 * BORDER) as f32;
    height += (2 * BORDER) as f32;
    let left = (x * w as f32 - width * 0.5)
        .round()
        .clamp(MARGIN as f32, (w - MARGIN) as f32 - width);
    [left, (h - MARGIN) as f32 - height, width, height]
}

// This layout is copied verbatim into the Metal fragment buffer in video.metal.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct Source {
    pub bounds: Vec4,
    crop: Vec4,
    limits: Vec4,
    levels: Vec4,
    weights: Vec4,
}

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct Scene {
    pub current: Source,
    pub reference: Source,
    pub subtitle: Vec4,
    pub preview: Vec4,
    // Split coordinate (-1 disables comparison), difference gain, EDR, reserved.
    pub mode: Vec4,
}
const _: () = assert!(size_of::<Scene>() == 13 * 16);

impl Video {
    pub fn new(size: (u32, u32), layout: Layout) -> Self {
        Self {
            size,
            layout,
            aspect: (1, 1),
            matrix: 2,
            range: 0,
            transfer: 2,
            primaries: 2,
            peak: 1000.,
        }
    }

    pub fn aspect(self) -> f32 {
        self.size.0 as f32 * (self.aspect.0 as f32 / self.aspect.1 as f32) / self.size.1 as f32
    }

    pub fn hdr10(self) -> bool {
        self.layout.depth == 10
            && self.transfer == 16
            && matches!((self.primaries, self.matrix), (9, 0 | 2 | 9) | (2, 9))
    }

    fn levels(self) -> Vec4 {
        if self.layout.uv[0] == 0 {
            return [0.; 4];
        }
        let (levels, factor) = if self.layout.depth == 10 {
            (65535. / 64., 4.)
        } else {
            (255., 1.)
        };
        let center = 128. * factor / levels;
        if self.range == 2 || (self.range == 0 && self.layout.full_range != 0) {
            let scale = levels / (256. * factor - 1.);
            [0., center, scale, scale]
        } else {
            [
                16. * factor / levels,
                center,
                levels / (219. * factor),
                levels / (224. * factor),
            ]
        }
    }

    pub fn source(self, target: (u32, u32), crop: Crop, map_hdr: bool) -> Source {
        let (w, h) = self.size;
        let [tw, th] = self.layout.y.map(|n| n as f32);
        let [cw, ch] = self.layout.uv.map(|n| n.max(1) as f32);
        let sx = w as f32 / tw;
        let sy = h as f32 / th;
        let hdr = matches!(self.transfer, 16 | 18);
        let primaries = match self.primaries {
            9 | 12 => self.primaries,
            2 if hdr && self.matrix != 1 => 9,
            _ => 1,
        };
        let (kr, kb) = match self.matrix {
            1 => (0.2126, 0.0722),
            5 | 6 => (0.299, 0.114),
            7 => (0.212, 0.087),
            9 => (0.2627, 0.0593),
            2 if hdr && primaries == 9 => (0.2627, 0.0593),
            _ if h <= 576 && w <= 1024 => (0.299, 0.114),
            _ => (0.2126, 0.0722),
        };
        // Signed primaries select the inverse transfer. Zero skips HDR work.
        let transfer = if !hdr || !map_hdr {
            0
        } else if self.transfer == 18 {
            -primaries
        } else {
            primaries
        };
        let peak = if transfer == 0 {
            0.
        } else {
            pq_code(self.peak)
        };
        Source {
            bounds: fit(target, self.aspect()),
            crop: [
                crop.span * sx,
                crop.span * sy,
                crop.origin[0] * sx,
                crop.origin[1] * sy,
            ],
            limits: [
                (w as f32 - 0.5) / tw,
                (h as f32 - 0.5) / th,
                (w.div_ceil(2) as f32 - 0.5) / cw,
                (h.div_ceil(2) as f32 - 0.5) / ch,
            ],
            levels: self.levels(),
            weights: [kr, kb, transfer as f32, peak],
        }
    }
}

impl Scene {
    /// One texel per pixel, with no bars, overlays, zoom or reference.
    pub fn capture(video: Video) -> Self {
        let mut current = video.source(video.size, Crop::FULL, true);
        current.bounds = [0., 0., video.size.0 as f32, video.size.1 as f32];
        Self {
            current,
            mode: [-1., 0., 0., 0.],
            ..Self::default()
        }
    }

    pub fn compare(&mut self, reference: Source, width: u32, split: f32, gain: Option<u8>) {
        let [x, _, w, _] = self.current.bounds;
        self.reference = reference;
        self.mode[0] = if split == 0. || (w < 2. && split < 0.5) {
            -1.
        } else if split == 1. || w < 2. {
            width as f32
        } else {
            x + (w * split).round().clamp(1., w - 1.)
        };
        self.mode[1] = gain.unwrap_or(0) as f32;
    }
}

fn pq_code(nits: f32) -> f32 {
    let p = (nits as f64 / 10000.).powf(2610. / 16384.);
    ((3424. / 4096. + 2413. / 128. * p) / (1. + 2392. / 128. * p)).powf(2523. / 32.) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surface(depth: u32) -> Video {
        Video::new(
            (1920, 1080),
            Layout {
                y: [1920, 1088],
                uv: [960, 544],
                depth,
                bytes: 4_000_000,
                ..Layout::default()
            },
        )
    }

    #[test]
    fn limited_and_full_ranges_preserve_nominal_codes() {
        for (depth, factor, levels) in [(8, 1., 255.), (10, 4., 65535. / 64.)] {
            let mut v = surface(depth);
            let [offset, center, ys, cs] = v.levels();
            assert!((offset * levels - 16. * factor).abs() < 0.001);
            assert!((center * levels - 128. * factor).abs() < 0.001);
            assert!(((235. * factor / levels - offset) * ys - 1.).abs() < 1e-5);
            assert!(((240. * factor / levels - center) * cs - 0.5).abs() < 1e-5);
            v.layout.full_range = 1;
            assert_eq!(v.levels()[0], 0.);
            assert!(((256. * factor - 1.) / levels * v.levels()[2] - 1.).abs() < 1e-5);
            v.range = 1;
            assert!(v.levels()[0] > 0.);
        }
    }

    #[test]
    fn zoom_and_subtitle_follow_visible_pixels() {
        let frame = surface(8);
        let crop = Crop::new(2., 1., -1.).unwrap();
        let source = frame.source((1280, 800), crop, true);
        assert_eq!(source.bounds, [0., 40., 1280., 720.]);
        assert_eq!(source.crop, [0.5, 540. / 1088., 0.5, 0.]);
        assert_eq!(
            source.limits,
            [1919.5 / 1920., 1079.5 / 1088., 959.5 / 960., 539.5 / 544.]
        );
        assert_eq!(
            crop.subtitle(source.bounds, (960, 270), (480, 90), frame.size),
            [0., 400., 640., 120.]
        );
        assert!(Crop::new(f32::NAN, 0., 0.).is_err());
    }

    #[test]
    fn compare_preview_and_export_bounds() {
        let mut frame = surface(10);
        frame.aspect = (2, 1);
        let mut scene = Scene::capture(frame);
        assert_eq!(scene.current.bounds, [0., 0., 1920., 1080.]);
        assert_eq!(
            preview_rect((640, 480), 16. / 9., 0.),
            [8., 340., 230., 132.]
        );
        assert_eq!(preview_rect((20, 22), 1., 1.), [0.; 4]);
        let source = frame.source((1280, 720), Crop::FULL, false);
        scene.current = source;
        scene.compare(source, 1280, 0.5, None);
        assert_eq!(scene.mode, [640., 0., 0., 0.]);
        scene.compare(source, 1280, 0., Some(4));
        assert_eq!(scene.mode, [-1., 4., 0., 0.]);
        assert_eq!(scene.current.bounds, [0., 180., 1280., 360.]);
        assert_eq!(frame.layout.bytes, 4_000_000);
    }

    #[test]
    fn hdr10_requires_pq_wide_gamut_and_ten_bits() {
        let mut v = surface(10);
        v.matrix = 9;
        v.primaries = 9;
        v.transfer = 16;
        assert!(v.hdr10());
        let source = v.source((1920, 1080), Crop::FULL, true);
        assert_eq!(source.weights[2], 9.);
        assert!((source.weights[3] - 0.7518271).abs() < 1e-5);
        assert_eq!(v.source(v.size, Crop::FULL, false).weights[2], 0.);
        v.transfer = 18;
        assert!(!v.hdr10());
        assert_eq!(v.source(v.size, Crop::FULL, true).weights[2], -9.);
    }
}
