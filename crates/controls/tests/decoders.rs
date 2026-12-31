use vcat_controls::{Cli, Command, Config, decoder_key, parse_cli, parse_command};

fn round_trip(text: &str, command: Command) {
    let args = std::iter::once("ctl")
        .chain(text.split(' '))
        .map(Into::into);
    assert_eq!(parse_command(text).unwrap(), command);
    assert_eq!(command.request().unwrap(), text);
    assert_eq!(parse_cli(args).unwrap(), Cli::Ctl(command));
}

#[test]
fn decoder_choices_round_trip_through_cli_pipe_and_keybindings() {
    for (audio, codec, decoder) in [
        (false, "h264", "gpu"),
        (false, "hevc", "cpu"),
        (false, "vp9", "libvpx-vp9"),
        (false, "4xm", "auto"),
        (true, "aac", "aac_fixed"),
        (true, "acelp.kelvin", "acelp.kelvin"),
        (true, "pcm_s16le", "auto"),
    ] {
        let section = if audio { "audio" } else { "video" };
        let key = format!("{section}.decoders.{codec}");
        assert_eq!(decoder_key(&key), Some((audio, codec)));
        let text = format!("set {key} {decoder}");
        let command = Command::Decoder {
            audio,
            codec: codec.into(),
            decoder: decoder.into(),
        };
        let cfg = format!("keybinds.z = '{text}'").parse::<Config>().unwrap();
        assert_eq!(cfg.binding("z").as_ref(), Some(&command));
        round_trip(&text, command);
        round_trip(&format!("get {key}"), Command::Get(key));
    }
}

#[test]
fn decoder_queries_and_settings_keep_stable_names_and_indices() {
    for key in [
        "video-codec",
        "video-decoder",
        "audio-codec",
        "audio-decoder",
        "video-threads",
        "decoders",
        "audio-backend",
    ] {
        round_trip(&format!("get {key}"), Command::Get(key.into()));
    }
    for (name, index) in [("interface", 8), ("decoders", 9), ("mixer", 10)] {
        round_trip(&format!("settings {name}"), Command::Settings(Some(index)));
    }
}

#[test]
fn profile_rules_override_only_their_own_codecs() {
    let empty = Config::default();
    assert!(empty.audio_decoders.is_empty() && empty.video_decoders.is_empty());
    assert_eq!(empty.decoder(true, "aac"), "auto");
    let cfg = r#"
        profile.active = "film"
        [audio.decoders]
        aac = 'aac_fixed'
        mp3 = 'mp3float'
        [video.decoders]
        h264 = 'gpu'
        av1 = 'libdav1d'
        [profiles.film.audio]
        decoders = { aac = 'auto' }
        [profiles.film.video.decoders]
        h264 = 'cpu'
    "#
    .parse::<Config>()
    .unwrap();
    assert_eq!(cfg.decoder(true, "aac"), "auto");
    assert_eq!(cfg.decoder(true, "mp3"), "mp3float");
    assert_eq!(cfg.decoder(false, "h264"), "cpu");
    assert_eq!(cfg.decoder(false, "av1"), "libdav1d");
    assert_eq!(cfg.decoder(true, "h264"), "auto");
}

#[test]
fn bad_names_or_non_string_rules_are_rejected_without_mutating_the_config() {
    for text in [
        "video.decoders=123",
        "audio.decoders=[]",
        "audio.decoders.aac=false",
        "video.decoders.h264.name='cpu'",
        "video.decoders.'h.264'='cpu'",
        "audio.decoders.aac='cpu'",
        "profile.active='a'\nprofiles.a.audio.decoders.aac='gpu'",
    ] {
        assert!(text.parse::<Config>().is_err(), "{text}");
    }
    let mut cfg = Config::default();
    for (codec, decoder) in [
        ("", "auto"),
        ("AAC", "aac"),
        ("aac.extra", "aac"),
        ("aac", "gpu"),
        ("aac", "cpu"),
        ("aac", ""),
        ("aac", "AAC"),
        ("aac", "aac fixed"),
        ("aac", "../aac"),
        ("aac", "auto\nquit"),
    ] {
        assert!(parse_command(&format!("set audio.decoders.{codec} {decoder}")).is_err());
        assert!(cfg.set_decoder(true, codec, decoder).is_err());
        let command = Command::Decoder {
            audio: true,
            codec: codec.into(),
            decoder: decoder.into(),
        };
        assert!(command.request().is_err());
    }
    assert_eq!(cfg, Config::default());
}
