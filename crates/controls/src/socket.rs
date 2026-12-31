//! A per-user local socket for each player. The reservation is held before
//! the window exists and survives a client connecting during initialization.
use crate::{
    Command,
    wire::{append_instance, dispatch, read_message, write_message},
};
use std::{
    ffi::OsStr,
    fs::{self, File, TryLockError},
    io,
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

fn user_id() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: geteuid has no arguments or failure result.
    unsafe { geteuid() }
}

fn check_directory(dir: &Path, uid: u32) -> io::Result<()> {
    let entry = fs::symlink_metadata(dir)?;
    if !entry.is_dir() || entry.uid() != uid || entry.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("expected a private vcat directory at {}", dir.display()),
        ));
    }
    Ok(())
}

struct Address {
    socket: PathBuf,
    lock: PathBuf,
}

impl Address {
    fn for_user(instance: Option<&OsStr>) -> io::Result<Self> {
        // Darwin sockaddr_un has 104 bytes for the whole path including NUL.
        // TMPDIR may exceed that limit or differ between an editor and Finder.
        let uid = user_id();
        let dir = Path::new("/tmp").join(format!("vcat-{uid}"));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            result => result?,
        }
        check_directory(&dir, uid)?;
        Self::new(&dir, instance)
    }

    fn new(dir: &Path, instance: Option<&OsStr>) -> io::Result<Self> {
        let mut key = String::new();
        if let Some(instance) = instance {
            append_instance(&mut key, instance)?;
        }
        Ok(Self {
            socket: dir.join(format!("s{key}")),
            lock: dir.join(format!("l{key}")),
        })
    }

    fn reserve(&self) -> io::Result<Option<Listener>> {
        // Keep the tiny lock file in place. Unlinking it while another process
        // is opening it would allow two owners to acquire different inodes.
        let owner = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&self.lock)?;
        match owner.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        // A crash releases the kernel lock but leaves the old socket on disk.
        match fs::symlink_metadata(&self.socket) {
            Ok(m) if m.file_type().is_socket() => fs::remove_file(&self.socket)?,
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let socket = UnixListener::bind(&self.socket)?;
        Ok(Some(Listener {
            socket,
            path: self.socket.clone(),
            _owner: owner,
        }))
    }

    fn exchange(&self, message: &str) -> io::Result<Option<String>> {
        let start = Instant::now();
        let mut client = loop {
            match UnixStream::connect(&self.socket) {
                Ok(client) => break client,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    // A racing launch can reach this point after the owner
                    // locks the name and before bind. Clients must never
                    // take the lock themselves, even for a liveness probe.
                    if !self.lock.try_exists()? || start.elapsed() >= Duration::from_millis(100) {
                        return Ok(None);
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e),
            }
        };
        client.set_write_timeout(Some(Duration::from_secs(2)))?;
        client.set_read_timeout(Some(Duration::from_secs(15)))?;
        write_message(&mut client, message)?;
        read_message(&mut client).map(Some)
    }

    fn send(&self, cmd: &Command) -> Result<Option<String>, String> {
        let response = self
            .exchange(&cmd.request()?)
            .map_err(|e| format!("cannot contact vcat: {e}"))?;
        let Some(response) = response else {
            return Ok(None);
        };
        match response.split_at_checked(1) {
            Some(("+", answer)) => Ok(Some(answer.to_owned())),
            Some(("-", error)) => Err(error.to_owned()),
            _ => Err("invalid vcat response".into()),
        }
    }
}

pub fn try_send(cmd: &Command) -> Result<Option<String>, String> {
    Address::for_user(std::env::var_os("VCAT_INSTANCE").as_deref())
        .map_err(|e| e.to_string())?
        .send(cmd)
}

pub fn send(cmd: &Command) -> Result<String, String> {
    try_send(cmd)?.ok_or_else(|| "cannot connect to vcat: player is not running".into())
}

pub struct Listener {
    socket: UnixListener,
    path: PathBuf,
    _owner: File,
}

impl Drop for Listener {
    fn drop(&mut self) {
        // Remove the name before closing the handle that owns the lock.
        let _ = fs::remove_file(&self.path);
    }
}

impl Listener {
    pub fn reserve(instance: Option<&OsStr>) -> Result<Option<Self>, String> {
        Address::for_user(instance)
            .and_then(|address| address.reserve())
            .map_err(|e| format!("vcat socket: {e}"))
    }

    pub fn serve(
        self,
        handler: impl Fn(Command) -> Result<String, String> + Send + 'static,
    ) -> Result<impl FnOnce() + Send, String> {
        let path = self.path.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let server = thread::Builder::new()
            .name("vcat-ctl".into())
            .spawn(move || {
                while !stopping.load(Ordering::Acquire) {
                    let mut client = match self.socket.accept() {
                        Ok((client, _)) => client,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    let timeout = Some(Duration::from_secs(2));
                    if client.set_read_timeout(timeout).is_err()
                        || client.set_write_timeout(timeout).is_err()
                    {
                        continue;
                    }
                    let Ok(request) = read_message(&mut client) else {
                        continue;
                    };
                    let (response, quit) = dispatch(&request, &handler);
                    if quit {
                        stopping.store(true, Ordering::Release);
                        // The accepted connection is independent of the listener.
                        // A successful quit must release the name before replying.
                        drop(self);
                        let _ = write_message(&mut client, &response);
                        return;
                    }
                    let _ = write_message(&mut client, &response);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(move || {
            if !stop.swap(true, Ordering::AcqRel) {
                // Wake accept on window close. No polling during playback.
                let _ = UnixStream::connect(path);
            }
            let _ = server.join();
        })
    }
}

pub fn serve(
    handler: impl Fn(Command) -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    Listener::reserve(std::env::var_os("VCAT_INSTANCE").as_deref())?
        .ok_or("vcat socket is already in use")?
        .serve(handler)
        .map(drop)
}
