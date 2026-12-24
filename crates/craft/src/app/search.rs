//! Find and replace in the open file.

use craft_core::search::{Query, all_in, first_in};
use craft_core::{Change, DocId, EditOp, Selection};
use craft_ui::{FindBar, Input};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, stop};
use crate::command::{Command, Focus};
use crate::keymap::edit_field;
use crate::workers::{Cancel, Job, Seek};

/// The open find bar.
#[derive(Debug)]
pub struct Find {
    pub bar: FindBar,
    /// Where typing a query starts to look, so that adding letters does not
    /// walk away through the file.
    origin: usize,
    job: Option<(u64, Cancel)>,
    replacing: Option<Cancel>,
    hits: Option<Hits>,
}

/// Every match in one version of the text.
#[derive(Debug)]
struct Hits {
    version: u64,
    starts: Vec<usize>,
    more: bool,
}

impl Find {
    pub(super) const fn is_waiting(&self) -> bool {
        self.job.is_some() || self.replacing.is_some()
    }

    fn query(&self) -> Option<Query> {
        Query::new(self.bar.query.text())
    }

    fn cancel(&mut self) {
        for (_, cancel) in self.job.take().iter() {
            stop(cancel);
        }
    }
}

impl App {
    pub(super) fn open_find(&mut self, replace: bool) {
        let Some(open) = self.active() else {
            return self.tell("Open a file first");
        };
        let range = open.doc.selection.range();
        let origin = range.start;
        let selected = open.doc.text.slice(range).to_string();
        let one_line = !selected.is_empty() && !selected.contains('\n') && selected.len() < 200;
        let old = self.find.take();
        let query = if one_line {
            selected
        } else {
            let old = old.as_ref().map(|find| find.bar.query.text().to_owned());
            old.unwrap_or_else(|| self.last_query.clone())
        };
        let kept = old.and_then(|mut find| {
            find.cancel();
            find.bar.replace
        });
        self.find = Some(Find {
            bar: FindBar {
                query: Input::selected(query),
                replace: replace.then(|| kept.unwrap_or_default()),
                in_replace: false,
                note: String::new(),
            },
            origin,
            job: None,
            replacing: None,
            hits: None,
        });
        self.focus = Focus::Find;
        self.seek(Seek::Nothing);
    }

    pub(super) fn close_find(&mut self) {
        if let Some(mut find) = self.find.take() {
            find.cancel();
            if let Some(cancel) = &find.replacing {
                stop(cancel);
            }
            self.last_query = find.bar.query.text().to_owned();
        }
        if self.focus == Focus::Find {
            self.focus = Focus::Editor;
        }
    }

    /// Another document became active while the bar is open.
    pub(super) fn query_target_changed(&mut self) {
        let origin = self.active().map(|open| open.doc.selection.range().start);
        if let Some(find) = &mut self.find {
            find.cancel();
            find.hits = None;
            find.origin = origin.unwrap_or(0);
            self.seek(Seek::Nothing);
        }
    }

