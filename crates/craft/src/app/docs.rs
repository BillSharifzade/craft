//! Open documents: loading, editing, saving, the journal and changes made
//! by other programs.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Instant;

use craft_core::buffer::{MAX_HIGHLIGHT_BYTES, MAX_LINE_BYTES};
use craft_core::position::line_start;
use craft_core::{
    Change, DiskStamp, DocId, Document, EditOp, Encoding, FileFormat, Indent, Metrics, Rope,
    Selection,
};
use craft_fs::journal::Meta;
use craft_fs::load::LoadError;
use craft_fs::save::{Expect, SaveError};
use craft_syntax::registry::Comment;
use craft_syntax::{LangId, Span, shift_spans};

use super::{App, JOURNAL_DELAY, Leaving, name, stop};
use crate::command::{Command, Focus};
use crate::workers::{Cancel, Checked, HighlightJob, Job, JournalJob, Opened, Recovered, SaveJob};

/// A document and what the program knows about it beyond its text.
#[derive(Debug)]
pub struct OpenDoc {
    pub doc: Document,
    pub lang: Option<LangId>,
    /// Colours of the part around the screen, in byte offsets.
    pub spans: Vec<Span>,
    /// The bytes that `spans` describes.
    covered: Range<usize>,
    highlighting: Option<Cancel>,
    /// The highlighter missed edits and has to parse from scratch.
    parse_anew: bool,
    /// The highlighter broke on this file and stays off.
    highlight_failed: bool,
    /// Bring the cursor into view with this many rows around it.
    pub(super) reveal: Option<usize>,
    journal_due: Option<Instant>,
    journaled: bool,
    /// The journal knows an old path and has to be written anew.
    journal_anew: bool,
    saving: Option<Saving>,
    /// Save again once the running save or move is done.
    save_again: bool,
    checking: Option<Cancel>,
    check_again: bool,
    /// The file is gone; holds the history state it had on disk.
    vanished: Option<u64>,
    /// The file changed on disk while there are local edits.
    pub(super) conflict: Option<DiskStamp>,
    close_when_saved: bool,
}

/// A save on its way.
#[derive(Debug)]
struct Saving {
    /// How many unlogged edits it contains.
    logged: usize,
}

/// A file that is being read.
#[derive(Debug)]
pub struct PendingLoad {
    path: PathBuf,
    line: Option<usize>,
    pub(super) cancel: Cancel,
}

impl OpenDoc {
    fn new(doc: Document, lang: Option<LangId>) -> Self {
        Self {
            doc,
            lang,
            spans: Vec::new(),
            covered: 0..0,
            highlighting: None,
            parse_anew: false,
            highlight_failed: false,
            reveal: Some(2),
            journal_due: None,
            journaled: false,
            journal_anew: false,
            saving: None,
            save_again: false,
            checking: None,
            check_again: false,
            vanished: None,
            conflict: None,
            close_when_saved: false,
        }
    }

    #[must_use]
    pub const fn is_saving(&self) -> bool {
        self.saving.is_some()
    }

    pub(super) const fn is_waiting(&self) -> bool {
        self.saving.is_some()
            || self.checking.is_some()
            || self.highlighting.is_some()
            || self.journal_due.is_some()
    }

    pub(super) const fn journal_due(&self) -> Option<Instant> {
        // While saving, the writer could not get to it anyway.
        if self.saving.is_some() {
            None
        } else {
            self.journal_due
        }
    }

