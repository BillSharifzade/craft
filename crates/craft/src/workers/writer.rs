//! The one thread that writes documents and their recovery journal.
//!
//! Having a single writer keeps saves of a file in order and makes sure a
//! journal is only dropped once its text is safely on disk.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use craft_core::{DiskStamp, DocId, Rope};
use craft_fs::journal::{Journal, Meta, Orphan};
use craft_fs::load;
use craft_fs::save::{SaveError, save};
use crossbeam_channel::{Receiver, Sender};

use super::{Event, JournalJob, SaveJob, WorkerResult, guarded};

/// Unsaved text of a process that is gone.
#[derive(Debug)]
pub struct Recovered {
    pub meta: Meta,
    pub text: Rope,
    pub written: std::time::SystemTime,
    /// Keeps the journal locked, so no other craft offers it too.
    orphan: Orphan,
}

#[derive(Debug)]
pub enum Task {
    Save(Box<SaveJob>),
    Journal(Box<JournalJob>),
    Forget(DocId),
    Find,
    Delete(Vec<Recovered>),
    Stop,
}

struct Writer {
    dir: Option<PathBuf>,
    journal: Option<Journal>,
    /// State of each document that was last saved.
    saved: HashMap<DocId, u64>,
    /// Whether the user was told that the journal does not work.
    told: bool,
}

pub fn run(tasks: &Receiver<Task>, events: &Sender<Event>, dir: Option<PathBuf>) {
    let mut writer = Writer {
        dir,
        journal: None,
        saved: HashMap::new(),
        told: false,
    };
    while let Ok(task) = tasks.recv() {
        if matches!(task, Task::Stop) {
            break;
        }
        if let Some(result) = writer.perform(task) {
            let _ = events.send(Event::Worker(result));
        }
    }
}

impl Writer {
    fn perform(&mut self, task: Task) -> Option<WorkerResult> {
        let outcome = match task {
            Task::Save(job) => {
                let result = guarded(|| self.save(&job))
                    .unwrap_or_else(|e| Err(SaveError::Io(io::Error::other(e))));
                if result.is_ok() {
                    self.saved.insert(job.doc, job.state);
                    self.forget(job.doc);
                }
                return Some(WorkerResult::Saved {
                    doc: job.doc,
                    path: job.path,
                    state: job.state,
                    result,
                });
            }
            Task::Journal(job) => guarded(|| self.log(*job)),
            Task::Forget(doc) => {
                self.forget(doc);
                return None;
            }
            Task::Find => {
                let found = guarded(|| self.find());
                return match found {
                    Ok(Ok((found, backups))) => {
                        Some(WorkerResult::JournalsFound { found, backups })
                    }
                    Ok(Err(e)) => self.complain(&craft_fs::describe(&e)),
                    Err(e) => self.complain(&e),
                };
            }
            Task::Delete(found) => {
                for old in found {
                    let _ = old.orphan.delete();
                }
                return None;
            }
            Task::Stop => return None,
        };
        match outcome {
            Ok(Ok(())) => {
                self.told = false;
                None
            }
            Ok(Err(e)) => self.complain(&craft_fs::describe(&e)),
            Err(e) => self.complain(&e),
        }
    }

    /// Reports a journal problem once, not with every edit.
    fn complain(&mut self, problem: &str) -> Option<WorkerResult> {
        let first = !std::mem::replace(&mut self.told, true);
        first.then(|| WorkerResult::JournalFailed(problem.to_owned()))
    }

    fn journal(&mut self) -> io::Result<&mut Journal> {
        if self.journal.is_none() {
            let dir = self.dir.clone();
            let dir = dir.ok_or_else(|| io::Error::other("there is no home folder"))?;
            self.journal = Some(Journal::new(dir)?);
        }
        self.journal
            .as_mut()
            .ok_or_else(|| io::ErrorKind::NotFound.into())
    }

    fn save(&mut self, job: &SaveJob) -> Result<DiskStamp, SaveError> {
        let write = |backups| save(&job.path, &job.text, job.format, job.expect, backups);
        match write(None) {
            // While a file is written in place it is incomplete for a
            // moment. Both versions have to be safe before that.
            Err(SaveError::NeedsInPlace) => {
                let journal = self.journal()?;
                journal.snapshot(job.doc, &job.meta, &job.text)?;
                write(Some(journal.dir()))
            }
            other => other,
        }
    }

    fn log(&mut self, job: JournalJob) -> io::Result<()> {
        // The very same text was saved in the meantime.
        if self.saved.get(&job.doc) == Some(&job.state) && !job.anew {
            return Ok(());
        }
        let journal = self.journal()?;
        if job.anew || !journal.append(job.doc, &job.changes)? {
            journal.snapshot(job.doc, &job.meta, &job.text)?;
        }
        // Only now is there a second copy.
        job.replaces.map_or(Ok(()), |old| old.orphan.delete())
    }

    fn forget(&mut self, doc: DocId) {
        if let Some(journal) = &mut self.journal {
            // A leftover file is offered at the next start; nothing is lost.
            let _ = journal.remove(doc);
        }
    }

    fn find(&mut self) -> io::Result<(Vec<Recovered>, Vec<PathBuf>)> {
        let left = self.journal()?.leftovers()?;
        let mut found = Vec::new();
        for orphan in left.orphans {
            let Ok(text) = orphan.recover() else {
                continue;
            };
            // The file may have been saved just before the end.
            let on_disk = orphan.meta.path.as_deref().is_some_and(|path| {
                load::load(path, &AtomicBool::new(false)).is_ok_and(|now| now.text == text)
            });
            if on_disk {
                let _ = orphan.delete();
                continue;
            }
            found.push(Recovered {
                meta: orphan.meta.clone(),
                written: orphan.written,
                text,
                orphan,
            });
        }
        Ok((found, left.backups))
    }
}
