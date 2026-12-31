use super::*;

#[test]
fn flat_and_muted_blocks_keep_the_original_copy_path() {
    let original = [1.5, -0., -1.25, f32::from_bits(1)];
    let mut block = original;
    let mut effects = Effects::new(Mix::STEREO, &Options::default());
    for volume in [1., 0.33, 0.] {
        assert_eq!(effects.prepare(&mut block, volume), volume);
        assert_eq!(block.map(f32::to_bits), original.map(f32::to_bits));
    }
    effects.configure(&Options {
        bass_db: 12,
        ..Options::default()
    });
    assert_eq!(effects.prepare(&mut block, 0.), 0.);
    assert_eq!(block.map(f32::to_bits), original.map(f32::to_bits));
    effects.configure(&Options::default());
    assert_eq!(effects.prepare(&mut block, 0.5), 0.5);
    assert_eq!(block.map(f32::to_bits), original.map(f32::to_bits));
}

#[test]
fn routing_then_balance_only_affect_the_front_pair() {
    let original = [0.5, -0.25, 0.125, 0.25, 0.375, -0.125, -0.25, -0.375];
    for (stereo, balance, expected) in [
        (StereoMode::Normal, -100, [0.5, 0.]),
        (StereoMode::Swap, 50, [-0.125, 0.5]),
        (StereoMode::Mono, 0, [0.125; 2]),
        (StereoMode::Left, -50, [0.5, 0.25]),
        (StereoMode::Right, 100, [0., -0.25]),
    ] {
        let opts = Options {
            stereo,
            balance,
            ..Options::default()
        };
        for (channels, mask) in [(2, 3), (6, 0x60f), (8, 0x63f)] {
            let mut samples = original;
            let mut effects = Effects::new(Mix::native(48_000, channels, mask), &opts);
            assert_eq!(
                effects.prepare(&mut samples[..usize::from(channels)], 1.),
                1.
            );
            assert_eq!(samples[..2], expected);
            assert_eq!(samples[2..], original[2..]);
        }
        for mask in [4, 0x30] {
            let mut effects = Effects::new(Mix { rate: 8_000, mask }, &opts);
            let mut samples = original;
            assert_eq!(effects.prepare(&mut samples, 1.), 1.);
            assert_eq!(samples, original);
        }
    }
}

#[test]
fn preamp_preserves_headroom_until_the_final_output() {
    let mut effects = Effects::new(
        Mix::STEREO,
        &Options {
            preamp_db: 12,
            ..Options::default()
        },
    );
    let mut block = [1., -1., 0.5, -0.5];
    assert_eq!(effects.prepare(&mut block, 0.5), 1.);
    assert_eq!(block[..2], [1., -1.]);
    assert!((block[2] - 0.995268).abs() < 1e-6);
    assert_eq!(block[3], -block[2]);
}

fn response_db(rate: u32, hz: f64, options: Options) -> f64 {
    let mut effects = Effects::new(Mix { rate, mask: 4 }, &options);
    // Compare RMS over whole cycles after a 100 ms settling interval.
    let mut signal: Vec<_> = (0..rate / 5)
        .map(|i| (0.1 * (2. * PI * hz * f64::from(i) / f64::from(rate)).sin()) as f32)
        .collect();
    let power = |samples: &[f32]| {
        samples[samples.len() / 2..]
            .iter()
            .map(|s| f64::from(*s).powi(2))
            .sum::<f64>()
    };
    let original = power(&signal);
    assert_eq!(effects.prepare(&mut signal, 1.), 1.);
    10. * (power(&signal) / original).log10()
}

#[test]
fn tone_controls_change_their_own_band_at_each_output_rate() {
    for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 384_000] {
        for db in [-6, 6] {
            for (opts, hz, distant) in [
                (
                    Options {
                        bass_db: db,
                        ..Options::default()
                    },
                    50.,
                    12_000.,
                ),
                (
                    Options {
                        mid_db: db,
                        ..Options::default()
                    },
                    1_000.,
                    50.,
                ),
                (
                    Options {
                        treble_db: db,
                        ..Options::default()
                    },
                    12_000.,
                    50.,
                ),
            ] {
                let level = response_db(rate, hz, opts);
                assert!(
                    (level - f64::from(db)).abs() < 0.12,
                    "{rate}: {hz} Hz, {level} dB"
                );
                assert!(response_db(rate, distant, opts).abs() < 0.03);
            }
        }
    }
}

#[test]
fn history_survives_partial_writes_and_is_cleared_on_seek() {
    let opts = Options {
        bass_db: 12,
        mid_db: -12,
        treble_db: 12,
        ..Options::default()
    };
    for rate in [8_000, 44_100, 192_000, 384_000] {
        let mix = Mix { rate, mask: 0x63f };
        let mut whole = [0.; 256];
        whole[7] = 0.25;
        let mut split = whole;
        let mut effects = Effects::new(mix, &opts);
        assert_eq!(effects.prepare(&mut whole, 1.), 1.);
        assert!(whole[15] != 0.);
        assert!(
            whole
                .as_chunks::<8>()
                .0
                .iter()
                .all(|frame| frame[..7] == [0.; 7])
        );
        effects.reset();
        for chunk in split.chunks_mut(24) {
            effects.configure(&opts);
            assert_eq!(effects.prepare(chunk, 1.), 1.);
        }
        assert_eq!(whole, split);
        effects.reset();
        let mut silence = [0.; 256];
        assert_eq!(effects.prepare(&mut silence, 1.), 1.);
        assert_eq!(silence, [0.; 256]);
    }
}

#[test]
fn invalid_samples_cannot_contaminate_subsequent_audio() {
    let opts = Options {
        bass_db: -12,
        mid_db: 12,
        treble_db: 12,
        ..Options::default()
    };
    let mut effects = Effects::new(Mix::STEREO, &opts);
    let mut samples = [
        f32::NAN,
        f32::INFINITY,
        0.,
        0.,
        0.25,
        -0.25,
        f32::MAX,
        f32::MIN,
    ];
    assert_eq!(effects.prepare(&mut samples, 1.), 1.);
    assert_eq!(samples[..4], [0.; 4]);
    assert!(samples[4] > 0. && samples[4] == -samples[5]);
    assert!(samples.iter().all(|s| s.abs() <= 1.));
}