    /// Why there are no colours although the language is known.
    #[must_use]
    pub fn highlight_problem(&self) -> Option<&'static str> {
        if self.lang.is_none() {
            None
        } else if self.doc.text.len_bytes() > MAX_HIGHLIGHT_BYTES {
            Some("highlighting off: over 2 MB")
        } else if self.doc.long_lines {
            Some("highlighting off: very long lines")
        } else if self.highlight_failed {
            Some("highlighting off: it failed")
        } else {
            None
        }
    }

    fn meta(&self) -> Meta {
        Meta {
            path: self.doc.path.clone(),
            format: self.doc.format,
            stamp: self.doc.disk,
            cursor: self.doc.selection.head,
        }
    }

    /// Brings everything that depends on the text up to date after edits
    /// from number `from` on.
    fn follow_edits(&mut self, from: usize, now: Instant) {
        for edit in &self.doc.unparsed[from..] {
            shift_spans(&mut self.spans, edit);
        }
        if self.lang.is_none() || self.highlight_problem().is_some() {
            self.doc.unparsed.clear();
            self.spans.clear();
            self.covered = 0..0;
            self.parse_anew = true;
        }
        self.journal_due.get_or_insert(now + JOURNAL_DELAY);
        self.reveal = Some(2);
    }

    /// Asks for new colours when the text or the visible part changed.
    pub(super) fn highlight(&mut self, visible: Range<usize>) -> Option<Job> {
        let lang = self.lang?;
        if self.highlighting.is_some() || self.highlight_problem().is_some() {
            return None;
        }
        let shown = self.covered.start <= visible.start && visible.end <= self.covered.end;
        if shown && self.doc.unparsed.is_empty() {
            return None;
        }
        // One more screen on each side, so scrolling looks ready.
        let extra = visible.len().max(4096);
        let len = self.doc.text.len_bytes();
        let visible = visible.start.saturating_sub(extra)..(visible.end + extra).min(len);
        let cancel = Cancel::default();
        self.highlighting = Some(cancel.clone());
        Some(Job::Highlight(Box::new(HighlightJob {
            doc: self.doc.id,
            lang,
            text: self.doc.text.clone(),
            edits: std::mem::take(&mut self.doc.unparsed),
            anew: std::mem::take(&mut self.parse_anew),
            visible,
            cancel,
        })))
    }

    fn set_lang(&mut self, lang: Option<LangId>) {
        self.lang = lang;
        self.doc.colon_indents = lang.is_some_and(|l| matches!(l.get().id, "python" | "yaml"));
        self.spans.clear();
        self.covered = 0..0;
        self.parse_anew = true;
        self.highlight_failed = false;
    }

    /// Whether closing would lose nothing the user typed.
    pub(super) fn is_clean(&self) -> bool {
        !self.doc.is_modified() || self.vanished == Some(self.doc.history.state())
    }
}

impl App {
    #[must_use]
    pub fn active(&self) -> Option<&OpenDoc> {
        self.doc(self.active?)
    }

    pub(super) fn active_mut(&mut self) -> Option<&mut OpenDoc> {
        self.doc_mut(self.active?)
    }

    pub(super) fn doc(&self, id: DocId) -> Option<&OpenDoc> {
        self.docs.iter().find(|open| open.doc.id == id)
    }

    pub(super) fn doc_mut(&mut self, id: DocId) -> Option<&mut OpenDoc> {
        self.docs.iter_mut().find(|open| open.doc.id == id)
    }

    pub(super) fn doc_at(&self, path: &Path) -> Option<DocId> {
        let mut docs = self.docs.iter();
        docs.find(|open| open.doc.path.as_deref() == Some(path))
            .map(|open| open.doc.id)
    }

    fn title(&self, id: DocId) -> String {
        self.doc(id)
            .map(|open| open.doc.title())
            .unwrap_or_default()
    }

    pub(super) fn metrics_for(&self, open: Option<&OpenDoc>) -> Metrics {
        let area = self.layout.text;
        let wrap = open.is_some_and(|open| open.doc.view.wrap && !open.doc.long_lines);
        Metrics {
            tab: self.config.tab_width,
            // One column stays free for a cursor behind a full row.
            wrap: wrap.then(|| usize::from(area.width).saturating_sub(1).max(1)),
            page: usize::from(area.height).saturating_sub(1).max(1),
        }
    }

    const fn indent(&self) -> Indent {
        Indent {
            tabs: false,
            width: self.config.tab_width,
        }
    }

    // Opening and closing

    pub(super) fn open(&mut self, path: &Path, line: Option<usize>) {
        if let Some(id) = self.doc_at(path) {
            self.activate(id);
            if let Some(line) = line {
                self.go_to_line(line);
            }
            return;
        }
        if let Some(load) = self.loads.iter().position(|load| load.path == path) {
            // Asked for again: this one should be shown in the end.
            let load = self.loads.remove(load);
            self.loads.push(load);
            return;
        }
        let cancel = Cancel::default();
        self.jobs.push(Job::Load {
            path: path.to_path_buf(),
            indent: self.indent(),
            cancel: cancel.clone(),
        });
        self.loads.push(PendingLoad {
            path: path.to_path_buf(),
            line,
            cancel,
        });
    }

