//! An open document: its text, its cursor and how it is stored on disk.

use std::path::PathBuf;
use std::time::SystemTime;

use ropey::Rope;

use crate::edit::Change;
use crate::history::{History, Kind};
use crate::position::{
    EditSpan, Metrics, RowPos, char_to_col, last_line, line_start, row_of, row_range, step_rows,
};
use crate::selection::{Motion, Selection, apply_motion};

/// Identifies a document for as long as the program runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocId(pub u64);

/// How characters are stored in the file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    #[default]
    Utf8,
    Utf16Le,
    Utf16Be,
    /// One byte per character. Every byte sequence survives a round trip.
    Latin1,
}

impl Encoding {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Latin1 => "Latin-1",
        }
    }
}

/// The line break used for newly inserted lines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Eol {
    #[default]
    Lf,
    CrLf,
}

impl Eol {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }

    /// Rewrites every line break in `text` to this one.
    #[must_use]
    pub fn convert(self, text: &str) -> String {
        let unix = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.to_owned()
        };
        match self {
            Self::Lf => unix,
            Self::CrLf => unix.replace('\n', "\r\n"),
        }
    }
}

/// Everything besides the text that a save must reproduce.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileFormat {
    pub encoding: Encoding,
    pub bom: bool,
    pub eol: Eol,
    /// The file mixes line endings; they are kept exactly as they are.
    pub mixed_eol: bool,
}

impl FileFormat {
    #[must_use]
    pub const fn eol_name(&self) -> &'static str {
        match (self.mixed_eol, self.eol) {
            (true, _) => "Mixed",
            (false, Eol::Lf) => "LF",
            (false, Eol::CrLf) => "CRLF",
        }
    }
}

/// What a file looked like when it was last read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskStamp {
    pub mtime: SystemTime,
    pub size: u64,
    pub hash: u64,
}

/// Indentation used in a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indent {
    pub tabs: bool,
    pub width: usize,
}

impl Default for Indent {
    fn default() -> Self {
        Self {
            tabs: false,
            width: 4,
        }
    }
}

impl Indent {
    #[must_use]
    pub fn unit(self) -> String {
        if self.tabs {
            "\t".to_owned()
        } else {
            " ".repeat(self.width)
        }
    }

    /// Guesses the indentation of existing text from its first lines.
    #[must_use]
    pub fn detect(text: &Rope, default: Self) -> Self {
        let mut tabs = 0usize;
        let mut spaces = 0usize;
        let mut steps = [0usize; 9];
        let mut previous = 0usize;
        for line in text.lines().take(2000) {
            let mut width = 0usize;
            let mut content = None;
            for c in line.chars().take(200) {
                match c {
                    '\t' if width == 0 => {
                        tabs += 1;
                        content = None;
                        break;
                    }
                    ' ' => width += 1,
                    _ => {
                        content = Some(c);
                        break;
                    }
                }
            }
            // Blank lines and block comment stars say nothing.
            if content.is_none_or(|c| c == '\n' || c == '\r' || c == '*') {
                continue;
            }
            if width > 0 {
                spaces += 1;
            }
            let step = width.abs_diff(previous);
            if (2..=8).contains(&step) {
                steps[step] += 1;
            }
            previous = width;
        }
        if tabs > spaces {
            return Self {
                tabs: true,
                width: default.width,
            };
        }
        let best = (2..=8).rev().max_by_key(|w| steps[*w]);
        match best {
            Some(width) if spaces > 0 && steps[width] > 0 => Self { tabs: false, width },
            _ => default,
        }
    }
}

/// The part of a document that is on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ViewState {
    pub top: RowPos,
    /// First visible column when lines are not wrapped.
    pub left: usize,
    pub wrap: bool,
}

impl ViewState {
    /// The furthest the view can scroll down.
    fn lowest_top(text: &Rope, metrics: &Metrics, height: usize) -> RowPos {
        let end = row_of(text, text.len_chars(), metrics);
        step_rows(
            text,
            end,
            -(height.saturating_sub(1).cast_signed()),
            metrics,
        )
    }

