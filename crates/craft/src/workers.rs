//! Background threads. Everything slow happens here, never on the main
//! thread, and each thread is started when it is first needed.

mod clipboard;
mod files;
mod index;
mod pool;
mod syntax;
mod watch;
mod writer;

use std::collections::HashSet;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::thread::JoinHandle;

use craft_core::search::Query;
use craft_core::{Change, DiskStamp, DocId, Document, EditSpan, FileFormat, Indent, Rope};
use craft_fs::index::{Filter, Match};
use craft_fs::journal::Meta;
use craft_fs::load::{LoadError, Loaded};
use craft_fs::ops::OpError;
use craft_fs::save::{Expect, SaveError};
use craft_fs::tree::Entry;
use craft_syntax::{LangId, Span};
use crossbeam_channel::{Sender, unbounded};

use crate::command::FileOp;

pub use watch::News;
pub use writer::Recovered;

/// Set to stop a job early.
pub type Cancel = Arc<AtomicBool>;

/// Everything the main loop waits for.
#[derive(Debug)]
pub enum Event {
    Input(crossterm::event::Event),
    Worker(WorkerResult),
    Fs(News),
    Signal(Signal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Resize,
    /// The number of the signal that asks craft to end.
    End(i32),
    /// The terminal is gone.
    Hangup,
}

/// Where a search starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seek {
    /// The first match at or after this, wrapping around.
    Next(usize),
    /// The last match before this, wrapping around.
    Previous(usize),
    /// Only counts.
    Nothing,
}

#[derive(Debug)]
pub struct SaveJob {
    pub doc: DocId,
    pub path: PathBuf,
    pub text: Rope,
    pub format: FileFormat,
    pub expect: Expect,
    /// History state of `text`.
    pub state: u64,
    /// For the journal, in case the file has to be written in place.
    pub meta: Meta,
}

#[derive(Debug)]
pub struct JournalJob {
    pub doc: DocId,
    pub meta: Meta,
    pub text: Rope,
    pub state: u64,
    /// Edits since the last job for this document.
    pub changes: Vec<Change>,
    /// Start over instead of adding `changes`.
    pub anew: bool,
    /// A journal this one takes the place of.
    pub replaces: Option<Box<Recovered>>,
}

#[derive(Debug)]
pub struct HighlightJob {
    pub doc: DocId,
    pub lang: LangId,
    pub text: Rope,
    pub edits: Vec<EditSpan>,
    /// Forget the old syntax tree; `edits` are not complete.
    pub anew: bool,
    pub visible: Range<usize>,
    pub cancel: Cancel,
}

#[derive(Debug)]
pub enum Job {
    Load {
        path: PathBuf,
        indent: Indent,
        cancel: Cancel,
    },
    List {
        path: PathBuf,
        cancel: Cancel,
    },
    Check {
        doc: DocId,
        path: PathBuf,
        stamp: DiskStamp,
        text: Rope,
        version: u64,
        /// Without local edits the new contents are loaded right away.
        reload: bool,
        cancel: Cancel,
    },
    Search {
        id: u64,
        text: Rope,
        query: Query,
        seek: Seek,
        cancel: Cancel,
    },
    ReplaceAll {
        doc: DocId,
        version: u64,
        text: Rope,
        query: Query,
        with: String,
        cancel: Cancel,
    },
    Files {
        id: u64,
        op: FileOp,
        cancel: Cancel,
    },
    OpenFolder(PathBuf),
    /// Frees the memory of a closed document.
    Drop(Box<Document>),
    Save(Box<SaveJob>),
    Journal(Box<JournalJob>),
    ForgetJournal(DocId),
    /// Looks for unsaved edits of processes that are gone.
    FindJournals,
    DeleteJournals(Vec<Recovered>),
    Highlight(Box<HighlightJob>),
    CloseSyntax(DocId),
    /// Lists the files below a folder for quick open.
    Index {
        root: PathBuf,
        filter: Filter,
    },
    Pick {
        id: u64,
        query: String,
    },
    StopIndex,
    SetClipboard(String),
    GetClipboard,
    /// Watches exactly these folders and files.
    Watch {
        folders: HashSet<PathBuf>,
        files: HashSet<PathBuf>,
    },
}

/// A file with everything that was found out about it off the main thread.
#[derive(Debug)]
pub struct Opened {
    pub loaded: Loaded,
    pub lang: Option<LangId>,
    pub indent: Indent,
}

/// How a file on disk compares with an open document.
#[derive(Debug)]
pub enum Checked {
    Same,
    /// Same contents with a new time.
    Touched(DiskStamp),
    Missing,
    /// Changed, and there are local edits.
    Changed(DiskStamp),
    /// Changed; this turns the old text into the new one.
    Reloaded {
        change: Change,
        stamp: DiskStamp,
        format: FileFormat,
        longest_line: usize,
    },
    Failed(String),
}

#[derive(Debug)]
pub enum WorkerResult {
    Loaded {
        path: PathBuf,
        result: Result<Box<Opened>, LoadError>,
    },
    Listed {
        path: PathBuf,
        result: std::io::Result<Vec<Entry>>,
    },
    Checked {
        doc: DocId,
        stamp: DiskStamp,
        version: u64,
        result: Checked,
    },
    Found {
        id: u64,
        at: Option<usize>,
    },
    /// Start of every match, unless there are too many.
    Counted {
        id: u64,
        hits: Vec<usize>,
        more: bool,
    },
    ReplaceReady {
        doc: DocId,
        version: u64,
        change: Option<(Change, usize)>,
    },
    FilesDone {
        id: u64,
        result: Result<PathBuf, OpError>,
    },
    Saved {
        doc: DocId,
        path: PathBuf,
        state: u64,
        result: Result<DiskStamp, SaveError>,
    },
    JournalFailed(String),
    JournalsFound {
        found: Vec<Recovered>,
        backups: Vec<PathBuf>,
    },
    Highlighted {
        doc: DocId,
        visible: Range<usize>,
        result: Result<Vec<Span>, String>,
        /// A first impression; the real result follows.
        preview: bool,
    },
    Picked {
        id: u64,
        matches: Vec<Match>,
        total: usize,
        complete: bool,
    },
    Clipboard(Option<String>),
    /// The system clipboard did not take the text.
    CopyFailed,
    Problem(String),
}

