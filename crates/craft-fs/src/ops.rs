//! Creating, renaming, moving, copying and deleting files and folders.
//!
//! No function here ever replaces an existing name.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{CWD, RenameFlags};
use rustix::io::Errno;
use thiserror::Error;

/// Copying checks for cancel after this many bytes.
const COPY_BLOCK: u64 = 32 << 20;

#[derive(Debug, Error)]
pub enum OpError {
    #[error("“{}” already exists", name(.0))]
    Exists(PathBuf),
    #[error("a folder cannot be put into itself")]
    IntoItself,
    #[error("“{}” is not a file or folder and cannot be copied", name(.0))]
    Special(PathBuf),
    #[error("cancelled")]
    Cancelled,
    #[error("the trash is not available: {0}")]
    Trash(String),
    #[error("“{}”: {}", name(.path), crate::describe(.source))]
    Io { path: PathBuf, source: io::Error },
}

fn name(path: &Path) -> std::borrow::Cow<'_, str> {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
}

/// Attaches the path to an I/O error.
fn at(path: &Path) -> impl FnOnce(io::Error) -> OpError {
    move |source| {
        if source.kind() == io::ErrorKind::AlreadyExists {
            OpError::Exists(path.to_path_buf())
        } else {
            OpError::Io {
                path: path.to_path_buf(),
                source,
            }
        }
    }
}

/// Whether anything, even a broken link, has this name.
#[must_use]
pub fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Creates an empty file, and its parent folders when they are missing.
///
/// # Errors
/// Fails when the name is taken or the disk refuses.
pub fn create_file(path: &Path) -> Result<(), OpError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(at(dir))?;
    }
    File::create_new(path).map_err(at(path)).map(drop)
}

/// Creates a folder, and its parents when they are missing.
///
/// # Errors
/// Fails when the name is taken or the disk refuses.
pub fn create_dir(path: &Path) -> Result<(), OpError> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(at(dir))?;
    }
    fs::create_dir(path).map_err(at(path))
}

/// Renames without ever replacing `to`.
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    match rustix::fs::renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // This file system lacks the atomic check, so look first.
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            if exists(to) {
                Err(io::ErrorKind::AlreadyExists.into())
            } else {
                fs::rename(from, to)
            }
        }
        other => other.map_err(io::Error::from),
    }
}

/// Renames or moves, also between file systems.
///
/// # Errors
/// Fails when the target exists; the source is then untouched.
pub fn rename(from: &Path, to: &Path, cancel: &AtomicBool) -> Result<(), OpError> {
    if to.starts_with(from) && to != from {
        return Err(OpError::IntoItself);
    }
    match rename_new(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_tree(from, to, cancel, true)?;
            // Only now is a complete copy in place.
            delete_forever(from)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err(OpError::Exists(to.to_path_buf()))
        }
        other => other.map_err(at(from)),
    }
}

/// Copies a file or a folder with everything in it.
///
/// The copy is built under a temporary name, so a cancelled or failed copy
/// never leaves half a folder behind.
///
/// # Errors
/// Fails when the target exists or something cannot be read.
pub fn copy(from: &Path, to: &Path, cancel: &AtomicBool) -> Result<(), OpError> {
    copy_tree(from, to, cancel, false)
}

fn copy_tree(from: &Path, to: &Path, cancel: &AtomicBool, times: bool) -> Result<(), OpError> {
    if to.starts_with(from) {
        return Err(if to == from {
            OpError::Exists(to.to_path_buf())
        } else {
            OpError::IntoItself
        });
    }
    if exists(to) {
        return Err(OpError::Exists(to.to_path_buf()));
    }
    let dir = to.parent().unwrap_or(Path::new("."));
    let staging = tempfile::Builder::new()
        .prefix(".craft-")
        .suffix(".tmp")
        .tempdir_in(dir)
        .map_err(at(dir))?;
    let staged = staging.path().join("copy");
    copy_entry(from, &staged, cancel, times)?;
    rename_new(&staged, to).map_err(at(to))
}

