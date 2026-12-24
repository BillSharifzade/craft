//! Turns raw file system notifications into calm, useful news.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use craft_fs::save::resolve;
use craft_fs::watch::{FsChange, Watcher};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};

use super::{Event, WorkerResult};

/// News is collected this long, so a build or a checkout that touches
/// thousands of files does not flood the main thread.
const COLLECT: Duration = Duration::from_millis(60);

/// What changed, reduced to what craft shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct News {
    /// Folders whose list of names changed.
    pub folders: HashSet<PathBuf>,
    /// Open files that were written, replaced or removed.
    pub files: HashSet<PathBuf>,
    /// Notifications were lost; everything has to be looked at again.
    pub all: bool,
}

#[derive(Debug)]
pub enum Task {
    Watch {
        folders: HashSet<PathBuf>,
        files: HashSet<PathBuf>,
    },
    Change(FsChange),
}

pub fn run(tasks: &Receiver<Task>, own: Sender<Task>, events: &Sender<Event>) {
    let started = Watcher::new(move |change| {
        let _ = own.send(Task::Change(change));
    });
    let tell = |problem: &str| {
        let text = format!("changes on disk are not noticed: {problem}");
        let _ = events.send(Event::Worker(WorkerResult::Problem(text)));
    };
    let mut watcher = match started {
        Ok(watcher) => watcher,
        Err(e) => return tell(&e),
    };
    // Real paths of the open files, and the names they are open under.
    let mut files: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut known: HashSet<PathBuf> = HashSet::new();
    let mut shown: HashSet<PathBuf> = HashSet::new();
    let mut news = News::default();
    let mut due: Option<Instant> = None;
    loop {
        let task = match due {
            Some(due) => tasks.recv_deadline(due),
            None => tasks.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match task {
            Ok(Task::Watch {
                folders,
                files: open,
            }) => {
                // Something may have happened before this was in place, so
                // everything new is looked at once more.
                news.files.extend(open.difference(&known).cloned());
                news.folders.extend(folders.difference(&shown).cloned());
                files.clear();
                for path in &open {
                    for real in [Some(path.clone()), resolve(path).ok()] {
                        let names = files.entry(real.unwrap_or_default()).or_default();
                        if !names.contains(path) {
                            names.push(path.clone());
                        }
                    }
                }
                let mut wanted = folders.clone();
                let parents = files.keys().filter_map(|f| f.parent());
                wanted.extend(parents.map(Path::to_path_buf));
                known = open;
                shown = folders;
                if let Some(problem) = watcher.set(&wanted) {
                    tell(&problem);
                }
            }
            Ok(Task::Change(change)) => {
                news.all |= change.all;
                for path in change.paths {
                    if let Some(names) = files.get(&path) {
                        news.files.extend(names.iter().cloned());
                    }
                    if !change.names || is_own_temporary(&path) {
                        continue;
                    }
                    if watcher.renew(&path) && shown.contains(&path) {
                        news.folders.insert(path.clone());
                    }
                    if let Some(folder) = path.parent()
                        && shown.contains(folder)
                    {
                        news.folders.insert(folder.to_path_buf());
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                due = None;
                let _ = events.send(Event::Fs(std::mem::take(&mut news)));
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if due.is_none() && news != News::default() {
            due = Some(Instant::now() + COLLECT);
        }
    }
}

/// The files craft itself creates for a moment while saving.
fn is_own_temporary(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with(".craft-") && name.ends_with(".tmp")
}
