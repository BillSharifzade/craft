//! Highlighting.

use std::sync::atomic::Ordering;

use craft_core::DocId;
use craft_syntax::{HighlightError, Highlighter};
use crossbeam_channel::{Receiver, Sender};

use super::{Event, HighlightJob, WorkerResult, guarded};

#[derive(Debug)]
pub enum Task {
    Update(Box<HighlightJob>),
    Close(DocId),
}

pub fn run(tasks: &Receiver<Task>, events: &Sender<Event>) {
    let mut highlighter = Highlighter::default();
    for task in tasks {
        let job = match task {
            Task::Update(job) => job,
            Task::Close(doc) => {
                highlighter.close(doc);
                continue;
            }
        };
        if job.anew {
            highlighter.close(job.doc);
        }
        let cancelled = || job.cancel.load(Ordering::Relaxed);
        let send = |result, preview| {
            let _ = events.send(Event::Worker(WorkerResult::Highlighted {
                doc: job.doc,
                visible: job.visible.clone(),
                result,
                preview,
            }));
        };
        if !highlighter.knows(job.doc) {
            let preview = guarded(|| {
                highlighter.preview(job.lang, &job.text, job.visible.clone(), &cancelled)
            });
            if let Ok(Ok(Some(spans))) = preview {
                send(Ok(spans), true);
            }
        }
        let result = guarded(|| {
            highlighter.update(
                job.doc,
                job.lang,
                &job.text,
                &job.edits,
                job.visible.clone(),
                &cancelled,
            )
        });
        let result = match result {
            Ok(Err(HighlightError::Cancelled)) => continue,
            Ok(result) => result.map_err(|e| e.to_string()),
            Err(panic) => {
                // Its state cannot be trusted any more.
                highlighter = Highlighter::default();
                Err(panic)
            }
        };
        send(result, false);
    }
}
