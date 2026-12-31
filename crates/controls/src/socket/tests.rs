use super::*;
use std::{process, sync::mpsc};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = Path::new("/tmp").join(format!("vcat-{}-{name}", process::id()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn address(&self, name: &str) -> Address {
        Address::new(&self.0, Some(OsStr::new(name))).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn socket_names_fit_darwin_and_remain_distinct() {
    let parent = Path::new("/tmp/vcat-4294967295");
    let path = Address::new(parent, Some(OsStr::new(&"X".repeat(40))))
        .unwrap()
        .socket;
    assert!(path.as_os_str().len() < 104);
    let default = Address::new(parent, None).unwrap();
    assert_ne!(path, default.socket);
    assert!(Address::new(parent, Some(OsStr::new(""))).is_err());
}

#[test]
fn one_owner_per_name_and_immediate_reuse_after_quit() {
    let fixture = Fixture::new("owners");
    let deck = fixture.address("deck");
    let other = fixture.address("Deck");
    let a = deck.reserve().unwrap().unwrap();
    assert!(deck.reserve().unwrap().is_none());
    let b = other.reserve().unwrap().unwrap();
    let stop_a = a
        .serve(|command| match command {
            Command::Activate => Ok("shown".to_owned()),
            Command::Quit => Ok(String::new()),
            Command::Open(path) => Ok(path.to_str().unwrap().to_owned()),
            _ => Err("not supported".to_owned()),
        })
        .unwrap();
    let stop_b = b.serve(|_| Ok("independent".to_owned())).unwrap();
    assert_eq!(
        deck.send(&Command::Activate).unwrap().as_deref(),
        Some("shown")
    );
    let file = PathBuf::from("動画 1/第2話.mp4");
    assert_eq!(
        deck.send(&Command::Open(file.clone())).unwrap().unwrap(),
        std::path::absolute(file).unwrap().to_str().unwrap()
    );
    assert_eq!(deck.send(&Command::Status).unwrap_err(), "not supported");
    deck.send(&Command::Quit).unwrap();
    let next = deck
        .reserve()
        .unwrap()
        .expect("quit acknowledged too early");
    stop_a();
    assert_eq!(
        other.send(&Command::Status).unwrap().as_deref(),
        Some("independent")
    );
    drop(next);
    stop_b();
    assert_eq!(other.send(&Command::Status).unwrap(), None);
}

#[test]
fn stale_socket_is_recovered_without_replacing_normal_files() {
    let fixture = Fixture::new("stale");
    let addr = fixture.address("review");
    drop(UnixListener::bind(&addr.socket).unwrap());
    assert!(addr.reserve().unwrap().is_some());
    fs::write(&addr.socket, "preserve").unwrap();
    assert!(addr.reserve().is_err());
    assert_eq!(fs::read_to_string(&addr.socket).unwrap(), "preserve");
    let unsafe_dir = fixture.0.join("world");
    fs::create_dir(&unsafe_dir).unwrap();
    fs::set_permissions(
        &unsafe_dir,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    assert!(check_directory(&unsafe_dir, user_id()).is_err());
    let link = fixture.0.join("link");
    std::os::unix::fs::symlink(&fixture.0, &link).unwrap();
    assert!(check_directory(&link, user_id()).is_err());
}

#[test]
fn pending_client_gets_the_reply_on_shutdown() {
    let fixture = Fixture::new("closing");
    let address = fixture.address("test");
    let server = address.reserve().unwrap().unwrap();
    let (notify, ready) = mpsc::channel();
    let (allow, wait) = mpsc::channel();
    let stop = server
        .serve(move |_| {
            notify.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(4)).unwrap();
            Ok("finished".into())
        })
        .unwrap();
    thread::scope(|scope| {
        let request = scope.spawn(|| address.send(&Command::Status));
        ready.recv_timeout(Duration::from_secs(4)).unwrap();
        let exit = scope.spawn(stop);
        allow.send(()).unwrap();
        assert_eq!(
            request.join().unwrap().unwrap().as_deref(),
            Some("finished")
        );
        exit.join().unwrap();
    });
    assert!(address.reserve().unwrap().is_some());
}
