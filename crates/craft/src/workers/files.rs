//! Runs file operations one after another.

use std::path::{Path, PathBuf};

use craft_fs::ops::{self, OpError};
use crossbeam_channel::{Receiver, Sender};

use super::{Cancel, Event, WorkerResult, guarded};
use crate::command::{Clash, FileOp};

#[derive(Debug)]
pub enum Task {
    Run { id: u64, op: FileOp, cancel: Cancel },
    Stop,
}

pub fn run(tasks: &Receiver<Task>, events: &Sender<Event>) {
    while let Ok(Task::Run { id, op, cancel }) = tasks.recv() {
        let result = guarded(|| perform(op, &cancel)).unwrap_or_else(|e| {
            Err(OpError::Io {
                path: PathBuf::new(),
                source: std::io::Error::other(e),
            })
        });
        let _ = events.send(Event::Worker(WorkerResult::FilesDone { id, result }));
    }
}

/// Does the work and returns the path that is of interest afterwards.
fn perform(op: FileOp, cancel: &Cancel) -> Result<PathBuf, OpError> {
    match op {
        FileOp::CreateFile(path) => ops::create_file(&path).map(|()| path),
        FileOp::CreateDir(path) => ops::create_dir(&path).map(|()| path),
        FileOp::Trash(path) => ops::trash(&path).map(|()| path),
        FileOp::Delete(path) => ops::delete_forever(&path).map(|()| path),
        FileOp::Move { from, to, clash } => {
            transfer(&from, to, clash, |from, to| ops::rename(from, to, cancel))
        }
        FileOp::Copy { from, to, clash } => {
            transfer(&from, to, clash, |from, to| ops::copy(from, to, cancel))
        }
    }
}

fn transfer(
    from: &Path,
    to: PathBuf,
    clash: Clash,
    work: impl FnOnce(&Path, &Path) -> Result<(), OpError>,
) -> Result<PathBuf, OpError> {
    let to = match clash {
        Clash::KeepBoth if ops::exists(&to) => ops::copy_name(&to),
        Clash::Replace if ops::exists(&to) => {
            // Checked before anything is thrown away: the source must exist
            // and must not be part of what it replaces, or the other way
            // around.
            if from.starts_with(&to) || to.starts_with(from) {
                return Err(OpError::IntoItself);
            }
            if !ops::exists(from) {
                return Err(OpError::Io {
                    path: from.to_path_buf(),
                    source: std::io::ErrorKind::NotFound.into(),
                });
            }
            ops::trash(&to)?;
            to
        }
        _ => to,
    };
    work(from, &to).map(|()| to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn replacing_never_loses_the_source() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let outer = dir.path().join("a");
        let inner = outer.join("a");
        fs::create_dir_all(&inner)?;
        fs::write(inner.join("file"), "text")?;
        let cancel = Cancel::default();
        let replace = |from: &Path, to: &Path| {
            let op = FileOp::Move {
                from: from.into(),
                to: to.into(),
                clash: Clash::Replace,
            };
            perform(op, &cancel)
        };
        assert!(matches!(replace(&inner, &outer), Err(OpError::IntoItself)));
        assert!(matches!(replace(&outer, &inner), Err(OpError::IntoItself)));
        let missing = dir.path().join("missing");
        assert!(matches!(replace(&missing, &outer), Err(OpError::Io { .. })));
        assert_eq!(fs::read_to_string(inner.join("file"))?, "text");
        Ok(())
    }

    #[test]
    fn keeping_both_finds_a_free_name() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let (from, to) = (dir.path().join("x/a.txt"), dir.path().join("a.txt"));
        fs::create_dir(dir.path().join("x"))?;
        fs::write(&from, "new")?;
        fs::write(&to, "old")?;
        let op = FileOp::Copy {
            from,
            to: to.clone(),
            clash: Clash::KeepBoth,
        };
        let made = perform(op, &Cancel::default())?;
        assert_eq!(made, dir.path().join("a copy.txt"));
        assert_eq!(fs::read_to_string(made)?, "new");
        assert_eq!(fs::read_to_string(to)?, "old");
        Ok(())
    }
}