    pub fn scroll_rows(&mut self, text: &Rope, metrics: &Metrics, height: usize, delta: isize) {
        let lowest = Self::lowest_top(text, metrics, height);
        self.top = step_rows(text, self.top, delta, metrics).min(lowest);
    }

    pub fn scroll_to_line(&mut self, text: &Rope, metrics: &Metrics, height: usize, line: usize) {
        let lowest = Self::lowest_top(text, metrics, height);
        self.top = RowPos { line, row: 0 }.min(lowest);
    }

    /// Scrolls as little as needed to bring `head` into a `width`×`height`
    /// view, leaving `margin` rows around it.
    pub fn reveal(
        &mut self,
        text: &Rope,
        head: usize,
        metrics: &Metrics,
        (width, height): (usize, usize),
        margin: usize,
    ) {
        if width == 0 || height == 0 {
            return;
        }
        let margin = margin.min((height - 1) / 2).cast_signed();
        let at = row_of(text, head, metrics);
        let highest = step_rows(text, at, margin + 1 - height.cast_signed(), metrics);
        let lowest = step_rows(text, at, -margin, metrics);
        self.top = self.top.clamp(highest.min(lowest), lowest);
        self.top = self.top.min(Self::lowest_top(text, metrics, height));
        if metrics.wrap.is_some() {
            self.left = 0;
            return;
        }
        let col = char_to_col(text, line_start(text, at.line), head, metrics.tab);
        if col < self.left {
            self.left = col.saturating_sub(width / 4);
        } else if col >= self.left + width {
            self.left = col + 1 + width / 4 - width;
        }
    }
}

/// Text above this size, or with longer lines, is shown without highlighting.
pub const MAX_HIGHLIGHT_BYTES: usize = 2 << 20;
pub const MAX_LINE_BYTES: usize = 20_000;

/// An open document.
#[derive(Debug)]
pub struct Document {
    pub id: DocId,
    pub path: Option<PathBuf>,
    pub text: Rope,
    pub selection: Selection,
    pub history: History,
    /// Bumps on every edit, including undo, so stale results can be dropped.
    pub version: u64,
    /// History state that is on disk; `None` when nothing on disk matches.
    pub saved_state: Option<u64>,
    pub disk: Option<DiskStamp>,
    pub format: FileFormat,
    pub indent: Indent,
    /// A line ending in `:` opens a block, as in Python and YAML.
    pub colon_indents: bool,
    pub view: ViewState,
    /// Very long lines: highlighting and wrapping stay off.
    pub long_lines: bool,
    /// Edits the highlighter has not seen yet.
    pub unparsed: Vec<EditSpan>,
    /// Edits the recovery journal has not seen yet.
    pub unlogged: Vec<Change>,
}

impl Document {
    #[must_use]
    pub fn new(id: DocId, path: Option<PathBuf>, text: Rope) -> Self {
        Self {
            id,
            path,
            text,
            selection: Selection::default(),
            history: History::default(),
            version: 0,
            saved_state: Some(0),
            disk: None,
            format: FileFormat::default(),
            indent: Indent::default(),
            colon_indents: false,
            view: ViewState::default(),
            long_lines: false,
            unparsed: Vec::new(),
            unlogged: Vec::new(),
        }
    }

