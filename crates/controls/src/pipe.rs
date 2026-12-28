//! One length-prefixed UTF-8 request and response per local connection.
use crate::{Command, command::parse_command};
use std::{
    ffi::{CStr, CString},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null_mut,
    thread,
};
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorA,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES,
        SECURITY_MAX_SID_SIZE, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
        SECURITY_IDENTIFICATION,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
            WaitNamedPipeW,
        },
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

const MAX_BYTES: usize = 128 * 1024;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// SAFETY: caller must provide a live SID from the access token or security descriptor.
unsafe fn sid_string(sid: PSID) -> io::Result<String> {
    let mut text = null_mut();
    unsafe {
        if ConvertSidToStringSidA(sid, &mut text) == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = CStr::from_ptr(text.cast()).to_string_lossy().into_owned();
        LocalFree(text.cast());
        Ok(result)
    }
}

fn user_sid() -> io::Result<String> {
    #[repr(C)]
    struct UserInfo {
        token: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    // The output buffer includes the SID referenced by TOKEN_USER and stays alive through conversion.
    unsafe {
        let mut raw = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(raw);
        let mut user = std::mem::MaybeUninit::<UserInfo>::uninit();
        let mut len = 0;
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            size_of::<UserInfo>() as u32,
            &mut len,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        sid_string((*user.as_ptr()).token.User.Sid)
    }
}

fn name(sid: &str) -> io::Result<String> {
    let name = format!(r"\\.\pipe\vcat-{sid}");
    #[cfg(test)]
    let name = {
        let pid =
            std::env::var("VCAT_PIPE_TEST_PID").unwrap_or_else(|_| std::process::id().to_string());
        format!("{name}-test-{pid}")
    };
    let Some(value) = std::env::var_os("VCAT_INSTANCE") else {
        return Ok(name);
    };
    let instance = value
        .to_str()
        .filter(|s| (1..=40).contains(&s.len()))
        .filter(|s| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "VCAT_INSTANCE must be 1-40 ASCII letters, digits, '_' or '-'",
            )
        })?;
    // Windows pipe names ignore case. Escape uppercase letters with a reserved character.
    let mut path = format!("{name}-instance-");
    for c in instance.chars() {
        if c.is_ascii_uppercase() {
            path.push('.');
        }
        path.push(c);
    }
    Ok(path)
}

fn create(sid: &str) -> io::Result<File> {
    let pipe_name = wide(&name(sid)?);
    // Grant access only to this SID, including for elevated players, and reject network clients.
    let sddl = CString::new(format!("O:{sid}D:P(A;;GA;;;{sid})")).unwrap();
    unsafe {
        let mut desc = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorA(
            sddl.as_ptr().cast(),
            SDDL_REVISION_1,
            &mut desc,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: desc,
            bInheritHandle: 0,
        };
        let raw = CreateNamedPipeW(
            pipe_name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            4096,
            1000,
            &attrs,
        );
        let result = if raw == INVALID_HANDLE_VALUE {
            Err(io::Error::last_os_error())
        } else {
            Ok(File::from_raw_handle(raw))
        };
        LocalFree(desc);
        result
    }
}

fn connect() -> io::Result<Option<File>> {
    let sid = user_sid()?;
    let path = name(&sid)?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION);
    let pipe = match options.open(&path) {
        // Only absence at first contact permits launching a new player.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
            if unsafe { WaitNamedPipeW(wide(&path).as_ptr(), 1500) } == 0 {
                return Err(io::Error::last_os_error());
            }
            options.open(&path)?
        }
        other => other?,
    };
    // A different account could reserve the same name before the player starts.
    let owner = unsafe {
        let mut owner = null_mut();
        let mut desc = null_mut();
        let error = GetSecurityInfo(
            pipe.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut desc,
        );
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error as i32));
        }
        let owner = sid_string(owner);
        LocalFree(desc);
        owner?
    };
    if owner != sid {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Some(pipe))
}

