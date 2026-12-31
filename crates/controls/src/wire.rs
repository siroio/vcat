//! Framing shared by local Windows pipes and Unix domain sockets.
use crate::{Command, parse_command};
use std::{
    ffi::OsStr,
    io::{self, Read, Write},
};

const MAX_BYTES: usize = 128 * 1024;

// Both Windows pipes and the default macOS file system ignore case.
// '.' is reserved, so this encoding preserves the exact instance name.
pub(super) fn append_instance(path: &mut String, value: &OsStr) -> io::Result<()> {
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
    for c in instance.chars() {
        if c.is_ascii_uppercase() {
            path.push('.');
        }
        path.push(c);
    }
    Ok(())
}

pub(super) fn write_message(pipe: &mut impl Write, text: &str) -> io::Result<()> {
    if text.len() > MAX_BYTES {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    pipe.write_all(&(text.len() as u32).to_le_bytes())?;
    pipe.write_all(text.as_bytes())
}

pub(super) fn read_message(pipe: &mut impl Read) -> io::Result<String> {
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

pub(super) fn dispatch(
    request: &str,
    handler: &impl Fn(Command) -> Result<String, String>,
) -> (String, bool) {
    let cmd = parse_command(request);
    let quitting = matches!(cmd, Ok(Command::Quit));
    match cmd.and_then(handler) {
        Ok(value) => (format!("+{value}"), quitting),
        Err(msg) => (format!("-{msg}"), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names_remain_distinct_on_case_insensitive_volumes() {
        let encode = |s: &str| {
            let mut suffix = String::new();
            append_instance(&mut suffix, OsStr::new(s)).map(|_| suffix)
        };
        for invalid in ["", ".", "../file", "x y", "動画", &"a".repeat(41)] {
            assert!(encode(invalid).is_err());
        }
        assert_eq!(encode("Deck_1-2").unwrap(), ".Deck_1-2");
        assert!(
            !encode("Deck")
                .unwrap()
                .eq_ignore_ascii_case(&encode("deck").unwrap())
        );
        assert!(encode(&"A".repeat(40)).unwrap().len() <= 80);
    }

    #[test]
    fn protocol_is_bounded_and_accepts_unicode() {
        let mut buf = Vec::new();
        write_message(&mut buf, "open /動画/第 2 話.mkv").unwrap();
        assert_eq!(
            read_message(&mut &buf[..]).unwrap(),
            "open /動画/第 2 話.mkv"
        );
        assert!(read_message(&mut &buf[..buf.len() - 1]).is_err());
        assert!(read_message(&mut &[1u8, 0, 0, 0, 255][..]).is_err());
        assert!(read_message(&mut &u32::MAX.to_le_bytes()[..]).is_err());
        let mut out = vec![];
        assert!(write_message(&mut out, &"x".repeat(MAX_BYTES + 1)).is_err());
        assert!(out.is_empty());
    }
}
