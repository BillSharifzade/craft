//! Notifications about changes made by other programs.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use notify::event::{EventKind, ModifyKind};
use notify::{Config, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher as _};

/// Something changed on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FsChange {
    pub paths: Vec<PathBuf>,
    /// Names appeared or disappeared, not just contents.
    pub names: bool,
    /// Notifications were lost; everything has to be looked at again.
    pub all: bool,
}

/// Watches single folders, never whole trees.
#[derive(Debug)]
pub struct Watcher {
    inner: RecommendedWatcher,
    folders: HashSet<PathBuf>,
}

impl Watcher {
    /// Starts watching nothing; changes go to `on_change`.
    ///
    /// # Errors
    /// Fails when the system has no watches left to give.
    pub fn new(on_change: impl Fn(FsChange) + Send + 'static) -> Result<Self, String> {
        let kinds = EventKindMask::CREATE
            | EventKindMask::REMOVE
            | EventKindMask::MODIFY_NAME
            | EventKindMask::MODIFY_DATA;
        let handler = move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else {
                on_change(FsChange {
                    paths: Vec::new(),
                    names: true,
                    all: true,
                });
                return;
            };
            let all = event.need_rescan();
            let names = !matches!(event.kind, EventKind::Modify(ModifyKind::Data(_)));
            if all || !event.paths.is_empty() {
                on_change(FsChange {
                    paths: event.paths,
                    names,
                    all,
                });
            }
        };
        let config = Config::default().with_event_kinds(kinds);
        let inner = RecommendedWatcher::new(handler, config).map_err(|e| e.to_string())?;
        Ok(Self {
            inner,
            folders: HashSet::new(),
        })
    }

    /// Watches exactly `wanted`. Returns the first problem, if there was one.
    pub fn set(&mut self, wanted: &HashSet<PathBuf>) -> Option<String> {
        let gone: Vec<PathBuf> = self.folders.difference(wanted).cloned().collect();
        for folder in gone {
            // Fails when the folder was deleted; its watch is gone then too.
            let _ = self.inner.unwatch(&folder);
            self.folders.remove(&folder);
        }
        let mut problem = None;
        for folder in wanted {
            if self.folders.contains(folder) {
                continue;
            }
            match self.inner.watch(folder, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.folders.insert(folder.clone());
                }
                Err(e) if problem.is_none() && folder.is_dir() => problem = Some(e.to_string()),
                Err(_) => {}
            }
        }
        problem
    }

    /// Starts over with a watched folder that was itself moved, deleted or
    /// replaced; the old watch would follow the old folder. Returns whether
    /// this was a watched folder.
    pub fn renew(&mut self, folder: &Path) -> bool {
        if !self.folders.remove(folder) {
            return false;
        }
        let _ = self.inner.unwatch(folder);
        if self
            .inner
            .watch(folder, RecursiveMode::NonRecursive)
            .is_ok()
        {
            self.folders.insert(folder.to_path_buf());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn reports_names_and_contents() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let (tx, rx) = mpsc::channel();
        let mut watcher = Watcher::new(move |change| drop(tx.send(change)))?;
        let wanted = HashSet::from([dir.path().to_path_buf()]);
        assert_eq!(watcher.set(&wanted), None);
        assert_eq!(watcher.set(&wanted), None);

        let file = dir.path().join("f");
        fs::write(&file, "x")?;
        let mut names = false;
        let mut contents = false;
        while !(names && contents) {
            let change = rx.recv_timeout(Duration::from_secs(5))?;
            assert_eq!(change.paths, [file.as_path()]);
            names |= change.names;
            contents |= !change.names;
        }
        // Reading must not cause events, or reloading would feed itself.
        while rx.recv_timeout(Duration::from_millis(50)).is_ok() {}
        fs::read(&file)?;
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        watcher.set(&HashSet::new());
        fs::write(&file, "y")?;
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        Ok(())
    }
}