fn copy_entry(from: &Path, to: &Path, cancel: &AtomicBool, times: bool) -> Result<(), OpError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(OpError::Cancelled);
    }
    let meta = fs::symlink_metadata(from).map_err(at(from))?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        let link = fs::read_link(from).map_err(at(from))?;
        return symlink(link, to).map_err(at(to));
    }
    if kind.is_dir() {
        fs::create_dir(to).map_err(at(to))?;
        for entry in fs::read_dir(from).map_err(at(from))? {
            let entry = entry.map_err(at(from))?;
            copy_entry(&entry.path(), &to.join(entry.file_name()), cancel, times)?;
        }
    } else if kind.is_file() {
        copy_contents(from, to, cancel)?;
    } else {
        return Err(OpError::Special(from.to_path_buf()));
    }
    keep_details(to, &meta, times).map_err(at(to))
}

fn copy_contents(from: &Path, to: &Path, cancel: &AtomicBool) -> Result<(), OpError> {
    let source = File::open(from).map_err(at(from))?;
    let mut target = File::create_new(to).map_err(at(to))?;
    loop {
        // `io::copy` lets the kernel copy, or share blocks where it can.
        let copied = io::copy(&mut io::Read::take(&source, COPY_BLOCK), &mut target);
        if copied.map_err(at(from))? == 0 {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(OpError::Cancelled);
        }
    }
    target.flush().map_err(at(to))?;
    target.sync_all().map_err(at(to))
}

fn keep_details(to: &Path, meta: &Metadata, times: bool) -> io::Result<()> {
    if times && let Ok(modified) = meta.modified() {
        File::open(to)?.set_modified(modified)?;
    }
    fs::set_permissions(to, meta.permissions())
}

/// The first free name for a copy of `path`: `a copy.txt`, `a copy 2.txt`…
#[must_use]
pub fn copy_name(path: &Path) -> PathBuf {
    let folder = fs::symlink_metadata(path).is_ok_and(|m| m.is_dir());
    let (stem, extension) = if folder {
        (path.file_name(), None)
    } else {
        (path.file_stem(), path.extension())
    };
    let stem = stem.unwrap_or(OsStr::new("file"));
    (1..)
        .map(|n| {
            let mut file = OsString::from(stem);
            file.push(" copy");
            if n > 1 {
                file.push(format!(" {n}"));
            }
            if let Some(extension) = extension {
                file.push(".");
                file.push(extension);
            }
            path.with_file_name(file)
        })
        .find(|candidate| !exists(candidate))
        .unwrap_or_else(|| path.to_path_buf())
}

/// Moves something to the system trash.
///
/// # Errors
/// Fails when there is no trash for this place; nothing is deleted then.
pub fn trash(path: &Path) -> Result<(), OpError> {
    trash::delete(path).map_err(|e| {
        OpError::Trash(match e {
            trash::Error::FileSystem { source, .. } => crate::describe(&source),
            trash::Error::Os { description, .. } | trash::Error::Unknown { description } => {
                description
            }
            trash::Error::CouldNotAccess { target } => format!("cannot access {target}"),
            other => other.to_string(),
        })
    })
}

