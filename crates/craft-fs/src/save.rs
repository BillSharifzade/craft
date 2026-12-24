//! Saving a file so that no interruption can destroy it.

use std::ffi::OsStr;
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, BufWriter, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use craft_core::hash::Hasher;
use craft_core::{DiskStamp, FileFormat, Rope};
use rustix::fs::{Access, Gid, Uid, XattrFlags};
use tempfile::NamedTempFile;
use thiserror::Error;

use crate::load::{DiskState, compare, encode, hash_file, unencodable};

/// What the caller believes is on disk.
#[derive(Clone, Copy, Debug)]
pub enum Expect {
    /// The file as it was last read or written.
    Stamp(DiskStamp),
    /// No file with this name.
    Missing,
    /// The user agreed to replace whatever is there.
    Anything,
}

#[derive(Debug, Error)]
pub enum SaveError {
    #[error("the file changed on disk")]
    Changed,
    #[error("a file with this name already exists")]
    Exists,
    #[error("“{0}” cannot be stored in {1}")]
    Unencodable(char, &'static str),
    #[error("not a regular file")]
    NotAFile,
    /// The file has to be written in place, and no backup folder was given.
    #[error("the file can only be written in place")]
    NeedsInPlace,
    #[error("{}", crate::describe(.0))]
    Io(#[from] io::Error),
    #[error("writing failed ({}); the original is kept at {}", crate::describe(.source), .backup.display())]
    Damaged { source: io::Error, backup: PathBuf },
}

/// Writes through while hashing and counting.
struct Hashing<W> {
    out: W,
    hasher: Hasher,
    size: u64,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.out.write(bytes)?;
        self.hasher.update(&bytes[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Encodes into `file`; returns the size and hash of what was written.
fn write_text(file: &File, text: &Rope, format: FileFormat) -> io::Result<(u64, u64)> {
    let mut out = BufWriter::with_capacity(
        256 * 1024,
        Hashing {
            out: file,
            hasher: Hasher::default(),
            size: 0,
        },
    );
    encode(text, format, &mut out)?;
    let hashing = out.into_inner().map_err(io::IntoInnerError::into_error)?;
    Ok((hashing.size, hashing.hasher.finish()))
}

/// Follows symbolic links to the file that would be written.
///
/// # Errors
/// Fails on a loop of links or when a link cannot be read.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::read_link(&path) {
            Ok(link) => {
                let dir = path.parent().unwrap_or(Path::new("/"));
                path = dir.join(link);
            }
            // Not a link, or nothing there yet.
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::InvalidInput | io::ErrorKind::NotFound
                ) =>
            {
                return Ok(path);
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

/// Saves `text` to `path`.
///
/// The new contents go to a temporary file that is flushed and then renamed
/// over the original, so at every moment one complete version exists. When
/// a rename would change the owner or break a hard link, the original is
/// copied to `backup_dir` first and the file is written in place. Without a
/// `backup_dir` that case is refused with [`SaveError::NeedsInPlace`], so the
/// caller can put the new text somewhere safe before trying again.
///
/// # Errors
/// On any error the original file is intact, except for
/// [`SaveError::Damaged`], which says where the original is kept.
pub fn save(
    path: &Path,
    text: &Rope,
    format: FileFormat,
    expect: Expect,
    backup_dir: Option<&Path>,
) -> Result<DiskStamp, SaveError> {
    if let Some(c) = unencodable(text, format.encoding) {
        return Err(SaveError::Unencodable(c, format.encoding.name()));
    }
    let target = resolve(path)?;
    let meta = match fs::metadata(&target) {
        Ok(meta) => meta,
        // Also after a file was deleted: there is nothing to overwrite.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return create(&target, text, format);
        }
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() {
        return Err(SaveError::NotAFile);
    }
    match expect {
        Expect::Anything => {}
        Expect::Missing => return Err(SaveError::Exists),
        Expect::Stamp(stamp) => {
            if matches!(compare(&target, &stamp)?, DiskState::Changed(_)) {
                return Err(SaveError::Changed);
            }
        }
    }
    // A rename only needs a writable folder, so ask about the file itself.
    rustix::fs::access(&target, Access::WRITE_OK).map_err(io::Error::from)?;

    match prepare(&target, &meta, text, format)? {
        Some((temp, stamp)) => {
            // Close the gap between the first check and the rename.
            let now = fs::metadata(&target)?;
            let same = now.ino() == meta.ino()
                && now.len() == meta.len()
                && now.modified()? == meta.modified()?;
            if !same {
                return Err(SaveError::Changed);
            }
            temp.persist(&target).map_err(|e| e.error)?;
            sync_parent(&target);
            Ok(stamp)
        }
        None => match backup_dir {
            Some(dir) => write_in_place(&target, text, format, dir),
            None => Err(SaveError::NeedsInPlace),
        },
    }
}

fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Makes a rename durable. Some file systems cannot do this; the rename has
/// already happened, so that is not an error worth reporting.
pub(crate) fn sync_parent(path: &Path) {
    let _ = File::open(parent(path)).and_then(|dir| dir.sync_all());
}

fn temp_in(dir: &Path, mode: u32) -> io::Result<NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".craft-")
        .suffix(".tmp")
        .permissions(Permissions::from_mode(mode))
        .tempfile_in(dir)
}

fn stamp_of(file: &File, (size, hash): (u64, u64)) -> io::Result<DiskStamp> {
    Ok(DiskStamp {
        mtime: file.metadata()?.modified()?,
        size,
        hash,
    })
}

fn create(target: &Path, text: &Rope, format: FileFormat) -> Result<DiskStamp, SaveError> {
    // The mode is masked by the umask, like for any new file.
    let temp = temp_in(parent(target), 0o666)?;
    let written = write_text(temp.as_file(), text, format)?;
    temp.as_file().sync_all()?;
    let stamp = stamp_of(temp.as_file(), written)?;
    match temp.persist_noclobber(target) {
        Ok(_) => {}
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => return Err(SaveError::Exists),
        Err(e) => return Err(e.error.into()),
    }
    sync_parent(target);
    Ok(stamp)
}

/// Writes a complete replacement next to the original.
///
/// Returns `None` when renaming it would lose something about the original:
/// its hard links, owner, access lists or attributes.
fn prepare(
    target: &Path,
    meta: &Metadata,
    text: &Rope,
    format: FileFormat,
) -> Result<Option<(NamedTempFile, DiskStamp)>, SaveError> {
    if meta.nlink() > 1 {
        return Ok(None);
    }
    let temp = match temp_in(parent(target), 0o600) {
        Ok(temp) => temp,
        // The folder is read-only but the file is not.
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let file = temp.as_file();
    let own = file.metadata()?;
    if (own.uid(), own.gid()) != (meta.uid(), meta.gid()) {
        let owner = Some(Uid::from_raw(meta.uid()));
        let group = Some(Gid::from_raw(meta.gid()));
        if rustix::fs::fchown(file, owner, group).is_err() {
            return Ok(None);
        }
    }
    let written = write_text(file, text, format)?;
    if copy_attributes(target, file).is_err() {
        return Ok(None);
    }
    file.set_permissions(meta.permissions())?;
    file.sync_all()?;
    let stamp = stamp_of(file, written)?;
    Ok(Some((temp, stamp)))
}

/// Copies extended attributes, which also hold access control lists.
fn copy_attributes(from: &Path, to: &File) -> io::Result<()> {
    let needed = match rustix::fs::listxattr_query(from) {
        Ok(0) | Err(rustix::io::Errno::NOTSUP) => return Ok(()),
        Ok(needed) => needed,
        Err(e) => return Err(e.into()),
    };
    let mut names = vec![0u8; needed];
    let len = rustix::fs::listxattr(from, &mut names[..])?;
    for name in names[..len].split(|b| *b == 0).filter(|n| !n.is_empty()) {
        let name = OsStr::from_bytes(name);
        let needed = rustix::fs::getxattr_query(from, name)?;
        let mut value = vec![0u8; needed];
        if needed > 0 {
            let len = rustix::fs::getxattr(from, name, &mut value[..])?;
            value.truncate(len);
        }
        rustix::fs::fsetxattr(to, name, &value, XattrFlags::empty())?;
    }
    Ok(())
}

/// Prefix of the copies kept while a file is written in place.
pub const BACKUP_PREFIX: &str = "backup-";

fn write_in_place(
    target: &Path,
    text: &Rope,
    format: FileFormat,
    backup_dir: &Path,
) -> Result<DiskStamp, SaveError> {
    let mut original = File::open(target)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let mut backup = tempfile::Builder::new()
        .prefix(BACKUP_PREFIX)
        .suffix(&format!("-{name}"))
        .tempfile_in(backup_dir)?;
    // Held while writing, so another craft knows this one is still at work.
    backup.as_file().lock()?;
    io::copy(&mut original, backup.as_file_mut())?;
    backup.as_file().sync_all()?;
    sync_parent(backup.path());

    let result = overwrite(target, |file| {
        let written = write_text(file, text, format)?;
        file.set_len(written.0)?;
        Ok(written)
    });
    match result {
        Ok(stamp) => {
            backup.close()?;
            Ok(stamp)
        }
        Err(source) => {
            // Put the original back; only if that fails too is it damaged.
            let restored = backup.as_file_mut().rewind().and_then(|()| {
                let mut copy = backup.reopen()?;
                overwrite(target, |file| {
                    let mut out = Hashing {
                        out: file,
                        hasher: Hasher::default(),
                        size: 0,
                    };
                    io::copy(&mut copy, &mut out)?;
                    let written = (out.size, out.hasher.finish());
                    file.set_len(written.0)?;
                    Ok(written)
                })
            });
            if restored.is_ok() {
                return Err(source.into());
            }
            let kept = backup.path().to_path_buf();
            backup.disable_cleanup(true);
            Err(SaveError::Damaged {
                source,
                backup: kept,
            })
        }
    }
}

/// Writes over an existing file, flushes it and reads it back to verify.
fn overwrite(
    target: &Path,
    write: impl FnOnce(&File) -> io::Result<(u64, u64)>,
) -> io::Result<DiskStamp> {
    let file = File::options().read(true).write(true).open(target)?;
    let written = write(&file)?;
    file.sync_all()?;
    let mut check = File::open(target)?;
    if hash_file(&mut check)? != written.1 {
        return Err(io::Error::other(
            "the file did not read back as it was written",
        ));
    }
    stamp_of(&file, written)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::Encoding;
    use std::os::unix::fs::symlink;

    type Outcome = Result<(), Box<dyn std::error::Error>>;

    struct Place {
        dir: tempfile::TempDir,
        state: tempfile::TempDir,
    }

    impl Place {
        fn new() -> io::Result<Self> {
            Ok(Self {
                dir: tempfile::tempdir()?,
                state: tempfile::tempdir()?,
            })
        }

        fn file(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn save(&self, name: &str, text: &str, expect: Expect) -> Result<DiskStamp, SaveError> {
            save(
                &self.file(name),
                &Rope::from_str(text),
                FileFormat::default(),
                expect,
                Some(self.state.path()),
            )
        }

        fn leftovers(&self) -> io::Result<usize> {
            let temp = |e: &io::Result<fs::DirEntry>| {
                e.as_ref()
                    .is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            };
            Ok(fs::read_dir(self.dir.path())?.filter(temp).count()
                + fs::read_dir(self.state.path())?.count())
        }
    }

    #[test]
    fn saves_and_reports_what_is_on_disk() -> Outcome {
        let place = Place::new()?;
        let stamp = place.save("new.txt", "one", Expect::Missing)?;
        assert_eq!(fs::read_to_string(place.file("new.txt"))?, "one");
        assert_eq!(compare(&place.file("new.txt"), &stamp)?, DiskState::Same);
        let stamp = place.save("new.txt", "two", Expect::Stamp(stamp))?;
        assert_eq!(fs::read_to_string(place.file("new.txt"))?, "two");
        assert_eq!(compare(&place.file("new.txt"), &stamp)?, DiskState::Same);
        assert_eq!(place.leftovers()?, 0);
        Ok(())
    }

    #[test]
    fn never_overwrites_silently() -> Outcome {
        let place = Place::new()?;
        let stamp = place.save("f", "mine", Expect::Missing)?;
        fs::write(place.file("f"), "theirs, longer")?;
        let result = place.save("f", "mine again", Expect::Stamp(stamp));
        assert!(matches!(result, Err(SaveError::Changed)));
        let result = place.save("f", "x", Expect::Missing);
        assert!(matches!(result, Err(SaveError::Exists)));
        assert_eq!(fs::read_to_string(place.file("f"))?, "theirs, longer");
        place.save("f", "agreed", Expect::Anything)?;
        assert_eq!(fs::read_to_string(place.file("f"))?, "agreed");
        Ok(())
    }

    #[test]
    fn a_touched_file_is_not_a_changed_file() -> Outcome {
        let place = Place::new()?;
        let stamp = place.save("f", "same", Expect::Missing)?;
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(place.file("f"), "same")?;
        assert!(matches!(
            compare(&place.file("f"), &stamp)?,
            DiskState::Touched(_)
        ));
        place.save("f", "next", Expect::Stamp(stamp))?;
        Ok(())
    }

    #[test]
    fn a_deleted_file_is_written_again() -> Outcome {
        let place = Place::new()?;
        let stamp = place.save("f", "a", Expect::Missing)?;
        fs::remove_file(place.file("f"))?;
        place.save("f", "b", Expect::Stamp(stamp))?;
        assert_eq!(fs::read_to_string(place.file("f"))?, "b");
        Ok(())
    }

    #[test]
    fn keeps_permissions_and_symlinks() -> Outcome {
        let place = Place::new()?;
        fs::write(place.file("real"), "a")?;
        fs::set_permissions(place.file("real"), Permissions::from_mode(0o751))?;
        symlink("real", place.file("link"))?;
        place.save("link", "b", Expect::Anything)?;
        assert!(fs::symlink_metadata(place.file("link"))?.is_symlink());
        assert_eq!(fs::read_to_string(place.file("real"))?, "b");
        let mode = fs::metadata(place.file("real"))?.permissions().mode();
        assert_eq!(mode & 0o777, 0o751);

        symlink("later", place.file("dangling"))?;
        place.save("dangling", "c", Expect::Missing)?;
        assert_eq!(fs::read_to_string(place.file("later"))?, "c");

        symlink("loop", place.file("loop"))?;
        assert!(place.save("loop", "d", Expect::Anything).is_err());
        Ok(())
    }

    #[test]
    fn keeps_hard_links() -> Outcome {
        let place = Place::new()?;
        fs::write(place.file("a"), "a much longer original text")?;
        fs::hard_link(place.file("a"), place.file("b"))?;
        let stamp = place.save("a", "short", Expect::Anything)?;
        assert_eq!(fs::read_to_string(place.file("b"))?, "short");
        assert_eq!(fs::metadata(place.file("a"))?.nlink(), 2);
        assert_eq!(compare(&place.file("b"), &stamp)?, DiskState::Same);
        assert_eq!(place.leftovers()?, 0, "the backup is removed");
        Ok(())
    }

    #[test]
    fn keeps_extended_attributes() -> Outcome {
        let place = Place::new()?;
        fs::write(place.file("f"), "a")?;
        let flags = XattrFlags::empty();
        match rustix::fs::setxattr(place.file("f"), "user.note", b"kept", flags) {
            // This file system has no attributes to lose.
            Err(rustix::io::Errno::NOTSUP) => return Ok(()),
            other => other?,
        }
        place.save("f", "b", Expect::Anything)?;
        let mut value = [0u8; 16];
        let len = rustix::fs::getxattr(place.file("f"), "user.note", &mut value[..])?;
        assert_eq!(&value[..len], b"kept");
        Ok(())
    }

    #[test]
    fn a_read_only_file_is_refused() -> Outcome {
        let place = Place::new()?;
        fs::write(place.file("f"), "a")?;
        fs::set_permissions(place.file("f"), Permissions::from_mode(0o444))?;
        if File::options().write(true).open(place.file("f")).is_ok() {
            return Ok(()); // running as root, which ignores the mode
        }
        let result = place.save("f", "b", Expect::Anything);
        assert!(
            matches!(&result, Err(SaveError::Io(e)) if e.kind() == io::ErrorKind::PermissionDenied)
        );
        assert_eq!(fs::read_to_string(place.file("f"))?, "a");
        Ok(())
    }

    #[test]
    fn writes_in_place_when_the_folder_is_read_only() -> Outcome {
        let place = Place::new()?;
        fs::write(place.file("f"), "a")?;
        fs::set_permissions(place.dir.path(), Permissions::from_mode(0o555))?;
        let result = place.save("f", "b", Expect::Anything);
        fs::set_permissions(place.dir.path(), Permissions::from_mode(0o755))?;
        result?;
        assert_eq!(fs::read_to_string(place.file("f"))?, "b");
        Ok(())
    }

    #[test]
    fn what_cannot_be_encoded_leaves_the_file_alone() -> Outcome {
        let place = Place::new()?;
        fs::write(place.file("f"), b"caf\xE9")?;
        let format = FileFormat {
            encoding: Encoding::Latin1,
            ..FileFormat::default()
        };
        let result = save(
            &place.file("f"),
            &Rope::from_str("кофе"),
            format,
            Expect::Anything,
            Some(place.state.path()),
        );
        assert!(matches!(result, Err(SaveError::Unencodable('к', _))));
        assert_eq!(fs::read(place.file("f"))?, b"caf\xE9");
        Ok(())
    }
}
