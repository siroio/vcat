use vcat_controls::{Cli, Config, parse_cli, parse_command};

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
    ] {
        assert!(invalid.parse::<Config>().is_err(), "{invalid}");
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
