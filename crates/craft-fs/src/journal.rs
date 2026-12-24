//! The recovery journal: unsaved text, kept where a crash cannot reach it.
//!
//! Each modified document has one file. It starts with a full copy of the
//! text and grows by one small record per batch of edits, so even a large
//! file costs little to protect. Every record carries a checksum; a record
//! torn by a power cut is ignored and everything before it is recovered.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use craft_core::hash::Hasher;
use craft_core::{Change, DiskStamp, DocId, Encoding, Eol, FileFormat, Rope};
use ropey::RopeBuilder;

use crate::save::{BACKUP_PREFIX, sync_parent};

const MAGIC: &[u8; 8] = b"craftj1\n";
const SUFFIX: &str = ".journal";

const META: u8 = b'M';
const TEXT: u8 = b'T';
const EDIT: u8 = b'E';

/// Once the edits outgrow this and the text itself, a fresh copy is due.
const COMPACT_ABOVE: u64 = 1 << 20;

/// Everything about a document except its text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub path: Option<PathBuf>,
    pub format: FileFormat,
    pub stamp: Option<DiskStamp>,
    pub cursor: usize,
}

#[derive(Debug)]
struct Open {
    file: File,
    path: PathBuf,
    text_size: u64,
    edits_size: u64,
}

/// Writes the journals of this process.
#[derive(Debug)]
pub struct Journal {
    dir: PathBuf,
    session: String,
    open: HashMap<DocId, Open>,
}

/// A journal whose process is gone. The lock is held until this is dropped.
#[derive(Debug)]
pub struct Orphan {
    pub meta: Meta,
    pub written: SystemTime,
    pub journal: PathBuf,
    _lock: File,
}

/// What an unexpected end left behind.
#[derive(Debug, Default)]
pub struct Leftovers {
    pub orphans: Vec<Orphan>,
    /// Originals of files whose in-place save was cut short.
    pub backups: Vec<PathBuf>,
}

impl Journal {
    /// Uses `dir`, creating it readable only by the owner.
    ///
    /// # Errors
    /// Fails when the folder cannot be created.
    pub fn new(dir: PathBuf) -> io::Result<Self> {
        DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let nanos = now.map_or(0, |d| d.as_nanos());
        Ok(Self {
            dir,
            session: format!("{nanos:x}-{}", std::process::id()),
            open: HashMap::new(),
        })
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Starts the journal of a document over with its full text.
    ///
    /// # Errors
    /// Fails when the disk does; an earlier journal is then still intact.
    pub fn snapshot(&mut self, doc: DocId, meta: &Meta, text: &Rope) -> io::Result<()> {
        let path = self.dir.join(format!("{}-{}{SUFFIX}", self.session, doc.0));
        // Created with mode 0600.
        let mut temp = tempfile::Builder::new()
            .prefix(".new-")
            .tempfile_in(&self.dir)?;
        // Locked before it gets its name, so no other craft can mistake it
        // for an orphan.
        temp.as_file().lock()?;
        let mut out = io::BufWriter::with_capacity(256 * 1024, temp.as_file_mut());
        out.write_all(MAGIC)?;
        write_record(&mut out, META, encode_meta(meta).len() as u64, |f| {
            f(&encode_meta(meta))
        })?;
        write_record(&mut out, TEXT, text.len_bytes() as u64, |f| {
            text.chunks().try_for_each(|c| f(c.as_bytes()))
        })?;
        out.flush()?;
        drop(out);
        temp.as_file().sync_data()?;
        let file = temp.persist(&path).map_err(|e| e.error)?;
        sync_parent(&path);
        let open = Open {
            file,
            path,
            text_size: text.len_bytes() as u64,
            edits_size: 0,
        };
        self.open.insert(doc, open);
        Ok(())
    }

    /// Adds edits to a journal. Returns `false` when a new snapshot is
    /// needed instead, because there is none yet or the edits outgrew it.
    ///
    /// # Errors
    /// Fails when the disk does.
    pub fn append(&mut self, doc: DocId, changes: &[Change]) -> io::Result<bool> {
        let Some(open) = self.open.get_mut(&doc) else {
            return Ok(false);
        };
        if open.edits_size > COMPACT_ABOVE.max(open.text_size) {
            return Ok(false);
        }
        let mut out = Vec::new();
        for change in changes {
            let len = 16 + change.inserted.len_bytes() as u64;
            write_record(&mut out, EDIT, len, |f| {
                f(&(change.at as u64).to_le_bytes())?;
                f(&(change.removed.len_chars() as u64).to_le_bytes())?;
                let mut result = Ok(());
                change.inserted.for_each_chunk(|c| {
                    if result.is_ok() {
                        result = f(c.as_bytes());
                    }
                });
                result
            })?;
        }
        let written = open
            .file
            .write_all(&out)
            .and_then(|()| open.file.sync_data());
        if let Err(e) = written {
            // The end of the file is unknown now; start over next time.
            open.edits_size = u64::MAX;
            return Err(e);
        }
        open.edits_size = open.edits_size.saturating_add(out.len() as u64);
        Ok(true)
    }

    #[must_use]
    pub fn is_open(&self, doc: DocId) -> bool {
        self.open.contains_key(&doc)
    }

    /// Forgets a document whose edits are saved or were given up.
    ///
    /// # Errors
    /// Fails when the journal file cannot be deleted.
    pub fn remove(&mut self, doc: DocId) -> io::Result<()> {
        match self.open.remove(&doc) {
            Some(open) => fs::remove_file(open.path),
            None => Ok(()),
        }
    }

    /// Finds what earlier processes left behind.
    ///
    /// # Errors
    /// Fails when the journal folder cannot be read.
    pub fn leftovers(&self) -> io::Result<Leftovers> {
        let mut found = Leftovers::default();
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let is_journal = name.ends_with(SUFFIX);
            let is_temp = name.starts_with(".new-");
            if !is_journal && !is_temp && !name.starts_with(BACKUP_PREFIX) {
                continue;
            }
            // A running craft holds a lock on each of its files.
            let Ok(file) = File::open(&path) else {
                continue;
            };
            if file.try_lock().is_err() {
                continue;
            }
            if is_temp {
                // Cut off before it got its name; the journal it was to
                // replace is still there.
                let _ = fs::remove_file(&path);
            } else if is_journal {
                if let Ok(meta) = read_meta(&file) {
                    let written = file.metadata()?.modified()?;
                    found.orphans.push(Orphan {
                        meta,
                        written,
                        journal: path,
                        _lock: file,
                    });
                }
            } else {
                found.backups.push(path);
            }
        }
        found.orphans.sort_by_key(|o| o.written);
        Ok(found)
    }
}

