//! The state of the program and how commands change it.
//!
//! Only the main thread touches this. Slow work is put into `jobs` and its
//! results come back as events.

mod dialogs;
mod docs;
mod files;
mod menus;
mod picker;
mod render;
mod search;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use craft_core::{DocId, EditOp, Metrics, Selection};
use craft_fs::tree::FileTree;
use craft_ui::{Layout, Palette};
use crossterm::event::{Event as TermEvent, KeyEvent, KeyEventKind};
use ratatui::layout::Rect;

use crate::cli::Target;
use crate::command::{Command, Focus};
use crate::config::{Config, Side};
use crate::keymap;
use crate::mouse::Mouse;
use crate::workers::{Cancel, Event, Job, News, Recovered, Signal, WorkerResult};

pub(crate) use dialogs::Overlay;
pub use docs::OpenDoc;

/// Unsaved edits reach the journal this soon; the limit is two seconds.
const JOURNAL_DELAY: Duration = Duration::from_millis(1000);
/// How long a paste waits for the system clipboard.
const PASTE_TIMEOUT: Duration = Duration::from_millis(1000);

/// What the terminal can do and where craft runs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Surroundings {
    pub true_color: bool,
    /// Over SSH the clipboard is reached through the terminal.
    pub ssh: bool,
}

#[derive(Debug)]
struct Message {
    text: String,
    is_error: bool,
}

/// A paste that waits for the clipboard, and what was typed meanwhile.
#[derive(Debug)]
struct Pasting {
    until: Instant,
    held: Vec<TermEvent>,
}

/// How far leaving has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Leaving {
    #[default]
    No,
    /// Asked for; unsaved edits have to be decided about.
    Asked,
    /// Everything is being saved first.
    Saving,
}

#[derive(Debug)]
pub struct App {
    pub docs: Vec<OpenDoc>,
    pub active: Option<DocId>,
    pub tree: FileTree,
    pub focus: Focus,
    overlay: Option<dialogs::Overlay>,
    /// Questions that wait until the open one is answered.
    questions: std::collections::VecDeque<dialogs::Question>,
    pub config: Config,
    /// A redraw is needed.
    pub dirty: bool,
    /// Work for other threads, picked up after every event.
    pub jobs: Vec<Job>,
    /// Bytes for the terminal itself, such as text for its clipboard.
    pub terminal: Vec<u8>,
    /// Set when craft should end, with its exit code.
    pub exit: Option<i32>,

    now: Instant,
    next_id: u64,
    surroundings: Surroundings,
    palette: Palette,
    area: Rect,
    layout: Layout,
    sidebar_visible: bool,
    sidebar_width: u16,
    chrome: render::Chrome,
    message: Option<Message>,
    mouse: Mouse,

    loads: Vec<docs::PendingLoad>,
    clipboard: String,
    pasting: Option<Pasting>,
    recovered: Vec<Recovered>,
    leaving: Leaving,

    tree_top: usize,
    /// Scroll the tree to its selected row before drawing.
    tree_reveal: bool,
    tree_note: Option<String>,
    listings: HashMap<PathBuf, files::Listing>,
    /// A path to select once the folders on the way have been read.
    revealing: Option<PathBuf>,
    clipped: Option<files::Clipped>,
    running: Vec<files::Running>,
    waiting: Vec<crate::command::FileOp>,
    watched: (HashSet<PathBuf>, HashSet<PathBuf>),

    find: Option<search::Find>,
    last_query: String,
    picking: Option<u64>,
}

impl App {
    #[must_use]
    pub fn new(config: Config, target: &Target, area: Rect, surroundings: Surroundings) -> Self {
        let mut app = Self {
            docs: Vec::new(),
            active: None,
            tree: FileTree::new(target.root.clone(), config.show_hidden),
            focus: if target.file.is_some() {
                Focus::Editor
            } else {
                Focus::Tree
            },
            overlay: None,
            questions: Default::default(),
            dirty: true,
            jobs: Vec::new(),
            terminal: Vec::new(),
            exit: None,
            now: Instant::now(),
            next_id: 0,
            surroundings,
            palette: Palette::new(config.theme(), surroundings.true_color),
            area,
            layout: Layout::default(),
            sidebar_visible: config.sidebar_visible,
            sidebar_width: config.sidebar_width,
            chrome: render::Chrome::default(),
            message: None,
            mouse: Mouse::default(),
            loads: Vec::new(),
            clipboard: String::new(),
            pasting: None,
            recovered: Vec::new(),
            leaving: Leaving::No,
            tree_top: 0,
            tree_reveal: false,
            tree_note: None,
            listings: HashMap::new(),
            revealing: None,
            clipped: None,
            running: Vec::new(),
            waiting: Vec::new(),
            watched: Default::default(),
            find: None,
            last_query: String::new(),
            picking: None,
            config,
        };
        app.list(&target.root);
        if let Some(file) = &target.file {
            app.open(file, target.line);
            app.revealing = Some(file.clone());
        }
        app
    }

