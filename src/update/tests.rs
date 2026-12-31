use super::*;
use serde_json::json;

fn release(version: &str) -> Value {
    let version = Version::parse(version).unwrap();
    let name = format!("vcat-{version}-{SUFFIX}");
    json!({
        "tag_name": format!("v{version}"), "draft": false, "prerelease": !version.pre.is_empty(),
        "assets": [{
            "name": name,
            "state": "uploaded",
            "browser_download_url": format!("https://github.com/siroio/vcat/releases/download/v{version}/{name}"),
            "size": 4,
            "digest": "sha256:8c6ed5101a86de13dcf8712a9fe622b5a547c15f5ba0523169fa2c79f17db9d6"
        }]
    })
}

fn candidate(data: Value, beta: bool) -> Result<Option<Release>, String> {
    select(
        &serde_json::to_vec(&data).unwrap(),
        &Version::parse("0.1.0-beta.2").unwrap(),
        beta,
    )
}

#[test]
fn release_order_is_semantic_and_never_offers_a_downgrade() {
    let mut draft = release("1.3.0");
    draft["draft"] = json!(true);
    let mut hidden = release("1.2.0");
    hidden["prerelease"] = json!(true);
    let items = json!([
        draft,
        release("0.1.0"),
        release("0.9.0-beta.10"),
        release("0.9.0-beta.9")
    ]);
    assert_eq!(
        candidate(items.clone(), true)
            .unwrap()
            .unwrap()
            .version
            .to_string(),
        "0.9.0-beta.10"
    );
    assert_eq!(
        candidate(items, false)
            .unwrap()
            .unwrap()
            .version
            .to_string(),
        "0.1.0"
    );
    let mut mislabeled = release("1.0.0-beta.10");
    mislabeled["prerelease"] = json!(false);
    assert!(
        candidate(json!([hidden, mislabeled]), false)
            .unwrap()
            .is_none()
    );
    assert!(
        candidate(
            json!([release("0.1.0-beta.1"), release("0.1.0-beta.2")]),
            true
        )
        .unwrap()
        .is_none()
    );
    assert!(candidate(json!({"message":"forbidden"}), true).is_err());
}

#[test]
fn only_exact_published_assets_with_bounded_sizes_and_digests_are_accepted() {
    for (key, bad) in [
        ("name", json!("../setup.exe")),
        (
            "browser_download_url",
            json!("https://example.com/setup.exe"),
        ),
        ("state", json!("pending")),
        ("digest", Value::Null),
        ("digest", json!("sha256:bad")),
        ("digest", json!(format!("sha256:{}", "x".repeat(64)))),
        ("size", json!(0)),
        ("size", json!(u64::MAX)),
    ] {
        let mut r = release("0.2.0");
        r["assets"][0][key] = bad;
        assert!(candidate(json!([r]), true).is_err(), "{key}");
    }
    let mut duplicate = release("0.3.1");
    let a = duplicate["assets"][0].clone();
    duplicate["assets"].as_array_mut().unwrap().push(a);
    assert!(candidate(json!([duplicate]), true).is_err());
    let mut invalid = release("0.2.0");
    invalid["tag_name"] = json!("v0.2.0/../");
    assert!(!matches!(candidate(json!([invalid]), true), Ok(Some(_))));
}

#[test]
fn a_bad_response_is_not_reported_as_the_latest_version() {
    for payload in [json!([{}]), json!([{"tag_name":"v0.2.0"}])] {
        assert!(candidate(payload, true).is_err());
    }
}

#[test]
fn a_download_must_match_both_length_and_sha256() {
    let r = candidate(json!([release("0.2.0")]), true).unwrap().unwrap();
    let mut bytes = Vec::new();
    r.copy_checked(&b"vcat"[..], &mut bytes).unwrap();
    assert_eq!(&bytes, b"vcat");
    for bad in ["vca", "vcat!", "vcaT"] {
        assert!(r.copy_checked(bad.as_bytes(), std::io::sink()).is_err());
    }
}

#[test]
fn failed_downloads_leave_no_installer_and_rechecks_detect_replacement() {
    let r = candidate(json!([release("0.2.0")]), true).unwrap().unwrap();
    let dir = std::env::temp_dir().join(format!("vcat-update-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    assert!(r.store(&dir, &b"wrong"[..]).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
    // An interrupted request must not block the next download.
    let interrupted = dir.join(r.filename()).with_added_extension("part");
    fs::write(&interrupted, b"unfinished").unwrap();
    let result = r.store(&dir, &b"vcat"[..]);
    assert_eq!(fs::read(&interrupted).unwrap(), b"unfinished");
    fs::remove_file(interrupted).unwrap();
    let file = result.unwrap();
    assert!(r.store(&dir, &b"vcat"[..]).is_err());
    r.verify(&file).unwrap();
    fs::write(&file, b"vcaT").unwrap();
    assert!(r.verify(&file).is_err());
    fs::remove_file(file).unwrap();
    fs::remove_dir(dir).unwrap();
}

// Explicit opt-in for package testing. No downloaded file is opened.
#[test]
#[ignore = "uses GitHub and downloads the public installer for this OS"]
fn published_installer_is_downloadable_and_verifiable() {
    let r = check_from(&Version::new(0, 0, 0), true).unwrap().unwrap();
    let dir = std::env::temp_dir().join(format!("vcat-update-live-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = r.fetch(&dir).unwrap();
    r.verify(&path).unwrap();
    println!(
        "Verified {} bytes for v{} ({})",
        r.size,
        r.version,
        r.filename()
    );
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
}