impl Orphan {
    /// Rebuilds the text as it was at the last completed record.
    ///
    /// # Errors
    /// Fails when the file cannot be read or its full copy is damaged.
    pub fn recover(&self) -> io::Result<Rope> {
        let mut input = BufReader::with_capacity(256 * 1024, File::open(&self.journal)?);
        let mut magic = [0; 8];
        input.read_exact(&mut magic)?;
        read_record(&mut input)?;
        let Some((TEXT, body)) = read_record(&mut input)? else {
            return Err(damaged());
        };
        let body = String::from_utf8(body).map_err(|_| damaged())?;
        let mut builder = RopeBuilder::new();
        builder.append(&body);
        drop(body);
        let mut text = builder.finish();
        while let Ok(Some((EDIT, body))) = read_record(&mut input) {
            if apply_edit(&mut text, &body).is_none() {
                break;
            }
        }
        Ok(text)
    }

    /// Deletes the journal for good.
    ///
    /// # Errors
    /// Fails when the file cannot be deleted.
    pub fn delete(self) -> io::Result<()> {
        fs::remove_file(&self.journal)
    }
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "the journal is damaged")
}

fn apply_edit(text: &mut Rope, body: &[u8]) -> Option<()> {
    let (at, rest) = body.split_first_chunk::<8>()?;
    let (removed, inserted) = rest.split_first_chunk::<8>()?;
    let at = usize::try_from(u64::from_le_bytes(*at)).ok()?;
    let removed = usize::try_from(u64::from_le_bytes(*removed)).ok()?;
    let inserted = std::str::from_utf8(inserted).ok()?;
    let end = at.checked_add(removed).filter(|e| *e <= text.len_chars())?;
    text.remove(at..end);
    text.insert(at, inserted);
    Some(())
}

/// Receives the pieces of a record as they are written.
type Sink<'a> = dyn FnMut(&[u8]) -> io::Result<()> + 'a;