    /// Starts what can wait until the first frame is on screen.
    pub fn after_first_frame(&mut self) {
        self.jobs.push(Job::FindJournals);
        self.sync_watches();
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn tell(&mut self, text: impl Into<String>) {
        self.message = Some(Message {
            text: text.into(),
            is_error: false,
        });
        self.dirty = true;
    }

    pub fn warn(&mut self, text: impl Into<String>) {
        self.message = Some(Message {
            text: text.into(),
            is_error: true,
        });
        self.dirty = true;
    }

    /// The message in the status line, for tests.
    #[must_use]
    pub fn message(&self) -> Option<&str> {
        self.message.as_ref().map(|m| m.text.as_str())
    }

    /// Whether jobs were handed out whose results are still missing.
    #[must_use]
    pub fn is_waiting(&self) -> bool {
        !self.jobs.is_empty()
            || !self.loads.is_empty()
            || !self.listings.is_empty()
            || !self.running.is_empty()
            || !self.waiting.is_empty()
            || self.pasting.is_some()
            || self.docs.iter().any(OpenDoc::is_waiting)
            || self.find.as_ref().is_some_and(search::Find::is_waiting)
    }

    /// Handles one event at the given time.
    pub fn handle(&mut self, event: Event, now: Instant) {
        self.now = now;
        match event {
            Event::Input(event) => self.input(event),
            Event::Worker(result) => self.finished(result),
            Event::Fs(news) => self.changed_on_disk(&news),
            Event::Signal(Signal::Resize) => self.dirty = true,
            Event::Signal(Signal::End(number)) => self.end(128 + number),
            Event::Signal(Signal::Hangup) => self.end(1),
        }
        self.sync_watches();
    }

    /// Hands every unsaved edit to the journal now.
    pub fn save_journals(&mut self) {
        self.flush_journals(true);
    }

    /// Ends at once. Unsaved edits go to the journal and are offered at the
    /// next start.
    fn end(&mut self, code: i32) {
        self.save_journals();
        self.stop_file_work();
        self.exit = Some(code);
    }

    /// The next moment something is due without any event.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        let journal = self.docs.iter().filter_map(OpenDoc::journal_due);
        journal
            .chain(self.pasting.as_ref().map(|p| p.until))
            .chain(self.mouse.scroll_due())
            .min()
    }

    /// Does whatever has become due.
    pub fn tick(&mut self, now: Instant) {
        self.now = now;
        self.flush_journals(false);
        if self.pasting.as_ref().is_some_and(|p| p.until <= now) {
            // Better the text copied in craft than nothing at all.
            self.pasted(None);
        }
        self.drag_beyond_edge();
    }

    pub fn resize(&mut self, area: Rect) {
        self.area = area;
        self.dirty = true;
        if let Some(doc) = self.active_mut() {
            doc.reveal = Some(0);
        }
    }

    fn input(&mut self, event: TermEvent) {
        if let Some(pasting) = &mut self.pasting {
            // Typing after Ctrl+V must land after the pasted text.
            pasting.held.push(event);
            return;
        }
        match event {
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => self.key(&key),
            TermEvent::Mouse(event) => self.mouse(event),
            TermEvent::Paste(text) => self.insert_text(&text),
            TermEvent::Resize(width, height) => self.resize(Rect::new(0, 0, width, height)),
            _ => {}
        }
    }

    fn key(&mut self, key: &KeyEvent) {
        self.dirty |= self.message.take().is_some();
        if self.overlay.is_some() {
            self.overlay_key(key);
        } else if self.focus == Focus::Find && self.find_key(key) {
            self.dirty = true;
        } else if let Some(command) = keymap::command(key, self.focus) {
            self.run(command);
        }
    }

    /// Text that arrives in one piece, from the terminal or the clipboard.
    fn insert_text(&mut self, text: &str) {
        self.dirty = true;
        if self.overlay.is_some() {
            self.overlay_insert(text);
        } else if self.focus == Focus::Find {
            if let Some(find) = &mut self.find {
                find.bar.active().insert(text);
                self.query_changed();
            }
        } else if self.focus == Focus::Editor && !text.is_empty() {
            self.edit(&EditOp::Paste(text.to_owned()));
        }
    }