    /// Name of the file that is being opened, for the status line.
    pub(super) fn opening(&self) -> Option<String> {
        self.loads.last().map(|load| name(&load.path))
    }

    pub(super) fn loaded(&mut self, path: &Path, result: Result<Box<Opened>, LoadError>) {
        let Some(at) = self.loads.iter().position(|load| load.path == path) else {
            return;
        };
        // Of several files, the one asked for last is shown.
        let is_last = at + 1 == self.loads.len();
        let load = self.loads.remove(at);
        self.dirty = true;
        if self.doc_at(path).is_some() {
            // Restored from the journal while it was being read.
            return self.open(path, load.line);
        }
        let (mut doc, lang) = match result {
            Ok(opened) => {
                let mut doc = self.new_doc(path, opened.loaded.text);
                doc.format = opened.loaded.format;
                doc.disk = Some(opened.loaded.stamp);
                doc.indent = opened.indent;
                doc.long_lines = opened.loaded.longest_line > MAX_LINE_BYTES;
                (doc, opened.lang)
            }
            // A new file, created by its first save.
            Err(LoadError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                let doc = self.new_doc(path, Rope::new());
                (doc, craft_syntax::detect(path, ""))
            }
            Err(LoadError::Cancelled) => return,
            Err(e) => {
                self.warn(format!("{}: {e}", name(path)));
                if self.docs.is_empty() && self.sidebar_visible {
                    self.focus = Focus::Tree;
                }
                return;
            }
        };
        if let Some(line) = load.line {
            doc.go_to_line(line);
        }
        let id = doc.id;
        self.add_doc(doc, lang);
        if is_last || self.active.is_none() {
            self.activate(id);
        }
    }

    fn new_doc(&mut self, path: &Path, text: Rope) -> Document {
        let id = DocId(self.id());
        let mut doc = Document::new(id, Some(path.to_path_buf()), text);
        doc.indent = self.indent();
        doc.view.wrap = self.config.soft_wrap;
        doc
    }

    /// Puts a document into the row of tabs, next to the active one.
    fn add_doc(&mut self, doc: Document, lang: Option<LangId>) {
        let mut open = OpenDoc::new(doc, None);
        open.set_lang(lang);
        let active = self.active;
        let at = self.docs.iter().position(|o| Some(o.doc.id) == active);
        let at = at.map_or(self.docs.len(), |at| at + 1);
        self.docs.insert(at, open);
    }

    pub(super) fn activate(&mut self, id: DocId) {
        if self.doc(id).is_none() {
            return;
        }
        if self.active != Some(id) {
            self.active = Some(id);
            self.chrome.follow_active = true;
            self.query_target_changed();
        }
        if self.focus == Focus::Tree {
            self.focus = Focus::Editor;
        }
        self.ask_about_conflict();
    }

    pub(super) fn step_tab(&mut self, delta: isize) {
        let len = self.docs.len().cast_signed();
        let at = self
            .docs
            .iter()
            .position(|open| Some(open.doc.id) == self.active);
        if let Some(at) = at {
            let next = (at.cast_signed() + delta).rem_euclid(len);
            self.activate(self.docs[next.unsigned_abs()].doc.id);
        }
    }

    pub(super) fn close(&mut self, id: DocId) {
        let Some(open) = self.doc(id) else { return };
        if open.doc.is_modified() {
            self.activate(id);
            self.ask_close(id);
        } else {
            self.drop_doc(id);
        }
    }

    pub(super) fn save_and_close(&mut self, id: DocId) {
        if let Some(open) = self.doc_mut(id) {
            open.close_when_saved = true;
            self.save(id);
        }
    }