fn write_message(pipe: &mut File, text: &str) -> io::Result<()> {
    if text.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    pipe.write_all(&(text.len() as u32).to_le_bytes())?;
    pipe.write_all(text.as_bytes())
}

fn read_message(pipe: &mut File) -> io::Result<String> {
    let mut size = [0; 4];
    pipe.read_exact(&mut size)?;
    let len = u32::from_le_bytes(size) as usize;
    if len > MAX_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; len];
    pipe.read_exact(&mut bytes)?;
    String::from_utf8(bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

/// Send a command to the player's per-user pipe. Return only the handler's payload.
pub fn send(cmd: &Command) -> Result<String, String> {
    try_send(cmd)?.ok_or_else(|| "cannot connect to vcat: player is not running".into())
}

/// Return None only when the selected player's pipe is absent. A rejected command is an error.
pub fn try_send(cmd: &Command) -> Result<Option<String>, String> {
    let request = cmd.request()?;
    let Some(mut pipe) = connect().map_err(|e| format!("cannot connect to vcat: {e}"))? else {
        return Ok(None);
    };
    write_message(&mut pipe, &request).map_err(|e| e.to_string())?;
    let response = read_message(&mut pipe).map_err(|e| e.to_string())?;
    match response.split_at_checked(1) {
        Some(("+", value)) => Ok(Some(value.into())),
        Some(("-", msg)) => Err(msg.into()),
        _ => Err("invalid vcat response".into()),
    }
}

/// Reserve the pipe synchronously, then process commands sequentially on a worker.
pub fn serve(
    handler: impl Fn(Command) -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    let mut pipe = user_sid()
        .and_then(|sid| create(&sid))
        .map_err(|e| format!("vcat pipe: {e}"))?;
    thread::Builder::new()
        .name("vcat-ctl".into())
        .spawn(move || {
            let handle = pipe.as_raw_handle();
            loop {
                // A client may connect between DisconnectNamedPipe and the next ConnectNamedPipe.
                let connected = unsafe { ConnectNamedPipe(handle, null_mut()) } != 0
                    || io::Error::last_os_error().raw_os_error()
                        == Some(ERROR_PIPE_CONNECTED as i32);
                if connected && let Ok(request) = read_message(&mut pipe) {
                    let response = match parse_command(&request).and_then(&handler) {
                        Ok(value) => format!("+{value}"),
                        Err(msg) => format!("-{msg}"),
                    };
                    if write_message(&mut pipe, &response).is_ok() {
                        // Disconnect discards any bytes that the client has yet to consume.
                        unsafe {
                            FlushFileBuffers(handle);
                        }
                    }
                }
                unsafe {
                    DisconnectNamedPipe(handle);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_pipes_isolate_instances_and_reject_invalid_names() {
        // All child processes share a test-only prefix. Only VCAT_INSTANCE selects the player.
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child.arg("named_pipes_isolate_instances_and_reject_invalid_names");
        let run = |child: &mut std::process::Command| {
            let output = child.output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
        };
        match std::env::var("VCAT_TEST_ROLE").as_deref() {
            Err(_) => {
                child.env(
                    "VCAT_PIPE_TEST_PID",
                    format!("instances-{}", std::process::id()),
                );
                run(child
                    .env("VCAT_TEST_ROLE", "default")
                    .env_remove("VCAT_INSTANCE"));
            }
            Ok("default") => {
                serve(|_| Ok("default".into())).unwrap();
                run(child
                    .env("VCAT_TEST_ROLE", "named")
                    .env("VCAT_INSTANCE", "review_1-test"));
                for bad in ["", "bad/name", "a b", "動画", &"x".repeat(41)] {
                    run(child
                        .env("VCAT_TEST_ROLE", "invalid")
                        .env("VCAT_INSTANCE", bad));
                }
                assert_eq!(send(&Command::Status).unwrap(), "default");
            }
            Ok("named") => {
                assert_eq!(try_send(&Command::Status), Ok(None));
                assert!(send(&Command::Status).is_err());
                serve(|_| Ok("named".into())).unwrap();
                for other in ["Review_1-test", "other", &"x".repeat(40)] {
                    run(child
                        .env("VCAT_TEST_ROLE", "other")
                        .env("VCAT_INSTANCE", other));
                }
                assert_eq!(send(&Command::Status).unwrap(), "named");
            }
            Ok("other") => {
                assert!(send(&Command::Status).is_err());
                serve(|_| Ok("other".into())).unwrap();
                assert_eq!(send(&Command::Status).unwrap(), "other");
            }
            Ok("invalid") => {
                assert!(try_send(&Command::Status).is_err());
                assert!(
                    send(&Command::Status)
                        .unwrap_err()
                        .contains("VCAT_INSTANCE")
                );
                assert!(
                    serve(|_| unreachable!())
                        .unwrap_err()
                        .contains("VCAT_INSTANCE")
                );
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn pipe_is_exclusive_and_preserves_values_and_errors() {
        // Run the CLI path in a second process and a different current directory.
        if std::env::var_os("VCAT_PIPE_TEST_PID").is_some() {
            let args = ["ctl", "open", "動画 1/第2話.mp4"];
            let crate::Cli::Ctl(cmd) = crate::parse_cli(args.into_iter().map(Into::into)).unwrap()
            else {
                panic!("expected a control request");
            };
            let path = std::path::absolute(args[2]).unwrap();
            assert_eq!(send(&cmd).unwrap(), path.to_str().unwrap());
            assert_eq!(
                send(&Command::Plugin("review-2".into())).unwrap(),
                "review-2"
            );
            for text in [
                "volume 50",
                "volume-up",
                "volume-down",
                "mute",
                "repeat off",
                "repeat one",
                "repeat all",
            ] {
                let cmd = crate::parse_command(text).unwrap();
                assert_eq!(send(&cmd).unwrap(), text);
            }
            return;
        }
        serve(|cmd| match cmd {
            Command::Get(name) if name == "frame" => Ok("42".into()),
            Command::Open(p) if p.ends_with("missing.mkv") => Err("file not found".into()),
            Command::Open(p) => Ok(p.to_string_lossy().into_owned()),
            Command::Seek(t) => Ok(t.to_string()),
            Command::Plugin(name) => Ok(name),
            Command::Play => Ok(String::new()),
            Command::Volume(n) => Ok(format!("volume {n}")),
            Command::VolumeUp => Ok("volume-up".into()),
            Command::VolumeDown => Ok("volume-down".into()),
            Command::Mute => Ok("mute".into()),
            Command::Repeat(mode) => Ok(format!("repeat {mode}")),
            _ => Err("unsupported".into()),
        })
        .unwrap();
        assert!(serve(|_| unreachable!()).is_err());
        assert_eq!(send(&Command::Get("frame".into())).unwrap(), "42");
        assert_eq!(send(&Command::Seek(1_020_003)).unwrap(), "1020003");
        assert_eq!(send(&Command::Pause).unwrap_err(), "unsupported");
        assert_eq!(try_send(&Command::Pause).unwrap_err(), "unsupported");
        assert_eq!(
            try_send(&Command::Open("missing.mkv".into())).unwrap_err(),
            "file not found"
        );
        assert_eq!(try_send(&Command::Play), Ok(Some(String::new())));
        assert!(try_send(&Command::Volume(101)).is_err());
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .env("VCAT_PIPE_TEST_PID", std::process::id().to_string())
            .current_dir(std::env::temp_dir())
            .arg("pipe_is_exclusive_and_preserves_values_and_errors")
            .output()
            .unwrap();
        assert!(
            child.status.success(),
            "{}",
            String::from_utf8_lossy(&child.stdout)
        );
    }
}
