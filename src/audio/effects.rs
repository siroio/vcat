//! In-place processing at the output rate, after pitch-preserving tempo.
use super::{Mix, Options};
use std::f64::consts::PI;
use vcat_controls::StereoMode;

#[cfg(test)]
mod tests;

const MAX_CHANNELS: usize = 8;

pub(super) struct Effects {
    mix: Mix,
    front: Option<(StereoMode, f64, f64)>,
    preamp: f64,
    tone_db: [i16; 3],
    filters: Vec<Biquad>,
}

impl Effects {
    pub(super) fn new(mix: Mix, options: &Options) -> Self {
        let mut effects = Self {
            mix,
            front: None,
            preamp: 1.,
            tone_db: [0; 3],
            filters: Vec::new(),
        };
        effects.configure(options);
        effects
    }

    pub(super) fn configure(&mut self, options: &Options) {
        self.preamp = 10_f64.powf(f64::from(options.preamp_db.clamp(-12, 12)) / 20.);
        // Only a complete front pair occupies slots 0 and 1. Never treat
        // center, LFE or a native mono output as one side of that pair.
        let pan = f64::from(options.balance.clamp(-100, 100)) / 100.;
        self.front = (self.mix.mask & 3 == 3
            && (pan != 0. || options.stereo != StereoMode::Normal))
            .then_some((options.stereo, 1. - pan.max(0.), 1. + pan.min(0.)));

        let db = [options.bass_db, options.mid_db, options.treble_db].map(|v| v.clamp(-12, 12));
        // A volume, preamp or routing adjustment leaves filter history intact.
        if self.tone_db != db {
            self.tone_db = db;
            self.filters.clear();
            for (band, db) in [Band::Bass, Band::Mid, Band::Treble].into_iter().zip(db) {
                if db != 0 {
                    self.filters.push(Biquad::new(self.mix.rate, band, db));
                }
            }
        }
    }

    pub(super) fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.state.fill([0.; 2]);
        }
    }

    /// Process only the frames about to be submitted. Return the gain still
    /// needed by the device copy and meter. Mute and flat settings follow the
    /// original copy path without any extra work per sample.
    #[must_use]
    pub(super) fn prepare(&mut self, block: &mut [f32], volume: f32) -> f32 {
        if volume == 0. || (self.front.is_none() && self.preamp == 1. && self.filters.is_empty()) {
            return volume;
        }
        let channels = self.mix.mask.count_ones() as usize;
        debug_assert!(block.len().is_multiple_of(channels));
        let gain = f64::from(volume) * self.preamp;
        let mut process = |ch: usize, sample: f32| {
            // A corrupt floating-point sample must not poison filter memory.
            let mut value = if sample.is_finite() {
                f64::from(sample)
            } else {
                0.
            };
            for filter in &mut self.filters {
                value = filter.process(ch, value);
            }
            value * gain
        };
        for frame in block.chunks_exact_mut(channels) {
            let mut first = 0;
            if let Some((mode, left, right)) = self.front {
                let l = process(0, frame[0]);
                let r = process(1, frame[1]);
                let [l, r] = match mode {
                    StereoMode::Normal => [l, r],
                    StereoMode::Swap => [r, l],
                    StereoMode::Mono => [(l + r) * 0.5; 2],
                    StereoMode::Left => [l; 2],
                    StereoMode::Right => [r; 2],
                };
                // Clamp only after volume, routing and balance so a quiet
                // master setting preserves the headroom of boosted bands.
                frame[0] = (l * left).clamp(-1., 1.) as f32;
                frame[1] = (r * right).clamp(-1., 1.) as f32;
                first = 2;
            }
            for (ch, sample) in frame.iter_mut().enumerate().skip(first) {
                *sample = process(ch, *sample).clamp(-1., 1.) as f32;
            }
        }
        1.
    }
}

enum Band {
    Bass,
    Mid,
    Treble,
}

// Second-order low/high shelves (slope 1) and a 1 kHz peak (Q = 1).
// f64 keeps the low shelf accurate even at high native sample rates.
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    state: [[f64; 2]; MAX_CHANNELS],
}

impl Biquad {
    fn new(rate: u32, band: Band, db: i16) -> Self {
        let hz: f64 = match band {
            Band::Bass => 200.,
            Band::Mid => 1000.,
            Band::Treble => 4000.,
        };
        // Prewarp the turnover frequency, keeping treble below Nyquist
        // even on an 8 kHz native device. Transform s², s and constant terms.
        let k = (PI * (hz / f64::from(rate)).min(0.4)).tan();
        let transform = |s2: f64, s1: f64, s0: f64| {
            let (t, u) = (s1 * k, s0 * k * k);
            [s2 + t + u, 2. * (u - s2), s2 - t + u]
        };
        let g = 10_f64.powf(f64::from(db) / 40.);
        let slope = (2. * g).sqrt();
        let (b, [a0, a1, a2]) = match band {
            Band::Bass => (transform(g, g * slope, g * g), transform(g, slope, 1.)),
            Band::Mid => (transform(1., g, 1.), transform(1., 1. / g, 1.)),
            Band::Treble => (transform(g * g, g * slope, g), transform(1., slope, g)),
        };
        Self {
            b: b.map(|c| c / a0),
            a: [a1 / a0, a2 / a0],
            state: [[0.; 2]; MAX_CHANNELS],
        }
    }

    fn process(&mut self, ch: usize, x: f64) -> f64 {
        // Transposed direct form II, independent history per speaker.
        let [s1, s2] = &mut self.state[ch];
        // Let silence settle to exact zero before the tail becomes denormal.
        if x == 0. && s1.abs() + s2.abs() < 1e-30 {
            *s1 = 0.;
            *s2 = 0.;
            return 0.;
        }
        let y = self.b[0] * x + *s1;
        *s1 = self.b[1] * x - self.a[0] * y + *s2;
        *s2 = self.b[2] * x - self.a[1] * y;
        y
    }
}
