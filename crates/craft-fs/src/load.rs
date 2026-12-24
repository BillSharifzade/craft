//! Reading files without ever damaging what cannot be understood.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use craft_core::hash::Hasher;
use craft_core::{DiskStamp, Encoding, Eol, FileFormat, Rope};
use ropey::RopeBuilder;
use thiserror::Error;

/// Files above this size are refused rather than risking memory.
pub const MAX_BYTES: u64 = 1 << 30;

/// Work is done in blocks of this size, with a cancel check between them.
const BLOCK: usize = 1 << 20;

/// A NUL this early means the file is not text.
const BINARY_PROBE: usize = 8192;

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("{}", crate::describe(.0))]
    Io(#[from] io::Error),
    #[error("binary file, not opened as text")]
    Binary,
    #[error("not a regular file")]
    NotAFile,
    #[error("larger than 1 GB")]
    TooLarge,
    #[error("cancelled")]
    Cancelled,
}

#[derive(Debug)]
pub struct Loaded {
    pub text: Rope,
    pub format: FileFormat,
    pub stamp: DiskStamp,
    /// Length in bytes of the longest line.
    pub longest_line: usize,
}

#[derive(Debug)]
pub struct Decoded {
    pub text: Rope,
    pub format: FileFormat,
    pub longest_line: usize,
}

/// Reads and decodes a file.
///
/// # Errors
/// Fails when the file cannot be read, is not text, or `cancel` was set.
pub fn load(path: &Path, cancel: &AtomicBool) -> Result<Loaded, LoadError> {
    // Checked before opening: opening a FIFO would block forever.
    if !fs::metadata(path)?.is_file() {
        return Err(LoadError::NotAFile);
    }
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if meta.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0) + 1);
    let mut hasher = Hasher::default();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(LoadError::Cancelled);
        }
        let from = bytes.len();
        if (&mut file).take(BLOCK as u64).read_to_end(&mut bytes)? == 0 {
            break;
        }
        if bytes.len() as u64 > MAX_BYTES {
            return Err(LoadError::TooLarge);
        }
        hasher.update(&bytes[from..]);
    }
    let decoded = decode(&bytes, cancel)?;
    Ok(Loaded {
        text: decoded.text,
        format: decoded.format,
        longest_line: decoded.longest_line,
        // The time from before reading: if the file changes meanwhile, the
        // next check sees a newer time and reads it again.
        stamp: DiskStamp {
            mtime: meta.modified()?,
            size: bytes.len() as u64,
            hash: hasher.finish(),
        },
    })
}