    /// Carries out a command.
    pub fn run(&mut self, command: Command) {
        self.dirty = true;
        match command {
            Command::Open { path, line } => self.open(&path, line),
            Command::Save => {
                if let Some(id) = self.active {
                    self.save(id);
                }
            }
            Command::SaveAs => self.ask_save_as(),
            Command::Overwrite(id, path) => self.overwrite(id, path),
            Command::SaveAsUtf8(id) => self.save_as_utf8(id),
            Command::Reload(id) => self.reload(id),
            Command::KeepMine(id) => self.keep_mine(id),
            Command::CloseActive => {
                if let Some(id) = self.active {
                    self.close(id);
                }
            }
            Command::Close(id) => self.close(id),
            Command::SaveAndClose(id) => self.save_and_close(id),
            Command::DiscardAndClose(id) => self.drop_doc(id),
            Command::Activate(id) => self.activate(id),
            Command::Tab(index) => {
                if let Some(doc) = self.docs.get(index) {
                    self.activate(doc.doc.id);
                }
            }
            Command::StepTab(delta) => self.step_tab(delta),
            Command::ScrollTabs(delta) => self.scroll_tabs(delta),

            Command::Edit(op) => self.edit(&op),
            Command::Undo => self.change_active(|doc| doc.undo()),
            Command::Redo => self.change_active(|doc| doc.redo()),
            Command::Move { motion, extend } => {
                let metrics = self.metrics();
                if let Some(open) = self.active_mut() {
                    open.doc.move_cursor(motion, extend, &metrics);
                    open.reveal = Some(2);
                }
            }
            Command::Select(selection) => self.select(selection, 0),
            Command::SelectAll => {
                if let Some(open) = self.active_mut() {
                    let end = open.doc.text.len_chars();
                    open.doc.history.close_group();
                    open.doc.selection = Selection::new(0, end);
                }
            }
            Command::Scroll { rows, cols } => self.scroll(rows, cols),
            Command::Copy => self.copy_selection(),
            Command::Cut => {
                if self.copy_selection_text().is_some() {
                    self.copy_selection();
                    self.edit(&EditOp::DeleteSelection);
                }
            }
            Command::Paste => self.paste(),
            Command::ToggleComment => self.toggle_comment(),
            Command::ToggleWrap => self.toggle_wrap(),

            Command::Find => self.open_find(false),
            Command::Replace => self.open_find(true),
            Command::FindNext => self.find_step(true),
            Command::FindPrevious => self.find_step(false),
            Command::ReplaceOne => self.replace_one(),
            Command::ReplaceAll => self.replace_all(),
            Command::CloseFind => self.close_find(),
            Command::GoToLine => self.ask_line(),
            Command::QuickOpen => self.open_picker(),

            Command::NewFile => self.ask_new_file(),
            Command::NewFolder => self.ask_new_folder(),
            Command::Rename => self.ask_rename(),
            Command::MoveTo => self.ask_move(),
            Command::Duplicate => self.duplicate(),
            Command::CutFile => self.clip_file(true),
            Command::CopyFile => self.clip_file(false),
            Command::PasteFile => self.paste_file(),
            Command::Trash => self.ask_trash(),
            Command::DeleteForever => self.ask_delete(),
            Command::Files(op) => self.start(op),
            Command::CopyPath => self.copy_path(false),
            Command::CopyRelativePath => self.copy_path(true),
            Command::OpenFolder => self.open_folder(),
            Command::Reveal => self.reveal_active(),
            Command::ToggleHidden => {
                let show = !self.tree.shows_hidden();
                self.tree.set_show_hidden(show);
                self.tree_reveal = true;
            }

            Command::Tree(step) => self.tree_step(step),
            Command::TreeOpen => self.tree_open(),

            Command::ToggleSidebar => {
                self.sidebar_visible = !self.sidebar_visible;
                if !self.sidebar_visible && self.focus == Focus::Tree {
                    self.focus = Focus::Editor;
                }
            }
            Command::SidebarWidth(width) => self.sidebar_width = width,
            Command::StepSidebar(delta) => {
                // The arrow says where the border goes, not how wide it is.
                let grow = if self.config.sidebar == Side::Left {
                    delta
                } else {
                    -delta
                };
                let width = i32::from(self.layout.sidebar_width()) + grow;
                self.sidebar_width = self.layout.clamp_sidebar(u16::try_from(width).unwrap_or(0));
            }
            Command::Focus(focus) => self.focus = focus,
            Command::SwitchFocus => {
                if self.focus == Focus::Tree && !self.docs.is_empty() {
                    self.focus = Focus::Editor;
                } else {
                    self.sidebar_visible = true;
                    self.focus = Focus::Tree;
                    if self.tree.selected().is_none() {
                        self.tree.select(self.tree.rows().first().copied());
                    }
                }
            }
            Command::Menu => self.open_menu_at_cursor(),

            Command::Submit(prompt) => self.submit(prompt),
            Command::Cancel => self.cancel(),
            Command::Restore => self.restore(),
            Command::DiscardJournals => {
                let found = std::mem::take(&mut self.recovered);
                self.jobs.push(Job::DeleteJournals(found));
            }

            Command::Quit => {
                self.leaving = Leaving::Asked;
                self.leave();
            }
            Command::SaveAllAndQuit => {
                self.leaving = Leaving::Saving;
                self.leave();
            }
            Command::DiscardAndQuit => {
                for open in &self.docs {
                    self.jobs.push(Job::ForgetJournal(open.doc.id));
                }
                self.docs.clear();
                self.active = None;
                self.leave();
            }
            Command::StopAndQuit => {
                self.stop_file_work();
                self.exit = Some(0);
            }
        }
    }

