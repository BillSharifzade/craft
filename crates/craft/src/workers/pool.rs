//! A few threads for reading files and folders and for searching text.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_core::edit::difference;
use craft_core::{DiskStamp, Indent, Rope, search};
use craft_fs::load::{self, DiskState, LoadError};
use craft_fs::tree;
use crossbeam_channel::{Receiver, Sender, unbounded};

use super::{Cancel, Checked, Event, Job, Opened, Seek, WorkerResult, guarded};

/// One slow disk or a huge folder must not hold up everything else.
const THREADS: usize = 3;
/// Matches beyond this are not counted.
const MAX_HITS: usize = 100_000;

#[derive(Debug)]
pub struct Pool {
    events: Sender<Event>,
    jobs: Sender<Job>,
    queue: Receiver<Job>,
    threads: usize,
    /// Jobs that are waiting or running.
    busy: Arc<AtomicUsize>,
}

impl Pool {
    pub fn new(events: Sender<Event>) -> Self {
        let (jobs, queue) = unbounded();
        Self {
            events,
            jobs,
            queue,
            threads: 0,
            busy: Arc::default(),
        }
    }

    pub fn send(&mut self, job: Job) -> bool {
        let busy = self.busy.fetch_add(1, Ordering::Relaxed) + 1;
        if busy > self.threads && self.threads < THREADS {
            let (queue, events, busy) =
                (self.queue.clone(), self.events.clone(), self.busy.clone());
            let spawned = std::thread::Builder::new()
                .name("pool".to_owned())
                .spawn(move || {
                    for job in queue {
                        run(job, &events);
                        busy.fetch_sub(1, Ordering::Relaxed);
                    }
                });
            self.threads += usize::from(spawned.is_ok());
        }
        self.threads > 0 && self.jobs.send(job).is_ok()
    }
}

fn run(job: Job, events: &Sender<Event>) {
    let send = |result| {
        // Fails only when craft is ending.
        let _ = events.send(Event::Worker(result));
    };
    match job {
        Job::Load {
            path,
            indent,
            cancel,
        } => {
            let result = guarded(|| open(&path, indent, &cancel))
                .unwrap_or_else(|e| Err(LoadError::Io(std::io::Error::other(e))));
            send(WorkerResult::Loaded { path, result });
        }
        Job::List { path, cancel } => {
            let result = guarded(|| tree::list(&path, &cancel))
                .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            send(WorkerResult::Listed { path, result });
        }
        Job::Check {
            doc,
            path,
            stamp,
            text,
            version,
            reload,
            cancel,
        } => {
            let result = guarded(|| check(&path, &stamp, &text, reload, &cancel))
                .unwrap_or_else(Checked::Failed);
            send(WorkerResult::Checked {
                doc,
                stamp,
                version,
                result,
            });
        }
        Job::Search {
            id,
            text,
            query,
            seek,
            cancel,
        } => {
            let stop = || cancel.load(Ordering::Relaxed);
            let found = guarded(|| match seek {
                Seek::Next(from) => Some(search::next(&text, &query, from, &stop)),
                Seek::Previous(before) => Some(search::previous(&text, &query, before, &stop)),
                Seek::Nothing => None,
            });
            if let Ok(Some(at)) = found
                && !stop()
            {
                send(WorkerResult::Found { id, at });
            }
            let mut hits = Vec::new();
            let mut start = 0;
            let len = text.len_chars();
            // Counted in parts, so it can end early when there are many.
            while start < len && hits.len() <= MAX_HITS && !stop() {
                let end = (start + (1 << 20)).min(len);
                if guarded(|| search::all_in(&text, &query, start..end, &stop, &mut hits)).is_err()
                {
                    return;
                }
                // A match may reach into the next part.
                let last = hits.last().map_or(0, |at| at + query.len_chars());
                start = end.max(last);
            }
            if !stop() {
                let more = hits.len() > MAX_HITS;
                hits.truncate(MAX_HITS);
                send(WorkerResult::Counted { id, hits, more });
            }
        }
        Job::ReplaceAll {
            doc,
            version,
            text,
            query,
            with,
            cancel,
        } => {
            let stop = || cancel.load(Ordering::Relaxed);
            let change = guarded(|| search::replace_all(&text, &query, &with, &stop));
            send(match change {
                Ok(change) => WorkerResult::ReplaceReady {
                    doc,
                    version,
                    change,
                },
                Err(e) => WorkerResult::Problem(e),
            });
        }
        Job::OpenFolder(path) => {
            if let Err(e) = open_folder(&path) {
                send(WorkerResult::Problem(format!(
                    "the file manager could not be started: {e}"
                )));
            }
        }
        // `Drop` is done by getting here; the rest have their own threads.
        _ => {}
    }
}

fn open(path: &Path, indent: Indent, cancel: &Cancel) -> Result<Box<Opened>, LoadError> {
    let loaded = load::load(path, cancel)?;
    let first = loaded.text.line(0);
    let first: String = first.chars().take(200).collect();
    Ok(Box::new(Opened {
        lang: craft_syntax::detect(path, first.trim_end()),
        indent: Indent::detect(&loaded.text, indent),
        loaded,
    }))
}

fn check(path: &Path, stamp: &DiskStamp, text: &Rope, reload: bool, cancel: &Cancel) -> Checked {
    let new = match load::compare(path, stamp) {
        Ok(DiskState::Same) => return Checked::Same,
        Ok(DiskState::Touched(new)) => return Checked::Touched(new),
        Ok(DiskState::Missing) => return Checked::Missing,
        Ok(DiskState::Changed(new)) => new,
        Err(e) => return Checked::Failed(craft_fs::describe(&e)),
    };
    if !reload {
        return Checked::Changed(new);
    }
    match load::load(path, cancel) {
        Ok(loaded) => Checked::Reloaded {
            change: difference(text, &loaded.text),
            stamp: loaded.stamp,
            format: loaded.format,
            longest_line: loaded.longest_line,
        },
        // Gone again between the two looks.
        Err(LoadError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Checked::Missing,
        Err(e) => Checked::Failed(e.to_string()),
    }
}

/// Shows a folder in the system file manager. The path is one argument of
/// its own; no shell ever sees it.
fn open_folder(path: &Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut child = Command::new("xdg-open")
        .arg(path)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("xdg-open: {}", craft_fs::describe(&e)))?;
    // Waited for on a thread of its own, as it may run for a long time.
    let waiter = std::thread::Builder::new().name("xdg-open".to_owned());
    let _ = waiter.spawn(move || child.wait());
    Ok(())
}