/// Deletes something for good. Links are deleted, never what they point to.
///
/// # Errors
/// Fails when the disk refuses; part of a folder may be gone by then.
pub fn delete_forever(path: &Path) -> Result<(), OpError> {
    let meta = fs::symlink_metadata(path).map_err(at(path))?;
    if meta.is_dir() {
        fs::remove_dir_all(path).map_err(at(path))
    } else {
        fs::remove_file(path).map_err(at(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    type Outcome = Result<(), Box<dyn std::error::Error>>;
    static GO: AtomicBool = AtomicBool::new(false);

    #[test]
    fn creating_never_replaces() -> Outcome {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("a/b/c.txt");
        create_file(&file)?;
        fs::write(&file, "x")?;
        assert!(matches!(create_file(&file), Err(OpError::Exists(_))));
        assert!(matches!(create_dir(&file), Err(OpError::Exists(_))));
        assert_eq!(fs::read_to_string(&file)?, "x");
        Ok(())
    }

    #[test]
    fn renaming_never_replaces() -> Outcome {
        let dir = tempfile::tempdir()?;
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a")?;
        fs::write(&b, "b")?;
        assert!(matches!(rename(&a, &b, &GO), Err(OpError::Exists(_))));
        assert_eq!(fs::read_to_string(&b)?, "b");
        rename(&a, &dir.path().join("c"), &GO)?;
        assert!(!a.exists());
        Ok(())
    }

    #[test]
    fn a_folder_does_not_go_into_itself() -> Outcome {
        let dir = tempfile::tempdir()?;
        let a = dir.path().join("a");
        fs::create_dir(&a)?;
        let inside = a.join("b");
        assert!(matches!(rename(&a, &inside, &GO), Err(OpError::IntoItself)));
        assert!(matches!(copy(&a, &inside, &GO), Err(OpError::IntoItself)));
        assert!(a.exists());
        Ok(())
    }

    #[test]
    fn copies_whole_folders() -> Outcome {
        let dir = tempfile::tempdir()?;
        let from = dir.path().join("from");
        fs::create_dir_all(from.join("sub"))?;
        fs::write(from.join("sub/run.sh"), "echo")?;
        fs::set_permissions(from.join("sub/run.sh"), fs::Permissions::from_mode(0o750))?;
        fs::set_permissions(from.join("sub"), fs::Permissions::from_mode(0o555))?;
        symlink("nowhere", from.join("link"))?;
        let to = dir.path().join("to");
        copy(&from, &to, &GO)?;
        assert_eq!(fs::read_to_string(to.join("sub/run.sh"))?, "echo");
        assert_eq!(fs::read_link(to.join("link"))?, Path::new("nowhere"));
        let mode = |p: PathBuf| fs::metadata(p).map(|m| m.permissions().mode() & 0o777);
        assert_eq!(mode(to.join("sub/run.sh"))?, 0o750);
        assert_eq!(mode(to.join("sub"))?, 0o555);
        assert!(matches!(copy(&from, &to, &GO), Err(OpError::Exists(_))));
        for sub in [from.join("sub"), to.join("sub")] {
            fs::set_permissions(sub, fs::Permissions::from_mode(0o755))?;
        }
        assert_eq!(fs::read_dir(dir.path())?.count(), 2, "nothing left over");
        Ok(())
    }

    #[test]
    fn a_failed_copy_leaves_nothing() -> Outcome {
        let dir = tempfile::tempdir()?;
        let from = dir.path().join("from");
        fs::create_dir(&from)?;
        fs::write(from.join("a"), "a")?;
        let _socket = std::os::unix::net::UnixListener::bind(from.join("socket"))?;
        let to = dir.path().join("to");
        assert!(matches!(copy(&from, &to, &GO), Err(OpError::Special(_))));
        let stop = AtomicBool::new(true);
        assert!(matches!(copy(&from, &to, &stop), Err(OpError::Cancelled)));
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn copy_names_are_free() -> Outcome {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("a.tar.gz");
        fs::write(&file, "")?;
        assert_eq!(copy_name(&file), dir.path().join("a.tar copy.gz"));
        fs::write(copy_name(&file), "")?;
        assert_eq!(copy_name(&file), dir.path().join("a.tar copy 2.gz"));
        let folder = dir.path().join("v1.2");
        fs::create_dir(&folder)?;
        assert_eq!(copy_name(&folder), dir.path().join("v1.2 copy"));
        Ok(())
    }

    #[test]
    fn deleting_a_link_keeps_its_target() -> Outcome {
        let dir = tempfile::tempdir()?;
        let target = dir.path().join("target");
        fs::create_dir(&target)?;
        fs::write(target.join("keep"), "")?;
        let link = dir.path().join("link");
        symlink(&target, &link)?;
        delete_forever(&link)?;
        assert!(target.join("keep").exists());
        delete_forever(&target)?;
        assert!(!target.exists());
        Ok(())
    }
}