    /// Esc without a dialog: stops or closes the nearest thing.
    fn cancel(&mut self) {
        if self.find.is_some() {
            self.close_find();
        } else if !self.loads.is_empty() {
            for load in self.loads.drain(..) {
                stop(&load.cancel);
            }
            self.tell("Opening was cancelled");
        } else if !self.running.is_empty() {
            self.stop_file_work();
        } else if self.clipped.take().is_some() {
            self.message = None;
        } else if self.focus == Focus::Tree && !self.docs.is_empty() {
            self.focus = Focus::Editor;
        } else if let Some(open) = self.active_mut() {
            open.doc.selection = Selection::point(open.doc.selection.head);
        }
    }

    /// Goes one step further towards the end, if leaving was asked for.
    fn leave(&mut self) {
        if self.leaving == Leaving::No || self.overlay.is_some() || self.exit.is_some() {
            return;
        }
        // The result of a running save decides what happens next.
        if self.docs.iter().any(OpenDoc::is_saving) {
            return;
        }
        let unsaved: Vec<DocId> = self
            .docs
            .iter()
            .filter(|open| open.doc.is_modified())
            .map(|open| open.doc.id)
            .collect();
        if unsaved.is_empty() {
            if self.running.is_empty() && self.waiting.is_empty() {
                self.exit = Some(0);
            } else {
                self.ask_stop_work();
            }
        } else if self.leaving == Leaving::Saving {
            for id in unsaved {
                self.save(id);
            }
        } else {
            self.ask_unsaved(&unsaved);
        }
    }

    fn finished(&mut self, result: WorkerResult) {
        match result {
            WorkerResult::Loaded { path, result } => self.loaded(&path, result),
            WorkerResult::Listed { path, result } => self.listed(&path, result),
            WorkerResult::Checked {
                doc,
                stamp,
                version,
                result,
            } => self.checked(doc, &stamp, version, result),
            WorkerResult::Found { id, at } => self.found(id, at),
            WorkerResult::Counted { id, hits, more } => self.counted(id, hits, more),
            WorkerResult::ReplaceReady {
                doc,
                version,
                change,
            } => self.replace_ready(doc, version, change),
            WorkerResult::FilesDone { id, result } => self.files_done(id, result),
            WorkerResult::Saved {
                doc,
                path,
                state,
                result,
            } => self.saved(doc, path, state, result),
            WorkerResult::JournalFailed(problem) => {
                self.warn(format!("Unsaved edits are not protected: {problem}"));
            }
            WorkerResult::JournalsFound { found, backups } => self.journals_found(found, &backups),
            WorkerResult::Highlighted {
                doc,
                visible,
                result,
                preview,
            } => self.highlighted(doc, visible, result, preview),
            WorkerResult::Picked {
                id,
                matches,
                total,
                complete,
            } => self.picked(id, matches, total, complete),
            WorkerResult::Clipboard(text) => self.pasted(text),
            WorkerResult::CopyFailed => self.copy_through_terminal(),
            WorkerResult::Problem(problem) => self.warn(problem),
        }
    }