    /// Closes a document whatever its state is.
    pub(super) fn drop_doc(&mut self, id: DocId) {
        let Some(at) = self.docs.iter().position(|open| open.doc.id == id) else {
            return;
        };
        let open = self.docs.remove(at);
        for cancel in [&open.highlighting, &open.checking].into_iter().flatten() {
            stop(cancel);
        }
        self.jobs.push(Job::ForgetJournal(id));
        self.jobs.push(Job::CloseSyntax(id));
        if self.active == Some(id) {
            let next = self.docs.get(at.min(self.docs.len().saturating_sub(1)));
            self.active = next.map(|open| open.doc.id);
            self.chrome.follow_active = true;
            match self.active {
                Some(id) => {
                    self.query_target_changed();
                    self.activate(id);
                }
                None => {
                    self.find = None;
                    if self.sidebar_visible {
                        self.focus = Focus::Tree;
                    } else {
                        self.focus = Focus::Editor;
                    }
                }
            }
        }
        // Giving back the memory of a large file takes a moment.
        self.jobs.push(Job::Drop(Box::new(open.doc)));
    }

    // Editing

    pub(super) fn change_active(&mut self, change: impl FnOnce(&mut Document) -> bool) {
        if let Some(id) = self.active {
            self.change_doc(id, change);
        }
    }

    /// The one way to change the text of a document.
    pub(super) fn change_doc(&mut self, id: DocId, change: impl FnOnce(&mut Document) -> bool) {
        let now = self.now;
        if let Some(open) = self.doc_mut(id) {
            let from = open.doc.unparsed.len();
            if change(&mut open.doc) {
                open.follow_edits(from, now);
            }
            open.reveal = Some(2);
        }
    }

    pub(super) fn edit(&mut self, op: &EditOp) {
        self.change_active(|doc| {
            let changed = doc.edit(op);
            // A line may have become too long to highlight or wrap.
            let line = doc.text.char_to_line(doc.selection.head);
            let inserted = match op {
                EditOp::Paste(text) => text.lines().map(str::len).max().unwrap_or(0),
                _ => 0,
            };
            doc.long_lines |= doc.text.line(line).len_bytes().max(inserted) > MAX_LINE_BYTES;
            changed
        });
    }

    pub(super) fn toggle_comment(&mut self) {
        let Some(open) = self.active() else { return };
        let comment = open.lang.map_or(Comment::None, |lang| lang.get().comment);
        let op = match comment {
            Comment::Line(token) => EditOp::ToggleComment {
                line: Some(token),
                block: None,
            },
            Comment::Block(start, end) => EditOp::ToggleComment {
                line: None,
                block: Some((start, end)),
            },
            Comment::None => return self.tell("This kind of file has no comments"),
        };
        self.edit(&op);
    }

    pub(super) fn select(&mut self, selection: Selection, margin: usize) {
        if let Some(open) = self.active_mut() {
            open.doc.history.close_group();
            open.doc.selection = selection.clamp(open.doc.text.len_chars());
            open.reveal = Some(margin);
        }
    }

    pub(super) fn go_to_line(&mut self, line: usize) {
        let height = usize::from(self.layout.text.height);
        if let Some(open) = self.active_mut() {
            open.doc.go_to_line(line);
            // Somewhere in the middle, so the surroundings are visible.
            open.reveal = Some(height / 3);
        }
    }

    pub(super) fn toggle_wrap(&mut self) {
        let Some(open) = self.active_mut() else {
            return;
        };
        if open.doc.long_lines {
            return self.tell("Lines this long are not wrapped");
        }
        open.doc.view.wrap = !open.doc.view.wrap;
        open.doc.view.left = 0;
        open.doc.view.top.row = 0;
        open.reveal = Some(0);
    }

    pub(super) fn scroll(&mut self, rows: isize, cols: isize) {
        let metrics = self.metrics();
        let height = usize::from(self.layout.text.height);
        if let Some(open) = self.active_mut() {
            let text = &open.doc.text;
            open.doc.view.scroll_rows(text, &metrics, height, rows);
            if metrics.wrap.is_none() {
                open.doc.view.left = open.doc.view.left.saturating_add_signed(cols);
            }
        }
    }

    // Saving

    pub(super) fn save(&mut self, id: DocId) {
        let Some(open) = self.doc(id) else { return };
        let Some(path) = open.doc.path.clone() else {
            return self.ask_save_as();
        };
        if !open.doc.is_modified() && open.doc.disk.is_some() {
            if open.saving.is_none() {
                self.tell(format!("{} has no unsaved changes", name(&path)));
            }
            return;
        }
        let expect = open.doc.disk.map_or(Expect::Missing, Expect::Stamp);
        self.save_to(id, path, expect);
    }

