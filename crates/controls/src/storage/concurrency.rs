use super::*;
use std::{env, process, thread};

#[test]
fn first_save_writes_defaults_and_later_saves_preserve_external_edits() {
    let path = env::temp_dir().join(format!("vcat-first-save-{}.toml", process::id()));
    let base = Config::default();
    base.save_to(&path, DEFAULT_PROFILE, Some(&base)).unwrap();
    assert_eq!(
        read(&path).unwrap()["audio"]["volume"].as_integer(),
        Some(30)
    );

    let external = "[audio]\nvolume = 47 # keep\n";
    fs::write(&path, external).unwrap();
    base.save_to(&path, DEFAULT_PROFILE, Some(&base)).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    let mut edited = base.clone();
    edited.speed = 125;
    let saved = edited.save_to(&path, DEFAULT_PROFILE, Some(&base)).unwrap();
    assert_eq!((saved.volume, saved.speed), (47, 125));
    assert!(fs::read_to_string(&path).unwrap().contains("47 # keep"));
    fs::remove_file(path).unwrap();
}

#[test]
fn closing_a_player_saves_only_its_audio_changes_in_the_right_profile() {
    let path = env::temp_dir().join(format!("vcat-audio-{}.toml", process::id()));
    let original = "# hi\n[profile]\nactive = 'film'\n[audio]\nvolume = 60\n[profiles.film.audio]\nvolume = 40 # keep\n";
    let before = original.parse::<Config>().unwrap();
    let mut player = before.clone();
    player.volume = 0;
    player.muted = true;
    player.speed = 225;
    fs::write(&path, original.replace("'film'", "'default'")).unwrap();
    player.remember_audio_to(&path, &before).unwrap();
    let doc = read(&path).unwrap();
    let film = Config::from_document(&doc, Some("film")).unwrap();
    assert_eq!((film.volume, film.muted, film.speed), (0, true, 100));
    let active = Config::from_document(&doc, None).unwrap();
    assert_eq!((active.profile.as_str(), active.volume), ("default", 60));
    let stored = fs::read_to_string(&path).unwrap();
    assert!(stored.contains("# hi") && stored.contains("0 # keep"));
    // A stale player must not revert newer audio preferences when it closes.
    let mut stale = before.clone();
    stale.volume = 85;
    stale.remember_audio_to(&path, &before).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), stored);
    fs::remove_file(path).unwrap();
}

#[test]
fn saving_profile_copies_preserves_decoder_resets_and_audio_overrides() {
    let path = env::temp_dir().join(format!("vcat-decoder-profiles-{}.toml", process::id()));
    let raw = r#"
        profile.active = "film"
        video.threads = 4
        video.decoders.h264 = "gpu" # original
        audio.decoders.aac = "aac_fixed"
        profiles.film.audio = { stereo = "mono" }
    "#;
    fs::write(&path, raw).unwrap();
    let before: Config = raw.parse().unwrap();
    let mut live = before.clone();
    live.video_decoders.clear();
    live.set_decoder(true, "aac", "auto").unwrap();
    live.options.preamp_db = -6;
    live.options.balance = 55;
    live.options.threads = 2;
    let saved = live.save_to(&path, "film", Some(&before)).unwrap();
    assert_eq!(saved.decoder(false, "h264"), "auto");
    assert_eq!(saved.decoder(true, "aac"), "auto");
    assert_eq!(saved.options, live.options);
    let copy = saved.save_to(&path, "copy", Some(&saved)).unwrap();
    assert_eq!(copy.options, saved.options);
    assert_eq!(copy.video_decoders, saved.video_decoders);
    assert_eq!(copy.audio_decoders, saved.audio_decoders);
    let doc = read(&path).unwrap();
    for name in ["film", "copy"] {
        let profile = &doc["profiles"][name];
        assert_eq!(profile["audio"]["decoders"]["aac"].as_str(), Some("auto"));
        assert_eq!(profile["video"]["decoders"]["h264"].as_str(), Some("auto"));
    }
    let default = Config::from_document(&doc, Some(DEFAULT_PROFILE)).unwrap();
    assert_eq!(default.decoder(false, "h264"), "gpu");
    assert_eq!(default.decoder(true, "aac"), "aac_fixed");
    assert_eq!(default.options.threads, 4);
    assert_eq!(default.options.preamp_db, 0);
    assert!(fs::read_to_string(&path).unwrap().contains("# original"));
    fs::remove_file(path).unwrap();
}