/// Turns file bytes into text, remembering how to turn them back.
///
/// # Errors
/// Fails on binary data and when `cancel` was set.
pub fn decode(bytes: &[u8], cancel: &AtomicBool) -> Result<Decoded, LoadError> {
    let with = |encoding, bom| FileFormat {
        encoding,
        bom,
        ..FileFormat::default()
    };
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF")
        && let Ok(text) = std::str::from_utf8(rest)
    {
        return build(text, with(Encoding::Utf8, true), cancel);
    }
    type ToUnit = fn([u8; 2]) -> u16;
    let wide: [(&[u8], Encoding, ToUnit); 2] = [
        (b"\xFF\xFE", Encoding::Utf16Le, u16::from_le_bytes),
        (b"\xFE\xFF", Encoding::Utf16Be, u16::from_be_bytes),
    ];
    for (mark, encoding, to_unit) in wide {
        if let Some(rest) = bytes.strip_prefix(mark) {
            let (pairs, odd) = rest.as_chunks::<2>();
            let text: Result<String, _> =
                char::decode_utf16(pairs.iter().map(|pair| to_unit(*pair))).collect();
            return match text {
                Ok(text) if odd.is_empty() && !text.contains('\0') => {
                    build(&text, with(encoding, true), cancel)
                }
                _ => Err(LoadError::Binary),
            };
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(_) if bytes.iter().take(BINARY_PROBE).any(|b| *b == 0) => Err(LoadError::Binary),
        Ok(text) => build(text, with(Encoding::Utf8, false), cancel),
        Err(_) if bytes.contains(&0) => Err(LoadError::Binary),
        Err(_) => {
            let text: String = bytes.iter().map(|b| char::from(*b)).collect();
            build(&text, with(Encoding::Latin1, false), cancel)
        }
    }
}

fn build(text: &str, mut format: FileFormat, cancel: &AtomicBool) -> Result<Decoded, LoadError> {
    let mut builder = RopeBuilder::new();
    let (mut lf, mut crlf) = (0usize, 0usize);
    let (mut line, mut longest) = (0usize, 0usize);
    let mut last_byte = 0;
    let mut rest = text;
    while !rest.is_empty() {
        if cancel.load(Ordering::Relaxed) {
            return Err(LoadError::Cancelled);
        }
        let (block, tail) = rest.split_at(rest.floor_char_boundary(BLOCK.min(rest.len())));
        let mut from = 0;
        for (at, _) in block.match_indices('\n') {
            let before = if at == 0 {
                last_byte
            } else {
                block.as_bytes()[at - 1]
            };
            if before == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
            longest = longest.max(line + at - from);
            line = 0;
            from = at + 1;
        }
        line += block.len() - from;
        last_byte = block.as_bytes()[block.len() - 1];
        builder.append(block);
        rest = tail;
    }
    format.eol = if crlf > lf { Eol::CrLf } else { Eol::Lf };
    format.mixed_eol = crlf > 0 && lf > 0;
    Ok(Decoded {
        text: builder.finish(),
        format,
        longest_line: longest.max(line),
    })
}

/// The first character that `encoding` cannot store, if any.
#[must_use]
pub fn unencodable(text: &Rope, encoding: Encoding) -> Option<char> {
    if encoding != Encoding::Latin1 {
        return None;
    }
    text.chunks()
        .find_map(|chunk| chunk.chars().find(|c| u32::from(*c) > 0xFF))
}

/// Writes text the way its file stores it.
///
/// # Errors
/// Fails when `out` does, or on a character the encoding cannot store.
pub fn encode(text: &Rope, format: FileFormat, out: &mut impl Write) -> io::Result<()> {
    if format.bom {
        out.write_all(match format.encoding {
            Encoding::Utf8 | Encoding::Latin1 => b"\xEF\xBB\xBF",
            Encoding::Utf16Le => b"\xFF\xFE",
            Encoding::Utf16Be => b"\xFE\xFF",
        })?;
    }
    let mut buffer = Vec::new();
    for chunk in text.chunks() {
        buffer.clear();
        let bytes = match format.encoding {
            Encoding::Utf8 => chunk.as_bytes(),
            Encoding::Utf16Le => {
                buffer.extend(chunk.encode_utf16().flat_map(u16::to_le_bytes));
                &buffer
            }
            Encoding::Utf16Be => {
                buffer.extend(chunk.encode_utf16().flat_map(u16::to_be_bytes));
                &buffer
            }
            Encoding::Latin1 => {
                for c in chunk.chars() {
                    let byte = u8::try_from(u32::from(c))
                        .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
                    buffer.push(byte);
                }
                &buffer
            }
        };
        out.write_all(bytes)?;
    }
    Ok(())
}

/// How a file on disk compares with what was last read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskState {
    Same,
    /// Only the time differs; the contents are the same.
    Touched(DiskStamp),
    Changed(DiskStamp),
    Missing,
}

/// Compares a file with `stamp`, reading it only when time or size differ.
///
/// # Errors
/// Fails when the file exists but cannot be read.
pub fn compare(path: &Path, stamp: &DiskStamp) -> io::Result<DiskState> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DiskState::Missing),
        Err(e) => return Err(e),
    };
    let mtime = meta.modified()?;
    if mtime == stamp.mtime && meta.len() == stamp.size {
        return Ok(DiskState::Same);
    }
    if !meta.is_file() {
        return Ok(DiskState::Changed(DiskStamp {
            mtime,
            size: meta.len(),
            hash: 0,
        }));
    }
    let now = DiskStamp {
        mtime,
        size: meta.len(),
        hash: hash_file(&mut File::open(path)?)?,
    };
    Ok(if now.hash == stamp.hash && now.size == stamp.size {
        DiskState::Touched(now)
    } else {
        DiskState::Changed(now)
    })
}