    pub(super) fn save_to(&mut self, id: DocId, path: PathBuf, expect: Expect) {
        // A move of this file has to be over first, or the save would
        // bring the old name back.
        let moving = self.running.iter().any(|r| r.moves(&path));
        let Some(open) = self.doc_mut(id) else { return };
        if moving || open.saving.is_some() {
            open.save_again = true;
            return;
        }
        open.doc.history.close_group();
        open.saving = Some(Saving {
            logged: open.doc.unlogged.len(),
        });
        let job = SaveJob {
            doc: id,
            path,
            text: open.doc.text.clone(),
            format: open.doc.format,
            expect,
            state: open.doc.history.state(),
            meta: open.meta(),
        };
        self.jobs.push(Job::Save(Box::new(job)));
    }

    pub(super) fn saved(
        &mut self,
        id: DocId,
        path: PathBuf,
        state: u64,
        result: Result<DiskStamp, SaveError>,
    ) {
        self.dirty = true;
        let now = self.now;
        let Some(open) = self.doc_mut(id) else {
            // Closed in the meantime, which only happens on purpose.
            return;
        };
        let logged = open.saving.take().map_or(0, |saving| saving.logged);
        let again = std::mem::take(&mut open.save_again);
        let stamp = match result {
            Ok(stamp) => stamp,
            Err(e) => {
                open.close_when_saved = false;
                // The edits in it were held back for this save.
                if open.doc.is_modified() {
                    open.journal_due = Some(now);
                }
                self.leaving = Leaving::No;
                self.start_waiting();
                return self.save_failed(id, path, e);
            }
        };
        let renamed = open.doc.path.as_ref() != Some(&path);
        open.doc.path = Some(path.clone());
        open.doc.mark_saved(state, stamp);
        open.vanished = None;
        open.conflict = None;
        // The journal went away with the save.
        open.journaled = false;
        let logged = logged.min(open.doc.unlogged.len());
        open.doc.unlogged.drain(..logged);
        if !open.doc.is_modified() {
            open.doc.unlogged.clear();
            open.journal_due = None;
        }
        if renamed {
            let first: String = open.doc.text.line(0).chars().take(200).collect();
            open.set_lang(craft_syntax::detect(&path, first.trim_end()));
        }
        let close = std::mem::take(&mut open.close_when_saved) && !open.doc.is_modified();
        let check = std::mem::take(&mut open.check_again);
        self.tell(format!("Saved {}", self.show(&path)));
        if renamed && let Some(folder) = path.parent() {
            self.list(folder);
        }
        if again {
            self.save(id);
        } else if close {
            self.drop_doc(id);
        } else if check {
            self.check(id);
        }
        self.start_waiting();
        self.leave();
    }

    fn save_failed(&mut self, id: DocId, path: PathBuf, error: SaveError) {
        let title = name(&path);
        let other = self
            .doc(id)
            .is_some_and(|o| o.doc.path.as_ref() != Some(&path));
        let to = other.then_some(path);
        match error {
            SaveError::Changed => self.ask(
                "Changed on disk",
                vec![
                    format!("Another program changed “{title}” after you opened it."),
                    "Saving now would replace those changes.".to_owned(),
                ],
                vec![
                    ("Cancel", Command::Cancel),
                    ("Replace the file", Command::Overwrite(id, to)),
                    ("Reload the file", Command::Reload(id)),
                ],
            ),
            SaveError::Exists => self.ask(
                "Name already taken",
                vec![format!("“{title}” already exists. Replace it?")],
                vec![
                    ("Cancel", Command::Cancel),
                    ("Replace", Command::Overwrite(id, to)),
                ],
            ),
            SaveError::Unencodable(c, encoding) => self.ask(
                "Cannot be stored",
                vec![
                    format!("“{title}” is stored as {encoding}, which has no “{c}”."),
                    "The file can be changed to UTF-8, which has every character.".to_owned(),
                ],
                vec![
                    ("Cancel", Command::Cancel),
                    ("Save as UTF-8", Command::SaveAsUtf8(id)),
                ],
            ),
            error => self.warn(format!("{title} was not saved: {error}")),
        }
    }

    pub(super) fn overwrite(&mut self, id: DocId, path: Option<PathBuf>) {
        let own = self.doc(id).and_then(|open| open.doc.path.clone());
        if let Some(path) = path.or(own) {
            self.save_to(id, path, Expect::Anything);
        }
    }

