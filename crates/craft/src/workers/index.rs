//! Finds files by name for quick open.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use craft_fs::index::{Filter, Index, Walk};
use crossbeam_channel::{Receiver, Sender};

use super::{Event, WorkerResult};

/// Rows the list can show.
const LIMIT: usize = 100;
/// How often results are refreshed while files are still being found.
const REFRESH: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub enum Task {
    Scan { root: PathBuf, filter: Filter },
    Pick { id: u64, query: String },
    Stop,
}

pub fn run(tasks: &Receiver<Task>, events: &Sender<Event>) {
    let mut index = Index::default();
    // The list being built, which replaces the old one when it is done.
    let mut scan: Option<(Walk, Index)> = None;
    let mut query: Option<(u64, String)> = None;
    let mut answered = Instant::now();
    loop {
        let task = if scan.is_some() {
            tasks.try_recv().ok()
        } else {
            match tasks.recv() {
                Ok(task) => Some(task),
                Err(_) => return,
            }
        };
        let mut answer = false;
        match task {
            Some(Task::Scan { root, filter }) => {
                scan = Some((Walk::new(&root, filter), Index::default()));
            }
            Some(Task::Pick { id, query: text }) => {
                query = Some((id, text));
                answer = true;
            }
            Some(Task::Stop) => {
                scan = None;
                query = None;
            }
            None => {}
        }
        if let Some((walk, new)) = &mut scan {
            if !walk.step(new) {
                index = std::mem::take(new);
                scan = None;
                answer = true;
            } else if index.is_empty() {
                answer |= answered.elapsed() > REFRESH;
            }
        }
        if answer && let Some((id, text)) = &query {
            // A newer question is waiting; answer that one instead.
            if !tasks.is_empty() {
                continue;
            }
            let list = match &scan {
                Some((_, new)) if index.is_empty() => new,
                _ => &index,
            };
            let _ = events.send(Event::Worker(WorkerResult::Picked {
                id: *id,
                matches: list.search(text, LIMIT),
                total: list.len(),
                complete: scan.is_none(),
            }));
            answered = Instant::now();
        }
    }
}