    fn changed_on_disk(&mut self, news: &News) {
        if news.all {
            let open = self.tree.open_folders();
            for id in open {
                self.list(&self.tree.path(id));
            }
            let docs: Vec<DocId> = self.docs.iter().map(|open| open.doc.id).collect();
            docs.into_iter().for_each(|id| self.check(id));
            return;
        }
        for folder in &news.folders {
            if let Some(id) = self.tree.find(folder)
                && self.tree.is_expanded(id)
            {
                self.list(folder);
            }
        }
        for file in &news.files {
            if let Some(id) = self.doc_at(file) {
                self.check(id);
            }
        }
    }

    /// Watches the folders on screen and the open files, nothing else.
    fn sync_watches(&mut self) {
        let folders = self.tree.open_folders().into_iter();
        let folders: HashSet<PathBuf> = folders.map(|id| self.tree.path(id)).collect();
        let files = self.docs.iter().filter_map(|open| open.doc.path.clone());
        let wanted = (folders, files.collect());
        if wanted != self.watched {
            let (folders, files) = wanted.clone();
            self.jobs.push(Job::Watch { folders, files });
            self.watched = wanted;
        }
    }

    // The clipboard

    fn copy_selection_text(&self) -> Option<String> {
        let open = self.active()?;
        let range = open.doc.selection.range();
        (!range.is_empty()).then(|| open.doc.text.slice(range).to_string())
    }

    fn copy_selection(&mut self) {
        if let Some(text) = self.copy_selection_text() {
            self.copy(text);
        }
    }

    pub(crate) fn copy(&mut self, text: String) {
        self.clipboard.clone_from(&text);
        if self.surroundings.ssh {
            self.copy_through_terminal();
        } else {
            self.jobs.push(Job::SetClipboard(text));
        }
    }

    /// Hands the text to the terminal, which knows the user's clipboard.
    fn copy_through_terminal(&mut self) {
        use crossterm::Command as _;
        let copy = crossterm::clipboard::CopyToClipboard::to_clipboard_from(&self.clipboard);
        let mut out = String::new();
        if copy.write_ansi(&mut out).is_ok() {
            self.terminal.extend_from_slice(out.as_bytes());
        }
    }

    fn paste(&mut self) {
        if self.surroundings.ssh {
            let text = self.clipboard.clone();
            self.insert_text(&text);
            return;
        }
        self.pasting = Some(Pasting {
            until: self.now + PASTE_TIMEOUT,
            held: Vec::new(),
        });
        self.jobs.push(Job::GetClipboard);
    }

    fn pasted(&mut self, text: Option<String>) {
        let Some(pasting) = self.pasting.take() else {
            return;
        };
        let text = text.unwrap_or_else(|| self.clipboard.clone());
        self.insert_text(&text);
        for event in pasting.held {
            // Another paste among them holds back the rest again.
            self.input(event);
        }
    }

    // Used by the mouse

    pub(crate) const fn mouse_state(&mut self) -> &mut Mouse {
        &mut self.mouse
    }

    pub(crate) const fn time(&self) -> Instant {
        self.now
    }

    pub(crate) fn clear_message(&mut self) {
        self.message = None;
    }

    /// The text field of the find bar that is being typed in.
    pub(crate) fn find_field(&mut self) -> Option<&mut craft_ui::Input> {
        self.find.as_mut().map(|find| find.bar.active())
    }

    pub(crate) fn focus_replace(&mut self, replace: bool) {
        if let Some(find) = &mut self.find {
            find.bar.in_replace = replace;
        }
    }

    pub(crate) fn scroll_to_line(&mut self, line: usize) {
        let metrics = self.metrics();
        let height = usize::from(self.layout.text.height);
        if let Some(open) = self.active_mut() {
            let text = &open.doc.text;
            open.doc.view.scroll_to_line(text, &metrics, height, line);
        }
    }

    // Shared by the parts below

    /// How the active document is laid out.
    fn metrics(&self) -> Metrics {
        self.metrics_for(self.active())
    }

    /// The file or folder a command is about.
    fn subject(&self) -> Option<PathBuf> {
        if self.focus == Focus::Tree {
            let id = self.tree.selected().unwrap_or(self.tree.root());
            return Some(self.tree.path(id));
        }
        self.active()
            .and_then(|open| open.doc.path.clone())
            .or_else(|| Some(self.tree.root_path().to_path_buf()))
    }

    /// A path for people: relative to the root where possible.
    fn show(&self, path: &Path) -> String {
        let root = self.tree.root_path();
        let shown = match path.strip_prefix(root) {
            Ok(rest) if !rest.as_os_str().is_empty() => rest,
            _ => path,
        };
        shown.to_string_lossy().into_owned()
    }
}

fn stop(cancel: &Cancel) {
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The last part of a path, for messages.
fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