    pub(super) fn save_as_utf8(&mut self, id: DocId) {
        if let Some(open) = self.doc_mut(id) {
            open.doc.format.encoding = Encoding::Utf8;
            open.doc.format.bom = false;
            self.save(id);
        }
    }

    // The recovery journal

    /// Sends edits to the journal that are due, or all of them.
    pub(super) fn flush_journals(&mut self, all: bool) {
        for open in &mut self.docs {
            let due = open.journal_due().is_some_and(|due| due <= self.now);
            if !due && !(all && open.journal_due.is_some()) {
                continue;
            }
            open.journal_due = None;
            let changes = std::mem::take(&mut open.doc.unlogged);
            let id = open.doc.id;
            if open.doc.is_modified() {
                open.journaled = true;
                self.jobs.push(Job::Journal(Box::new(JournalJob {
                    doc: id,
                    meta: open.meta(),
                    text: open.doc.text.clone(),
                    state: open.doc.history.state(),
                    changes,
                    anew: std::mem::take(&mut open.journal_anew),
                    replaces: None,
                })));
            } else if std::mem::take(&mut open.journaled) {
                self.jobs.push(Job::ForgetJournal(id));
            }
        }
    }

    pub(super) fn journals_found(&mut self, found: Vec<Recovered>, backups: &[PathBuf]) {
        if let Some(backup) = backups.first() {
            self.warn(format!(
                "A save was interrupted; the original file is kept as {}",
                backup.display()
            ));
        }
        if !found.is_empty() {
            self.recovered = found;
            self.ask_restore();
        }
    }

    /// Opens what was unsaved when an earlier craft ended.
    pub(super) fn restore(&mut self) {
        let mut last = None;
        for old in std::mem::take(&mut self.recovered) {
            let path = old.meta.path.clone();
            let id = match path.as_deref().and_then(|path| self.doc_at(path)) {
                Some(id) => {
                    let text = old.text.clone();
                    self.change_doc(id, |doc| {
                        doc.edit(&EditOp::Apply(craft_core::edit::difference(
                            &doc.text, &text,
                        )))
                    });
                    id
                }
                None => {
                    let path = path.unwrap_or_else(|| self.tree.root_path().join("untitled"));
                    let mut doc = self.new_doc(&path, old.text.clone());
                    doc.format = old.meta.format;
                    doc.indent = Indent::detect(&doc.text, doc.indent);
                    // What is on disk is something else.
                    doc.saved_state = None;
                    doc.long_lines = doc.text.lines().any(|l| l.len_bytes() > MAX_LINE_BYTES);
                    doc.selection = Selection::point(old.meta.cursor.min(doc.text.len_chars()));
                    let first: String = doc.text.line(0).chars().take(200).collect();
                    let lang = craft_syntax::detect(&path, first.trim_end());
                    let id = doc.id;
                    self.add_doc(doc, lang);
                    id
                }
            };
            if let Some(open) = self.doc_mut(id) {
                // A change made since then is noticed when checking.
                open.doc.disk = old.meta.stamp;
                open.journaled = true;
                open.journal_due = None;
                open.doc.unlogged.clear();
                let job = JournalJob {
                    doc: id,
                    meta: open.meta(),
                    text: open.doc.text.clone(),
                    state: open.doc.history.state(),
                    changes: Vec::new(),
                    anew: true,
                    replaces: Some(Box::new(old)),
                };
                self.jobs.push(Job::Journal(Box::new(job)));
            }
            self.check(id);
            last = Some(id);
        }
        if let Some(id) = last {
            self.focus = Focus::Editor;
            self.activate(id);
            self.tell("Restored; nothing is saved yet");
        }
    }

    // Changes made by other programs

    /// Compares a document with its file.
    pub(super) fn check(&mut self, id: DocId) {
        let Some(open) = self.doc_mut(id) else { return };
        let (Some(path), Some(stamp)) = (open.doc.path.clone(), open.doc.disk) else {
            return;
        };
        if open.saving.is_some() || open.checking.is_some() {
            open.check_again = true;
            return;
        }
        let cancel = Cancel::default();
        open.checking = Some(cancel.clone());
        let job = Job::Check {
            doc: id,
            path,
            stamp,
            text: open.doc.text.clone(),
            version: open.doc.version,
            reload: open.is_clean(),
            cancel,
        };
        self.jobs.push(job);
    }

