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

fn name(sid: &str) -> String {
    let name = format!(r"\\.\pipe\vcat-{sid}");
    #[cfg(test)]
    let name = {
        let pid =
            std::env::var("VCAT_PIPE_TEST_PID").unwrap_or_else(|_| std::process::id().to_string());
        format!("{name}-test-{pid}")
    };
    name
}

fn create(sid: &str) -> io::Result<File> {
    let pipe_name = wide(&name(sid));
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

fn connect() -> io::Result<File> {
    let sid = user_sid()?;
    let path = name(&sid);
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION);
    let pipe = match options.open(&path) {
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
    Ok(pipe)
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
    let request = cmd.request()?;
    let mut pipe = connect().map_err(|e| format!("cannot connect to vcat: {e}"))?;
    write_message(&mut pipe, &request).map_err(|e| e.to_string())?;
    let response = read_message(&mut pipe).map_err(|e| e.to_string())?;
    match response.split_at_checked(1) {
        Some(("+", value)) => Ok(value.into()),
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
            return;
        }
        serve(|cmd| match cmd {
            Command::Get(name) if name == "frame" => Ok("42".into()),
            Command::Open(p) => Ok(p.to_string_lossy().into_owned()),
            Command::Seek(t) => Ok(t.to_string()),
            Command::Plugin(name) => Ok(name),
            _ => Err("unsupported".into()),
        })
        .unwrap();
        assert!(serve(|_| unreachable!()).is_err());
        assert_eq!(send(&Command::Get("frame".into())).unwrap(), "42");
        assert_eq!(send(&Command::Seek(1_020_003)).unwrap(), "1020003");
        assert_eq!(send(&Command::Pause).unwrap_err(), "unsupported");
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