/// A record is a kind, a length, the body and a checksum over all three.
fn write_record(
    out: &mut impl Write,
    kind: u8,
    len: u64,
    body: impl FnOnce(&mut Sink<'_>) -> io::Result<()>,
) -> io::Result<()> {
    let mut hasher = Hasher::default();
    let mut put = |bytes: &[u8]| {
        hasher.update(bytes);
        out.write_all(bytes)
    };
    put(&[kind])?;
    put(&len.to_le_bytes())?;
    body(&mut put)?;
    out.write_all(&hasher.finish().to_le_bytes())
}

/// Reads one record; `None` at the end or at the first damaged record.
fn read_record(input: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0; 9];
    if !fill(input, &mut head)? {
        return Ok(None);
    }
    let mut len = [0; 8];
    len.copy_from_slice(&head[1..]);
    let len = u64::from_le_bytes(len);
    let mut body = Vec::new();
    input.take(len).read_to_end(&mut body)?;
    let mut sum = [0; 8];
    if body.len() as u64 != len || !fill(input, &mut sum)? {
        return Ok(None);
    }
    let mut hasher = Hasher::default();
    hasher.update(&head);
    hasher.update(&body);
    Ok((hasher.finish() == u64::from_le_bytes(sum)).then_some((head[0], body)))
}

fn fill(input: &mut impl Read, buffer: &mut [u8]) -> io::Result<bool> {
    match input.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e),
    }
}

fn read_meta(file: &File) -> io::Result<Meta> {
    let mut input = BufReader::new(file);
    let mut magic = [0; 8];
    input.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(damaged());
    }
    match read_record(&mut input)? {
        Some((META, body)) => decode_meta(&body).ok_or_else(damaged),
        _ => Err(damaged()),
    }
}

fn encode_meta(meta: &Meta) -> Vec<u8> {
    let format = &meta.format;
    let mut out = vec![
        match format.encoding {
            Encoding::Utf8 => 0,
            Encoding::Utf16Le => 1,
            Encoding::Utf16Be => 2,
            Encoding::Latin1 => 3,
        },
        u8::from(format.bom),
        u8::from(format.eol == Eol::CrLf),
        u8::from(format.mixed_eol),
        u8::from(meta.stamp.is_some()),
        u8::from(meta.path.is_some()),
    ];
    out.extend((meta.cursor as u64).to_le_bytes());
    if let Some(stamp) = &meta.stamp {
        let since = stamp.mtime.duration_since(UNIX_EPOCH).unwrap_or_default();
        out.extend(since.as_secs().to_le_bytes());
        out.extend(since.subsec_nanos().to_le_bytes());
        out.extend(stamp.size.to_le_bytes());
        out.extend(stamp.hash.to_le_bytes());
    }
    if let Some(path) = &meta.path {
        out.extend(path.as_os_str().as_bytes());
    }
    out
}

