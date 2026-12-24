//! The system clipboard, which can be slow or missing.

use arboard::Clipboard;
use crossbeam_channel::{Receiver, Sender};

use super::{Event, WorkerResult, guarded};

#[derive(Debug)]
pub enum Task {
    Set(String),
    Get,
    Stop,
}

pub fn run(tasks: &Receiver<Task>, events: &Sender<Event>, disabled: bool) {
    // Kept open: on X11 the text is served from here.
    let mut clipboard: Option<Clipboard> = None;
    while let Ok(task) = tasks.recv() {
        if matches!(task, Task::Stop) {
            return;
        }
        if clipboard.is_none() && !disabled {
            clipboard = guarded(|| Clipboard::new().ok()).ok().flatten();
        }
        let result = match task {
            Task::Set(text) => {
                let set = clipboard
                    .as_mut()
                    .is_some_and(|c| guarded(|| c.set_text(text).is_ok()).unwrap_or(false));
                if set {
                    continue;
                }
                WorkerResult::CopyFailed
            }
            _ => WorkerResult::Clipboard(
                clipboard
                    .as_mut()
                    .and_then(|c| guarded(|| c.get_text().ok()).ok().flatten()),
            ),
        };
        let _ = events.send(Event::Worker(result));
    }
}