    pub(super) fn checked(&mut self, id: DocId, stamp: &DiskStamp, version: u64, result: Checked) {
        let Some(open) = self.doc_mut(id) else { return };
        open.checking = None;
        let again = std::mem::take(&mut open.check_again);
        // Compared with something that is no longer true: look again.
        let outdated = open.doc.disk.as_ref() != Some(stamp) || open.saving.is_some();
        let typed = open.doc.version != version && matches!(result, Checked::Reloaded { .. });
        if !outdated && !typed {
            self.compared(id, result);
        }
        if outdated || typed || again {
            self.check(id);
        }
    }

    fn compared(&mut self, id: DocId, result: Checked) {
        let now = self.now;
        let Some(open) = self.doc_mut(id) else { return };
        let title = open.doc.title();
        match result {
            Checked::Same => open.is_back(now),
            Checked::Touched(stamp) => {
                open.doc.disk = Some(stamp);
                open.is_back(now);
            }
            Checked::Missing => {
                if open.vanished.is_none() {
                    // The buffer may now be the only copy, so it counts as
                    // unsaved and goes to the journal.
                    open.vanished = Some(open.doc.history.state());
                    open.doc.saved_state = None;
                    open.journal_due.get_or_insert(now + JOURNAL_DELAY);
                    self.warn(format!(
                        "{title} was deleted or moved on disk; its text is kept here"
                    ));
                }
            }
            Checked::Changed(stamp) => {
                open.conflict = Some(stamp);
                self.ask_about_conflict();
            }
            Checked::Reloaded {
                change,
                stamp,
                format,
                longest_line,
            } => {
                self.apply_reload(id, change, stamp, format, longest_line);
                self.tell(format!("{title} changed on disk and was reloaded"));
            }
            Checked::Failed(problem) => {
                self.warn(format!(
                    "{title} changed on disk and cannot be read again: {problem}"
                ));
            }
        }
    }

    /// Takes over the version on disk as one step that can be undone.
    fn apply_reload(
        &mut self,
        id: DocId,
        change: Change,
        stamp: DiskStamp,
        format: FileFormat,
        longest_line: usize,
    ) {
        let now = self.now;
        let Some(open) = self.doc(id) else { return };
        let mut view = open.doc.view;
        let top = line_start(&open.doc.text, view.top.line);
        let top = change.map(top);
        self.change_doc(id, |doc| doc.edit(&EditOp::Apply(change)));
        let Some(open) = self.doc_mut(id) else { return };
        // What was on screen stays there, whatever happened above it.
        view.top.line = open
            .doc
            .text
            .char_to_line(top.min(open.doc.text.len_chars()));
        open.doc.view = view;
        open.reveal = None;
        open.doc.format = format;
        open.doc.long_lines = longest_line > MAX_LINE_BYTES;
        open.doc.mark_saved(open.doc.history.state(), stamp);
        open.doc.unlogged.clear();
        open.journal_due = Some(now);
        open.vanished = None;
        open.conflict = None;
        self.dirty = true;
    }

    pub(super) fn ask_about_conflict(&mut self) {
        let Some(open) = self.active() else { return };
        // Asked again when the open dialog is closed.
        if open.conflict.is_none() || self.overlay.is_some() {
            return;
        }
        let id = open.doc.id;
        let title = open.doc.title();
        self.ask(
            "Changed on disk",
            vec![
                format!("Another program changed “{title}”, and you have unsaved edits."),
                "Reloading can be undone with Ctrl+Z.".to_owned(),
            ],
            vec![
                ("Keep my version", Command::KeepMine(id)),
                ("Reload the file", Command::Reload(id)),
            ],
        );
    }

    /// The user prefers the buffer; saving it will replace the file.
    pub(super) fn keep_mine(&mut self, id: DocId) {
        if let Some(open) = self.doc_mut(id)
            && let Some(stamp) = open.conflict.take()
        {
            open.doc.disk = Some(stamp);
            let title = self.title(id);
            self.tell(format!("Saving will replace the {title} on disk"));
        }
    }

