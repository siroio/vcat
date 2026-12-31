use vcat_controls::{Cli, Command, Config, Options, StereoMode, parse_cli, parse_command};

#[test]
fn updating_is_a_local_explicit_operation() {
    let parse = |args: &[&str]| parse_cli(args.iter().map(Into::into));
    for option in ["--check", "--download"] {
        assert!(parse(&["update", option]).is_ok());
        assert!(parse(&["ctl", "update", option]).is_err());
        assert!(parse(&["update", option, "extra"]).is_err());
    }
    assert_eq!(parse(&["update"]).unwrap(), Cli::Open("update".into()));
    assert!(parse(&["update", "--install"]).is_err());
    assert_eq!(
        parse(&["--", "update"]).unwrap(),
        Cli::Open("update".into())
    );
}

#[test]
fn invalid_preferences_do_not_silently_fall_back() {
    for invalid in [
        "audio.volume_step=0",
        "playback.seek_seconds=-1",
        "audio.remember_volume='yes'",
        "subtitle.lines=9",
        "interface.hide_after_ms=1000000",
        "interface.window_width=120",
        "audio.volume_step='1'",
        "updates.include_prereleases=1",
        "audio.sample_rate='48000'",
        "audio.buffer_ms=80.0",
        "audio.balance=false",
        "audio.stereo=0",
        "video.threads='4'",
    ] {
        assert!(invalid.parse::<Config>().is_err(), "{invalid}");
    }
}

#[test]
fn decoder_and_sound_preferences_are_neutral_by_default() {
    let options = Options::default();
    assert_eq!(options.threads, 0);
    assert_eq!((options.sample_rate, options.buffer_ms), (0, 80));
    assert_eq!((options.stereo, options.balance), (StereoMode::Normal, 0));
    assert_eq!(options.preamp_db, 0);
    assert_eq!(
        (options.bass_db, options.mid_db, options.treble_db),
        (0, 0, 0)
    );
}

#[test]
fn audio_and_video_options_round_trip_through_toml_and_ctl() {
    for (key, values) in [
        ("video.threads", "0 1 32"),
        (
            "audio.sample_rate",
            "0 44100 48000 88200 96000 176400 192000",
        ),
        ("audio.buffer_ms", "20 80 250"),
        ("audio.balance", "-100 0 100"),
        ("audio.preamp_db", "-12 0 12"),
        ("audio.bass_db", "-12 0 12"),
        ("audio.mid_db", "-12 0 12"),
        ("audio.treble_db", "-12 0 12"),
        ("audio.stereo", "normal swap mono left right"),
    ] {
        for value in values.split(' ') {
            let args = ["ctl", "set", key, value];
            let Cli::Ctl(command) = parse_cli(args.into_iter().map(Into::into)).unwrap() else {
                panic!("{args:?}");
            };
            assert_eq!(command.request().unwrap(), format!("set {key} {value}"));
            let Command::Set(preference) = command else {
                panic!("{args:?}")
            };
            let mut options = Options::default();
            options.apply(preference);
            assert_eq!(options.get(key).as_deref(), Some(value));
            let toml = if key == "audio.stereo" {
                format!("{key} = '{value}'")
            } else {
                format!("{key} = {value}")
            };
            assert_eq!(toml.parse::<Config>().unwrap().options, options);
        }
    }
}

#[test]
fn invalid_sound_and_thread_values_are_rejected_before_applying() {
    for (key, values) in [
        ("video.threads", "-1 33"),
        ("audio.sample_rate", "-1 1 32000 48001 384000 4294967296"),
        ("audio.buffer_ms", "0 19 251"),
        ("audio.balance", "-101 101"),
        ("audio.preamp_db", "-13 13"),
        ("audio.bass_db", "-13 13"),
        ("audio.mid_db", "-13 13"),
        ("audio.treble_db", "-13 13"),
        ("audio.stereo", "stereo LEFT"),
    ] {
        for value in values.split(' ') {
            let command = format!("set {key} {value}");
            assert!(parse_command(&command).is_err(), "{command}");
            let toml = if key == "audio.stereo" {
                format!("{key} = '{value}'")
            } else {
                format!("{key} = {value}")
            };
            assert!(toml.parse::<Config>().is_err(), "{toml}");
        }
    }
}

#[test]
fn cli_can_change_preferences_and_navigate_to_their_pages() {
    for text in [
        "set playback.speed_step 5",
        "set audio.volume_step 3",
        "set interface.preview off",
        "set audio.remember_volume on",
        "set subtitle.color amber",
        "step-rate 24",
        "seek-forward",
        "seek-backward",
        "settings interface",
        "settings updates",
    ] {
        let c = parse_command(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(c.request().unwrap(), text);
        let args = std::iter::once("ctl")
            .chain(text.split(' '))
            .map(Into::into);
        assert_eq!(parse_cli(args).unwrap(), Cli::Ctl(c));
    }
    for text in [
        "set interface.preview",
        "set profile.active something",
        "set playback.seek_seconds 0",
        "step-rate 0",
        "set audio.volume_step 26",
        "set subtitle.color nope",
    ] {
        assert!(parse_command(text).is_err(), "{text}");
    }
}