#[test]
fn concurrent_players_keep_each_others_edits() {
    const CHILD: &str = "VCAT_STORAGE_TEST";
    const COUNT: usize = 4;
    if let Some(dir) = env::var_os(CHILD) {
        let dir = PathBuf::from(dir);
        let path = dir.join("config.toml");
        assert_eq!(Config::path().as_deref(), Some(path.as_path()));
        let id = env::var("VCAT_INSTANCE").unwrap().parse::<usize>().unwrap();
        let initial = Config::load().unwrap();
        let mut edited = initial.clone();
        match id {
            0 => {
                edited.volume = 47;
                edited.set_decoder(false, "h264", "auto").unwrap();
                edited.options.buffer_ms = 20;
            }
            1 => {
                edited.speed = 125;
                edited.set_decoder(false, "hevc", "gpu").unwrap();
            }
            2 => {
                edited.subtitle_size = 31;
                edited.set_decoder(true, "aac", "aac_fixed").unwrap();
            }
            3 => {
                edited.frame_limit_mib = 52;
                edited.options.sample_rate = 192000;
            }
            _ => unreachable!(),
        }
        // All players see the same baseline before any of them saves.
        let clip = dir.join(format!("{id}.mp4"));
        fs::write(&clip, "test").unwrap();
        let start = Instant::now();
        while !(0..COUNT).all(|i| dir.join(format!("{i}.mp4")).exists()) {
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(1));
        }
        Positions::new().save(&clip, id as i64 + 1).unwrap();
        Marker::save(
            &clip,
            &[Marker {
                time: 0,
                occurrence: 0,
                label: id.to_string(),
            }],
        )
        .unwrap();
        Marker::update(&dir.join("shared.mp4"), |list| {
            list.push(Marker {
                time: 0,
                occurrence: id,
                label: id.to_string(),
            });
            true
        })
        .unwrap();
        edited.save_profile("shared", &initial).unwrap();
        edited.save_profile(&format!("user{id}"), &initial).unwrap();
        return;
    }

    let dir = env::temp_dir().join(format!("vcat-storage-{}", process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("config.toml");
    fs::write(dir.join("shared.mp4"), "test").unwrap();
    fs::write(
        &path,
        "profile.active='shared'\nvideo.decoders.h264='cpu'\n[profiles.shared]\n",
    )
    .unwrap();
    let children: Vec<_> = (0..COUNT)
        .map(|i| {
            process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "storage::concurrency::concurrent_players_keep_each_others_edits",
                ])
                .env(CHILD, &dir)
                .env("VCAT_CONFIG", &path)
                .env("VCAT_INSTANCE", i.to_string())
                .stdout(process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let result = child.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
    }
    let doc = read(&path).unwrap();
    let pos = read(&path.with_extension("positions.toml")).unwrap();
    let marks = read(&path.with_extension("markers.toml")).unwrap();
    let key = marks
        .iter()
        .find(|(k, _)| k.contains("shared.mp4|"))
        .unwrap()
        .0;
    let points = Marker::decode(&marks, key).unwrap();
    assert!(points.iter().map(|m| m.occurrence).eq(0..COUNT));
    let shared = Config::from_document(&doc, Some("shared")).unwrap();
    assert_eq!(shared.decoder(false, "h264"), "auto");
    assert_eq!(shared.decoder(false, "hevc"), "gpu");
    assert_eq!(shared.decoder(true, "aac"), "aac_fixed");
    assert_eq!(
        (shared.options.buffer_ms, shared.options.sample_rate),
        (20, 192000)
    );
    let actual = (
        pos.len(),
        marks.len(),
        shared.profiles.len(),
        shared.volume,
        shared.speed,
        shared.subtitle_size,
        shared.frame_limit_mib,
    );
    for file in fs::read_dir(&dir).unwrap() {
        let path = file.unwrap().path();
        assert!(matches!(
            path.extension().unwrap().to_str(),
            Some("toml" | "mp4")
        ));
        fs::remove_file(path).unwrap();
    }
    fs::remove_dir(dir).unwrap();
    assert_eq!(actual, (COUNT, COUNT + 1, COUNT + 2, 47, 125, 31, 52));
}

#[cfg(windows)]
#[test]
fn a_collision_does_not_delete_an_unrelated_file_or_block_readers() {
    let path = env::temp_dir().join(format!("vcat-reserve-{}.toml", process::id()));
    let lock = path.with_added_extension("vcat-lock");
    fs::File::create_new(&path)
        .unwrap()
        .write_all(b"n = 1")
        .unwrap();
    fs::File::create_new(&lock)
        .unwrap()
        .write_all(b"unrelated")
        .unwrap();
    assert!(edit(&path).is_err());
    assert_eq!(fs::read(&lock).unwrap(), b"unrelated");
    fs::remove_file(&lock).unwrap();
    let (guard, _) = edit(&path).unwrap();
    assert_eq!(read(&path).unwrap()["n"].as_integer(), Some(1));
    drop(guard);
    assert!(!lock.exists());
    fs::remove_file(path).unwrap();
}