    /// Whether there are edits that are not on disk.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.saved_state != Some(self.history.state())
    }

    /// Name shown in tabs and messages.
    #[must_use]
    pub fn title(&self) -> String {
        self.path
            .as_deref()
            .and_then(std::path::Path::file_name)
            .map_or_else(
                || "untitled".to_owned(),
                |n| n.to_string_lossy().into_owned(),
            )
    }

    /// Whether the text is small enough to highlight.
    #[must_use]
    pub fn can_highlight(&self) -> bool {
        !self.long_lines && self.text.len_bytes() <= MAX_HIGHLIGHT_BYTES
    }

    pub(crate) fn commit(&mut self, changes: Vec<Change>, after: Selection, kind: Kind) -> bool {
        let changes: Vec<Change> = changes.into_iter().filter(|c| !c.is_noop()).collect();
        if changes.is_empty() {
            self.selection = after.clamp(self.text.len_chars());
            return false;
        }
        for change in &changes {
            self.apply(change);
        }
        let before = self.selection;
        self.selection = after.clamp(self.text.len_chars());
        self.history.record(changes, before, self.selection, kind);
        true
    }

    fn apply(&mut self, change: &Change) {
        let span = change.apply(&mut self.text);
        self.unparsed.push(span);
        self.unlogged.push(change.clone());
        self.version += 1;
    }

    pub fn undo(&mut self) -> bool {
        let Some(group) = self.history.undo() else {
            return false;
        };
        for change in group.changes.iter().rev() {
            self.apply(&change.inverse());
        }
        self.selection = group.before.clamp(self.text.len_chars());
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(group) = self.history.redo() else {
            return false;
        };
        for change in &group.changes {
            self.apply(change);
        }
        self.selection = group.after.clamp(self.text.len_chars());
        true
    }

    pub fn move_cursor(&mut self, motion: Motion, extend: bool, metrics: &Metrics) {
        self.history.close_group();
        self.selection = apply_motion(&self.text, self.selection, motion, extend, metrics);
    }

    /// Records that `state` is what the disk holds now.
    pub fn mark_saved(&mut self, state: u64, stamp: DiskStamp) {
        self.saved_state = Some(state);
        self.disk = Some(stamp);
        self.history.close_group();
    }

    /// Line and column of the cursor, both counted from one.
    #[must_use]
    pub fn cursor_line_col(&self, tab: usize) -> (usize, usize) {
        let line = self.text.char_to_line(self.selection.head);
        let start = line_start(&self.text, line);
        let col = char_to_col(&self.text, start, self.selection.head, tab);
        (line + 1, col + 1)
    }

    /// Puts the cursor at the start of a line counted from one.
    pub fn go_to_line(&mut self, line: usize) {
        let line = line.saturating_sub(1).min(last_line(&self.text));
        self.history.close_group();
        self.selection = Selection::point(line_start(&self.text, line));
    }

    /// Char index at a screen row and column of the view.
    #[must_use]
    pub fn char_at(&self, metrics: &Metrics, row: isize, col: usize) -> usize {
        let pos = step_rows(&self.text, self.view.top, row, metrics);
        let (start, end) = row_range(&self.text, pos, metrics);
        let left = if metrics.wrap.is_some() {
            0
        } else {
            self.view.left
        };
        crate::position::col_to_char(&self.text, start, end, left + col, metrics.tab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{EditOp, difference};
    use proptest::prelude::*;

    fn doc(text: &str) -> Document {
        Document::new(DocId(1), None, Rope::from_str(text))
    }

    #[test]
    fn deleting_a_word_stays_in_its_line() {
        let mut doc = doc("one two\r\n}\n\n  x");
        let after = |doc: &mut Document, at, op: EditOp| {
            doc.selection = Selection::point(at);
            doc.edit(&op);
            doc.text.to_string()
        };
        let left = || EditOp::DeleteWordLeft;
        let right = || EditOp::DeleteWordRight;
        assert_eq!(after(&mut doc, 15, left()), "one two\r\n}\n\n  ");
        assert_eq!(after(&mut doc, 14, left()), "one two\r\n}\n\n");
        assert_eq!(after(&mut doc, 12, left()), "one two\r\n}\n");
        assert_eq!(after(&mut doc, 9, left()), "one two}\n");
        assert_eq!(after(&mut doc, 7, left()), "one }\n");
        assert_eq!(after(&mut doc, 3, right()), "one\n");
        assert_eq!(after(&mut doc, 3, right()), "one");
        assert_eq!(after(&mut doc, 3, right()), "one");
        assert_eq!(after(&mut doc, 0, left()), "one");
    }

    fn typed(doc: &mut Document, text: &str) {
        for c in text.chars() {
            doc.edit(&EditOp::Insert(c.to_string()));
        }
    }

    #[test]
    fn typing_undoes_word_by_word() {
        let mut d = doc("");
        typed(&mut d, "one two");
        assert!(d.undo());
        assert_eq!(d.text, "one ");
        assert!(d.undo());
        assert_eq!(d.text, "");
        assert!(!d.undo());
        assert!(d.redo() && d.redo());
        assert_eq!(d.text, "one two");
        assert_eq!(d.selection.head, 7);
        assert!(!d.redo());
    }

    #[test]
    fn undoing_back_to_the_saved_text_clears_the_marker() {
        let mut d = doc("a");
        assert!(!d.is_modified());
        d.edit(&EditOp::Insert("x".into()));
        assert!(d.is_modified());
        d.undo();
        assert!(!d.is_modified());
        d.redo();
        assert!(d.is_modified());
        d.undo();
        d.edit(&EditOp::Insert("y".into()));
        assert!(d.is_modified(), "a new branch is not the saved text");
    }

    #[test]
    fn newline_copies_and_grows_indentation() {
        let mut d = doc("    if x {}");
        d.selection = Selection::point(10);
        d.edit(&EditOp::Newline);
        assert_eq!(d.text, "    if x {\n        \n    }");
        assert_eq!(d.selection.head, 19);

        let mut d = doc("\tfoo");
        d.selection = Selection::point(4);
        d.edit(&EditOp::Newline);
        assert_eq!(d.text, "\tfoo\n\t");

        let mut d = doc("def f():");
        d.selection = Selection::point(8);
        d.edit(&EditOp::Newline);
        assert_eq!(d.text, "def f():\n");
        d.undo();
        d.colon_indents = true;
        d.edit(&EditOp::Newline);
        assert_eq!(d.text, "def f():\n    ");
    }

    #[test]
    fn newline_uses_the_file_line_ending() {
        let mut d = doc("a\r\n");
        d.format.eol = Eol::CrLf;
        d.selection = Selection::point(1);
        d.edit(&EditOp::Newline);
        d.edit(&EditOp::Paste("x\ny\r\nz".into()));
        assert_eq!(d.text, "a\r\nx\r\ny\r\nz\r\n");
    }

    #[test]
    fn closing_bracket_lines_up_with_its_partner() {
        let mut d = doc("  fn a() {\n      ");
        d.selection = Selection::point(17);
        d.edit(&EditOp::Insert("}".into()));
        assert_eq!(d.text, "  fn a() {\n  }");
        d.undo();
        assert_eq!(d.text, "  fn a() {\n      ");
    }

    #[test]
    fn indent_and_unindent_whole_lines() {
        let mut d = doc("a\n\n  b\nc");
        d.selection = Selection::new(0, 7);
        d.edit(&EditOp::Indent);
        assert_eq!(d.text, "    a\n\n      b\nc");
        d.edit(&EditOp::Unindent);
        assert_eq!(d.text, "a\n\n  b\nc");
        d.edit(&EditOp::Unindent);
        assert_eq!(d.text, "a\n\nb\nc");
        assert!(!d.edit(&EditOp::Unindent));
    }

    #[test]
    fn tab_key_goes_to_the_next_stop() {
        let mut d = doc("ab");
        d.selection = Selection::point(2);
        d.edit(&EditOp::Indent);
        assert_eq!(d.text, "ab  ");
    }

    #[test]
    fn comments_toggle() {
        let slash = EditOp::ToggleComment {
            line: Some("//"),
            block: None,
        };
        let mut d = doc("  a\n\n    b\n");
        d.selection = Selection::new(0, 10);
        d.edit(&slash);
        assert_eq!(d.text, "  // a\n\n  //   b\n");
        d.edit(&slash);
        assert_eq!(d.text, "  a\n\n    b\n");

        let html = EditOp::ToggleComment {
            line: None,
            block: Some(("<!--", "-->")),
        };
        let mut d = doc("  <p>x</p>\n");
        d.edit(&html);
        assert_eq!(d.text, "  <!-- <p>x</p> -->\n");
        d.edit(&html);
        assert_eq!(d.text, "  <p>x</p>\n");
    }

    #[test]
    fn large_line_edits_are_one_change() {
        let mut d = doc(&"x\n".repeat(3000));
        d.selection = Selection::new(0, d.text.len_chars());
        d.edit(&EditOp::Indent);
        assert_eq!(d.unlogged.len(), 1);
        assert_eq!(d.text, "    x\n".repeat(3000).as_str());
        assert_eq!(d.selection.head, d.text.len_chars());
        d.undo();
        assert_eq!(d.text, "x\n".repeat(3000).as_str());
    }

    #[test]
    fn detects_indentation() {
        let detect = |s: &str| Indent::detect(&Rope::from_str(s), Indent::default());
        assert_eq!(detect("a\n  b\n    c\n  d\n").width, 2);
        assert_eq!(detect("a\n    b\n        c\n").width, 4);
        assert!(detect("a\n\tb\n\t\tc\n").tabs);
        assert_eq!(detect("plain\ntext\n"), Indent::default());
    }

    #[test]
    fn reveal_moves_the_view_only_when_needed() {
        let text = Rope::from_str(&"line\n".repeat(100));
        let m = Metrics {
            tab: 4,
            wrap: None,
            page: 10,
        };
        let mut view = ViewState::default();
        view.reveal(&text, 5 * 5, &m, (20, 10), 0);
        assert_eq!(view.top.line, 0);
        view.reveal(&text, 5 * 50, &m, (20, 10), 0);
        assert_eq!(view.top.line, 41);
        view.reveal(&text, 5 * 45, &m, (20, 10), 0);
        assert_eq!(view.top.line, 41);
        view.reveal(&text, 5 * 41, &m, (20, 10), 2);
        assert_eq!(view.top.line, 39);
        view.scroll_rows(&text, &m, 10, 1000);
        assert_eq!(view.top.line, 91);
    }

    fn any_op() -> impl Strategy<Value = (usize, usize, EditOp)> {
        let op = prop_oneof![
            "[a-c \\t(){}é漢\u{301}]{1,4}".prop_map(EditOp::Insert),
            "[a-c\\r\\n]{0,6}".prop_map(EditOp::Paste),
            Just(EditOp::Newline),
            Just(EditOp::DeleteLeft),
            Just(EditOp::DeleteRight),
            Just(EditOp::DeleteWordLeft),
            Just(EditOp::DeleteWordRight),
            Just(EditOp::DeleteSelection),
            Just(EditOp::Indent),
            Just(EditOp::Unindent),
            Just(EditOp::ToggleComment {
                line: Some("//"),
                block: None
            }),
            Just(EditOp::ToggleComment {
                line: None,
                block: Some(("/*", "*/"))
            }),
        ];
        (any::<usize>(), any::<usize>(), op)
    }

    proptest! {
        #[test]
        fn undo_returns_the_original_text(
            start in "[ab \\t\\n(){}é漢\u{301}]{0,60}",
            crlf in any::<bool>(),
            ops in proptest::collection::vec(any_op(), 1..25),
        ) {
            let mut d = doc(&start);
            if crlf { d.format.eol = Eol::CrLf; }
            let mut mirror = d.text.clone();
            for (a, b, op) in ops {
                let len = d.text.len_chars() + 1;
                d.selection = Selection::new(a % len, b % len);
                d.edit(&op);
                prop_assert!(d.selection.head <= d.text.len_chars());
            }
            // The edit log alone rebuilds the text, as recovery needs.
            for change in &d.unlogged { change.apply(&mut mirror); }
            prop_assert_eq!(&mirror, &d.text);
            let end = d.text.clone();
            while d.undo() {}
            prop_assert_eq!(d.text.to_string(), start.clone());
            prop_assert!(!d.is_modified());
            while d.redo() {}
            prop_assert_eq!(&d.text, &end);
        }

        #[test]
        fn difference_turns_one_text_into_the_other(
            a in "[ab\\né漢]{0,40}", b in "[ab\\né漢]{0,40}",
        ) {
            let (mut old, new) = (Rope::from_str(&a), Rope::from_str(&b));
            difference(&old, &new).apply(&mut old);
            prop_assert_eq!(old, new);
        }
    }
}