    /// Keys while typing in the bar. Returns whether the key was used.
    pub(super) fn find_key(&mut self, key: &KeyEvent) -> bool {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(find) = &mut self.find else {
            self.focus = Focus::Editor;
            return false;
        };
        let in_replace = find.bar.in_replace;
        match key.code {
            KeyCode::Esc => self.close_find(),
            KeyCode::Enter if in_replace && ctrl => self.replace_all(),
            KeyCode::Enter if in_replace => self.replace_one(),
            KeyCode::Enter => self.find_step(!shift),
            KeyCode::Down => self.find_step(true),
            KeyCode::Up => self.find_step(false),
            KeyCode::Tab | KeyCode::BackTab => {
                find.bar.in_replace = !in_replace && find.bar.replace.is_some();
                find.bar.active().select_all();
            }
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::ALT) => {
                self.replace_all();
            }
            KeyCode::Char('z') if ctrl => self.run(Command::Undo),
            KeyCode::Char('y') if ctrl => self.run(Command::Redo),
            KeyCode::Char('v') if ctrl => self.paste(),
            KeyCode::Char('c' | 'x') if ctrl => {
                let input = find.bar.active();
                let chosen = input.selection().to_owned();
                if key.code == KeyCode::Char('x') {
                    input.insert("");
                }
                if !chosen.is_empty() {
                    self.copy(chosen);
                }
                self.query_changed();
            }
            _ => {
                let before = find.bar.query.text().len();
                let old = find.bar.query.clone();
                if !edit_field(find.bar.active(), key) {
                    return false;
                }
                if find.bar.query.text().len() != before || find.bar.query.text() != old.text() {
                    self.query_changed();
                }
            }
        }
        true
    }

    /// Looks for the query as it is typed.
    pub(super) fn query_changed(&mut self) {
        let Some(find) = &mut self.find else { return };
        find.hits = None;
        let origin = find.origin;
        if find.query().is_none() {
            find.cancel();
            find.bar.note.clear();
            self.select(Selection::point(origin), 2);
        } else {
            self.seek(Seek::Next(origin));
        }
    }

    /// Starts a search in the background, replacing the one before.
    fn seek(&mut self, seek: Seek) {
        let id = self.id();
        let Some(open) = self.active() else { return };
        let text = open.doc.text.clone();
        let Some(find) = &mut self.find else { return };
        find.cancel();
        let Some(query) = find.query() else { return };
        let cancel = Cancel::default();
        find.job = Some((id, cancel.clone()));
        self.jobs.push(Job::Search {
            id,
            text,
            query,
            seek,
            cancel,
        });
    }

    fn step(&mut self, forward: bool) {
        let Some(open) = self.active() else { return };
        let selection = open.doc.selection.range();
        self.seek(if forward {
            Seek::Next(selection.end.max(selection.start))
        } else {
            Seek::Previous(selection.start)
        });
    }

    pub(super) fn find_step(&mut self, forward: bool) {
        if self.find.is_none() {
            // F3 goes on with the last query, without the bar in the way.
            if self.last_query.is_empty() {
                return self.open_find(false);
            }
            let focus = self.focus;
            self.open_find(false);
            if let Some(find) = &mut self.find {
                find.bar.query = Input::selected(self.last_query.clone());
            }
            self.focus = focus;
        }
        self.step(forward);
    }

    fn is_current(&self, id: u64) -> bool {
        self.find
            .as_ref()
            .and_then(|find| find.job.as_ref())
            .is_some_and(|job| job.0 == id)
    }

    pub(super) fn found(&mut self, id: u64, at: Option<usize>) {
        if !self.is_current(id) {
            return;
        }
        self.dirty = true;
        let Some(find) = &mut self.find else { return };
        let len = find.query().map_or(0, |query| query.len_chars());
        match at {
            Some(at) => {
                find.bar.note.clear();
                let height = usize::from(self.layout.text.height);
                self.select(Selection::new(at, at + len), height / 4);
            }
            None => find.bar.note = "No results".to_owned(),
        }
    }

    pub(super) fn counted(&mut self, id: u64, starts: Vec<usize>, more: bool) {
        if !self.is_current(id) {
            return;
        }
        let version = self.active().map_or(0, |open| open.doc.version);
        if let Some(find) = &mut self.find {
            find.job = None;
            find.hits = Some(Hits {
                version,
                starts,
                more,
            });
            self.dirty = true;
        }
    }

    /// Before drawing: the note beside the query, and a new count when the
    /// text is no longer what was counted.
    pub(super) fn refresh_find(&mut self) {
        let Some(open) = self.active() else { return };
        let (version, start) = (open.doc.version, open.doc.selection.range().start);
        let Some(find) = &mut self.find else { return };
        if find.query().is_none() {
            find.bar.note.clear();
            return;
        }
        let Some(hits) = &find.hits else { return };
        if hits.version != version {
            if find.job.is_none() {
                self.seek(Seek::Nothing);
            }
            return;
        }
        let total = hits.starts.len();
        find.bar.note = match hits.starts.binary_search(&start) {
            _ if total == 0 => "No results".to_owned(),
            _ if hits.more => format!("more than {total}"),
            Ok(at) => format!("{} of {total}", at + 1),
            Err(_) if total == 1 => "1 result".to_owned(),
            Err(_) => format!("{total} results"),
        };
    }

    /// The matches among the characters on screen.
    pub(super) fn visible_matches(&self) -> Vec<std::ops::Range<usize>> {
        /// Enough for a screen; very long lines are not searched whole.
        const LIMIT: usize = 64 * 1024;
        let query = self.find.as_ref().and_then(Find::query);
        let (Some(open), Some(query)) = (self.active(), query) else {
            return Vec::new();
        };
        let text = &open.doc.text;
        let bytes = self.visible_bytes(open);
        let start = text.byte_to_char(bytes.start);
        let end = text.byte_to_char(bytes.end).min(start + LIMIT);
        let mut starts = Vec::new();
        all_in(text, &query, start..end, &|| false, &mut starts);
        let len = query.len_chars();
        starts.into_iter().map(|at| at..at + len).collect()
    }

    pub(super) fn replace_one(&mut self) {
        let Some(find) = &self.find else { return };
        let (Some(query), Some(with)) = (find.query(), &find.bar.replace) else {
            return;
        };
        let with = with.text().to_owned();
        let Some(open) = self.active() else { return };
        let range = open.doc.selection.range();
        let is_match = range.len() == query.len_chars()
            && first_in(
                &open.doc.text,
                &query,
                range.start..range.start + 1,
                &|| false,
            ) == Some(range.start);
        // The first press only shows what would be replaced.
        if is_match {
            self.edit(&EditOp::Replace(range, with));
        }
        self.step(true);
    }

    pub(super) fn replace_all(&mut self) {
        let Some(open) = self.active() else { return };
        let (id, version, text) = (open.doc.id, open.doc.version, open.doc.text.clone());
        let Some(find) = &mut self.find else { return };
        let (Some(query), Some(with)) = (find.query(), &find.bar.replace) else {
            return;
        };
        if find.replacing.is_some() {
            return;
        }
        let cancel = Cancel::default();
        let job = Job::ReplaceAll {
            doc: id,
            version,
            text,
            query,
            with: with.text().to_owned(),
            cancel: cancel.clone(),
        };
        find.replacing = Some(cancel);
        self.jobs.push(job);
    }

    pub(super) fn replace_ready(
        &mut self,
        id: DocId,
        version: u64,
        change: Option<(Change, usize)>,
    ) {
        self.dirty = true;
        let Some(find) = &mut self.find else { return };
        find.replacing = None;
        let Some((change, count)) = change else {
            return self.tell("Nothing to replace");
        };
        if self.doc(id).is_none_or(|open| open.doc.version != version) {
            return self.tell("The text changed meanwhile; nothing was replaced");
        }
        self.change_doc(id, |doc| doc.edit(&EditOp::Apply(change)));
        let plural = if count == 1 { "" } else { "s" };
        self.tell(format!("Replaced {count} result{plural}"));
    }
}