pub(crate) fn hash_file(file: &mut File) -> io::Result<u64> {
    let mut hasher = Hasher::default();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        match file.read(&mut buffer) {
            Ok(0) => return Ok(hasher.finish()),
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    static GO: AtomicBool = AtomicBool::new(false);

    fn round_trip(bytes: &[u8]) -> Option<FileFormat> {
        let decoded = decode(bytes, &GO).ok()?;
        let mut out = Vec::new();
        encode(&decoded.text, decoded.format, &mut out).ok()?;
        assert_eq!(out, bytes, "{:?}", decoded.format);
        Some(decoded.format)
    }

    #[test]
    fn formats_survive_a_round_trip() {
        let format = |bytes: &[u8]| round_trip(bytes).unwrap_or_default();
        assert_eq!(format("héllo\n".as_bytes()).encoding, Encoding::Utf8);
        assert!(format(b"\xEF\xBB\xBFhi").bom);
        assert_eq!(format(b"\xFF\xFEh\0i\0").encoding, Encoding::Utf16Le);
        assert_eq!(format(b"\xFE\xFF\0h\0i").encoding, Encoding::Utf16Be);
        assert_eq!(format(b"caf\xE9\n").encoding, Encoding::Latin1);
        assert_eq!(format(b"a\r\nb\r\n").eol, Eol::CrLf);
        assert!(format(b"a\r\nb\nc\n").mixed_eol);
        assert_eq!(format(b"no newline at the end").eol_name(), "LF");
        assert_eq!(format(b"").encoding, Encoding::Utf8);
    }

    #[test]
    fn binary_is_refused() {
        for bytes in [
            &b"\x7FELF\x02\0\0"[..],
            b"\xFF\xFE\0\0",
            b"\xFF\xFEa",
            b"\xFE\xFF\xD8\0",
            b"\x89PNG\r\n\x1a\n\0",
        ] {
            assert!(
                matches!(decode(bytes, &GO), Err(LoadError::Binary)),
                "{bytes:?}"
            );
        }
    }

    #[test]
    fn line_endings_split_by_a_block_border_are_counted() {
        let mut text = "x".repeat(BLOCK - 1);
        text.push_str("\r\nend");
        let decoded = decode(text.as_bytes(), &GO).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(decoded.format.eol, Eol::CrLf);
        assert!(!decoded.format.mixed_eol);
        assert_eq!(decoded.longest_line, BLOCK);
    }

    #[test]
    fn latin1_refuses_what_it_cannot_store() {
        let text = Rope::from_str("ok Ж");
        assert_eq!(unencodable(&text, Encoding::Latin1), Some('Ж'));
        assert_eq!(unencodable(&text, Encoding::Utf8), None);
        let format = FileFormat {
            encoding: Encoding::Latin1,
            ..FileFormat::default()
        };
        assert!(encode(&text, format, &mut Vec::new()).is_err());
    }

    #[test]
    fn special_files_are_not_opened() {
        for path in ["/dev/null", "/"] {
            let result = load(Path::new(path), &GO);
            assert!(matches!(result, Err(LoadError::NotAFile)), "{path}");
        }
    }

    #[test]
    fn cancelling_stops_a_load() {
        let stop = AtomicBool::new(true);
        assert!(matches!(decode(b"text", &stop), Err(LoadError::Cancelled)));
    }

    proptest! {
        #[test]
        fn any_accepted_bytes_come_back_unchanged(
            mark in prop_oneof![
                Just(&b""[..]), Just(&b"\xEF\xBB\xBF"[..]),
                Just(&b"\xFF\xFE"[..]), Just(&b"\xFE\xFF"[..]),
            ],
            body in proptest::collection::vec(
                prop_oneof![Just(b'\r'), Just(b'\n'), any::<u8>(), 32u8..127], 0..200),
        ) {
            let mut bytes = mark.to_vec();
            bytes.extend(body);
            round_trip(&bytes);
        }
    }
}