fn decode_meta(body: &[u8]) -> Option<Meta> {
    fn take<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
        let (head, tail) = rest.split_first_chunk::<N>()?;
        *rest = tail;
        Some(*head)
    }
    let rest = &mut &*body;
    let [encoding, bom, crlf, mixed, has_stamp, has_path] = take::<6>(rest)?;
    let cursor = usize::try_from(u64::from_le_bytes(take(rest)?)).ok()?;
    let stamp = if has_stamp == 1 {
        let secs = u64::from_le_bytes(take(rest)?);
        let nanos = u32::from_le_bytes(take(rest)?);
        Some(DiskStamp {
            mtime: UNIX_EPOCH.checked_add(Duration::new(secs, nanos))?,
            size: u64::from_le_bytes(take(rest)?),
            hash: u64::from_le_bytes(take(rest)?),
        })
    } else {
        None
    };
    Some(Meta {
        path: (has_path == 1).then(|| PathBuf::from(OsStr::from_bytes(rest))),
        format: FileFormat {
            encoding: match encoding {
                0 => Encoding::Utf8,
                1 => Encoding::Utf16Le,
                2 => Encoding::Utf16Be,
                3 => Encoding::Latin1,
                _ => return None,
            },
            bom: bom == 1,
            eol: if crlf == 1 { Eol::CrLf } else { Eol::Lf },
            mixed_eol: mixed == 1,
        },
        stamp,
        cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::{Document, EditOp, Selection};
    use proptest::prelude::*;
    use std::os::unix::fs::PermissionsExt;

    type Outcome = Result<(), Box<dyn std::error::Error>>;
    const ID: DocId = DocId(7);

    fn meta() -> Meta {
        Meta {
            path: Some(PathBuf::from(OsStr::from_bytes(b"/tmp/not-utf8-\xFF"))),
            format: FileFormat {
                encoding: Encoding::Utf16Be,
                bom: true,
                eol: Eol::CrLf,
                mixed_eol: true,
            },
            stamp: Some(DiskStamp {
                mtime: UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_789),
                size: 42,
                hash: 99,
            }),
            cursor: 3,
        }
    }

    /// Lets go of the locks, as the end of a process would.
    fn crash(journal: Journal) -> io::Result<Journal> {
        let dir = journal.dir.clone();
        drop(journal);
        Journal::new(dir)
    }

    fn only(journal: &Journal) -> io::Result<Orphan> {
        let mut found = journal.leftovers()?.orphans;
        assert_eq!(found.len(), 1);
        found.pop().ok_or_else(damaged)
    }

    #[test]
    fn recovers_text_edits_and_details() -> Outcome {
        let dir = tempfile::tempdir()?;
        let mut journal = Journal::new(dir.path().join("state"))?;
        let mut doc = Document::new(ID, None, Rope::from_str("hello"));
        assert!(!journal.append(ID, &[])?, "a snapshot has to come first");
        journal.snapshot(ID, &meta(), &doc.text)?;
        doc.selection = Selection::point(5);
        doc.edit(&EditOp::Insert(" wörld".into()));
        doc.edit(&EditOp::DeleteWordLeft);
        doc.undo();
        assert!(journal.append(ID, &doc.unlogged)?);

        let mode = |p: &Path| fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(journal.dir())?, 0o700);
        assert_eq!(mode(&journal.open[&ID].path)?, 0o600);
        assert!(
            journal.leftovers()?.orphans.is_empty(),
            "a journal in use is not an orphan"
        );

        let journal = crash(journal)?;
        let orphan = only(&journal)?;
        assert_eq!(orphan.meta, meta());
        assert_eq!(orphan.recover()?, "hello wörld");
        orphan.delete()?;
        assert!(journal.leftovers()?.orphans.is_empty());
        Ok(())
    }

    #[test]
    fn a_torn_record_loses_only_itself() -> Outcome {
        let dir = tempfile::tempdir()?;
        let mut journal = Journal::new(dir.path().into())?;
        let mut doc = Document::new(ID, None, Rope::from_str(""));
        journal.snapshot(ID, &Meta::default(), &doc.text)?;
        doc.edit(&EditOp::Insert("first".into()));
        journal.append(ID, &std::mem::take(&mut doc.unlogged))?;
        let path = journal.open[&ID].path.clone();
        let good = fs::metadata(&path)?.len();
        doc.edit(&EditOp::Insert(" second".into()));
        journal.append(ID, &std::mem::take(&mut doc.unlogged))?;
        let journal = crash(journal)?;
        let whole = fs::read(&path)?;
        for cut in good..whole.len() as u64 {
            fs::write(&path, &whole[..usize::try_from(cut)?])?;
            assert_eq!(only(&journal)?.recover()?, "first", "cut at {cut}");
        }
        let mut flipped = whole.clone();
        let last = flipped.len() - 12;
        flipped[last] ^= 1;
        fs::write(&path, &flipped)?;
        assert_eq!(only(&journal)?.recover()?, "first");
        fs::write(&path, &whole)?;
        assert_eq!(only(&journal)?.recover()?, "first second");
        Ok(())
    }

    #[test]
    fn removing_and_compacting() -> Outcome {
        let dir = tempfile::tempdir()?;
        let mut journal = Journal::new(dir.path().into())?;
        let big = Change {
            at: 0,
            removed: craft_core::Fragment::Small(String::new()),
            inserted: craft_core::Fragment::from_string("x".repeat(2 << 20)),
        };
        journal.snapshot(ID, &Meta::default(), &Rope::new())?;
        assert!(journal.append(ID, std::slice::from_ref(&big))?);
        assert!(!journal.append(ID, &[big])?, "time for a fresh snapshot");
        journal.remove(ID)?;
        journal.remove(ID)?;
        assert_eq!(fs::read_dir(dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn backups_of_interrupted_saves_are_reported() -> Outcome {
        let dir = tempfile::tempdir()?;
        let journal = Journal::new(dir.path().into())?;
        let backup = dir.path().join("backup-x-notes.txt");
        fs::write(&backup, "original")?;
        fs::write(dir.path().join(".new-cut"), "half")?;
        fs::write(dir.path().join("something else"), "not ours")?;
        assert_eq!(journal.leftovers()?.backups, [backup]);
        assert!(!dir.path().join(".new-cut").exists());
        assert!(dir.path().join("something else").exists());
        Ok(())
    }

    proptest! {
        #[test]
        fn damaged_journals_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
            let dir = tempfile::tempdir()?;
            let mut content = MAGIC.to_vec();
            write_record(&mut content, META, encode_meta(&meta()).len() as u64, |f| {
                f(&encode_meta(&meta()))
            })?;
            content.extend(bytes);
            fs::write(dir.path().join("x.journal"), content)?;
            for orphan in Journal::new(dir.path().into())?.leftovers()?.orphans {
                let _ = orphan.recover();
            }
        }
    }
}