    /// Gives up local edits in favour of the file on disk.
    pub(super) fn reload(&mut self, id: DocId) {
        let Some(open) = self.doc_mut(id) else { return };
        open.conflict = None;
        if let Some(cancel) = open.checking.take() {
            stop(&cancel);
        }
        let (Some(path), Some(stamp)) = (open.doc.path.clone(), open.doc.disk) else {
            return;
        };
        let cancel = Cancel::default();
        open.checking = Some(cancel.clone());
        let job = Job::Check {
            doc: id,
            path,
            stamp,
            text: open.doc.text.clone(),
            version: open.doc.version,
            reload: true,
            cancel,
        };
        self.jobs.push(job);
    }

    // Results of the highlighter

    pub(super) fn highlighted(
        &mut self,
        id: DocId,
        visible: Range<usize>,
        result: Result<Vec<Span>, String>,
        preview: bool,
    ) {
        let is_active = self.active == Some(id);
        let Some(open) = self.doc_mut(id) else { return };
        if !preview {
            open.highlighting = None;
        }
        match result {
            Ok(mut spans) => {
                // Bring them up to date with what was typed since.
                for edit in &open.doc.unparsed {
                    shift_spans(&mut spans, edit);
                }
                open.covered = visible;
                if open.spans != spans {
                    open.spans = spans;
                    self.dirty |= is_active;
                }
                // More may be needed by now, even if nothing changed.
                self.dirty |= is_active && self.needs_highlight(id);
            }
            Err(problem) => {
                open.highlight_failed = true;
                open.spans.clear();
                open.doc.unparsed.clear();
                self.warn(format!("Highlighting was turned off: {problem}"));
            }
        }
    }

    fn needs_highlight(&self, id: DocId) -> bool {
        self.doc(id).is_some_and(|open| {
            let visible = self.visible_bytes(open);
            !open.doc.unparsed.is_empty()
                || visible.start < open.covered.start
                || visible.end > open.covered.end
        })
    }

    /// The part of a document that is on screen.
    pub(super) fn visible_bytes(&self, open: &OpenDoc) -> Range<usize> {
        let text = &open.doc.text;
        let first = open.doc.view.top.line.min(text.len_lines() - 1);
        let last = (first + usize::from(self.layout.text.height)).min(text.len_lines());
        text.line_to_byte(first)..text.line_to_byte(last)
    }

    // Following files that were moved or deleted here

    /// Open documents at a path or inside a folder.
    pub(super) fn docs_below(&self, path: &Path) -> Vec<DocId> {
        let inside = |open: &&OpenDoc| {
            let own = open.doc.path.as_deref();
            own.is_some_and(|own| own.starts_with(path))
        };
        let docs = self.docs.iter().filter(inside);
        docs.map(|open| open.doc.id).collect()
    }

    /// Points open documents to the new place of their file.
    pub(super) fn follow_move(&mut self, from: &Path, to: &Path) {
        let now = self.now;
        for id in self.docs_below(from) {
            let Some(open) = self.doc_mut(id) else {
                continue;
            };
            let Some(path) = &open.doc.path else { continue };
            let rest = path.strip_prefix(from).unwrap_or(Path::new(""));
            let new = if rest.as_os_str().is_empty() {
                to.to_path_buf()
            } else {
                to.join(rest)
            };
            let first: String = open.doc.text.line(0).chars().take(200).collect();
            let lang = craft_syntax::detect(&new, first.trim_end());
            open.doc.path = Some(new);
            if lang != open.lang {
                open.set_lang(lang);
            }
            if open.doc.is_modified() {
                open.journal_anew = true;
                open.journal_due.get_or_insert(now);
            }
        }
    }

    /// Saves that had to wait for a move.
    pub(super) fn save_waiting(&mut self) {
        let waiting = self.docs.iter_mut().filter(|open| open.saving.is_none());
        let waiting: Vec<DocId> = waiting
            .filter_map(|open| std::mem::take(&mut open.save_again).then_some(open.doc.id))
            .collect();
        waiting.into_iter().for_each(|id| self.save(id));
    }
}

impl OpenDoc {
    /// The file has the contents it had when it was last read or written.
    fn is_back(&mut self, now: Instant) {
        if let Some(state) = self.vanished.take() {
            self.doc.saved_state = Some(state);
            self.journal_due.get_or_insert(now);
        }
    }
}