/// Settings of the workers that do not change.
#[derive(Clone, Debug, Default)]
pub struct Setup {
    /// Folder of the recovery journal.
    pub state_dir: Option<PathBuf>,
    /// Tests do not touch the clipboard of the person running them.
    pub no_clipboard: bool,
}

/// Hands jobs to the right thread.
#[derive(Debug)]
pub struct Workers {
    setup: Setup,
    events: Sender<Event>,
    pool: pool::Pool,
    files: Thread<files::Task>,
    writer: Thread<writer::Task>,
    syntax: Thread<syntax::Task>,
    index: Thread<index::Task>,
    clipboard: Thread<clipboard::Task>,
    watch: Thread<watch::Task>,
}

/// A thread that starts with its first task.
#[derive(Debug)]
struct Thread<T>(Option<(Sender<T>, JoinHandle<()>)>);

impl<T: Send + 'static> Thread<T> {
    const fn idle() -> Self {
        Self(None)
    }

    fn send(
        &mut self,
        name: &str,
        task: T,
        run: impl FnOnce(crossbeam_channel::Receiver<T>, Sender<T>) + Send + 'static,
    ) -> bool {
        if self.0.is_none() {
            let (sender, receiver) = unbounded();
            let own = sender.clone();
            let spawned = std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || run(receiver, own));
            self.0 = spawned.ok().map(|handle| (sender, handle));
        }
        self.0
            .as_ref()
            .is_some_and(|(sender, _)| sender.send(task).is_ok())
    }

    /// Lets the thread finish everything it was given.
    fn finish(&mut self, stop: T) {
        if let Some((sender, handle)) = self.0.take() {
            let _ = sender.send(stop);
            let _ = handle.join();
        }
    }
}

impl Workers {
    #[must_use]
    pub fn new(events: Sender<Event>, setup: Setup) -> Self {
        Self {
            setup,
            pool: pool::Pool::new(events.clone()),
            events,
            files: Thread::idle(),
            writer: Thread::idle(),
            syntax: Thread::idle(),
            index: Thread::idle(),
            clipboard: Thread::idle(),
            watch: Thread::idle(),
        }
    }

    pub fn send(&mut self, job: Job) {
        let events = self.events.clone();
        let sent = match job {
            Job::Files { id, op, cancel } => {
                let task = files::Task::Run { id, op, cancel };
                self.files
                    .send("files", task, move |rx, _| files::run(&rx, &events))
            }
            Job::Save(job) => self.write(writer::Task::Save(job)),
            Job::Journal(job) => self.write(writer::Task::Journal(job)),
            Job::ForgetJournal(doc) => self.write(writer::Task::Forget(doc)),
            Job::FindJournals => self.write(writer::Task::Find),
            Job::DeleteJournals(found) => self.write(writer::Task::Delete(found)),
            Job::Highlight(job) => self.parse(syntax::Task::Update(job)),
            Job::CloseSyntax(doc) => self.parse(syntax::Task::Close(doc)),
            Job::Index { root, filter } => self.search(index::Task::Scan { root, filter }),
            Job::Pick { id, query } => self.search(index::Task::Pick { id, query }),
            Job::StopIndex => self.search(index::Task::Stop),
            Job::SetClipboard(text) => self.clip(clipboard::Task::Set(text)),
            Job::GetClipboard => self.clip(clipboard::Task::Get),
            Job::Watch { folders, files } => {
                let task = watch::Task::Watch { folders, files };
                self.watch.send("watcher", task, move |rx, own| {
                    watch::run(&rx, own, &events);
                })
            }
            job => self.pool.send(job),
        };
        if !sent {
            let problem = WorkerResult::Problem("a background thread could not be started".into());
            let _ = self.events.send(Event::Worker(problem));
        }
    }

    fn write(&mut self, task: writer::Task) -> bool {
        let events = self.events.clone();
        let dir = self.setup.state_dir.clone();
        self.writer
            .send("writer", task, move |rx, _| writer::run(&rx, &events, dir))
    }

    fn parse(&mut self, task: syntax::Task) -> bool {
        let events = self.events.clone();
        self.syntax
            .send("syntax", task, move |rx, _| syntax::run(&rx, &events))
    }

    fn search(&mut self, task: index::Task) -> bool {
        let events = self.events.clone();
        self.index
            .send("index", task, move |rx, _| index::run(&rx, &events))
    }

    fn clip(&mut self, task: clipboard::Task) -> bool {
        let events = self.events.clone();
        let disabled = self.setup.no_clipboard;
        self.clipboard.send("clipboard", task, move |rx, _| {
            clipboard::run(&rx, &events, disabled);
        })
    }

    /// Waits until every save, journal entry and file operation is done.
    pub fn finish(&mut self) {
        self.writer.finish(writer::Task::Stop);
        self.files.finish(files::Task::Stop);
        self.clipboard.finish(clipboard::Task::Stop);
    }
}

/// Runs a job so that a bug in it cannot take the thread down.
fn guarded<T>(job: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(job)).map_err(|panic| {
        let text = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("unknown reason");
        format!("internal error: {text}")
    })
}
