//! Reversible edits and the editing commands built from them.

use std::ops::Range;

use ropey::{Rope, RopeSlice};

use crate::buffer::Document;
use crate::history::Kind;
use crate::position::{EditSpan, byte_point, line_end, line_start, next_cluster, prev_cluster};
use crate::selection::{Selection, matching_bracket, word_left, word_right};

/// Pieces up to this size are plain strings; larger ones share rope nodes.
const SMALL: usize = 4096;

/// Edits of more lines than this are merged into one change.
const MERGE_ABOVE: usize = 1000;

/// Where deleting a word to the left stops. A line break is deleted on its
/// own, so words on another line are safe.
fn word_start_in_line(text: &Rope, at: usize) -> usize {
    let start = line_start(text, text.char_to_line(at));
    if at == start {
        prev_cluster(text, at)
    } else {
        word_left(text, at).max(start)
    }
}

fn word_end_in_line(text: &Rope, at: usize) -> usize {
    let end = line_end(text, text.char_to_line(at));
    if at >= end {
        next_cluster(text, at)
    } else {
        word_right(text, at).min(end)
    }
}

/// A piece of text that was removed or inserted.
#[derive(Clone, Debug)]
pub enum Fragment {
    Small(String),
    Large(Rope),
}

impl Fragment {
    #[must_use]
    pub fn from_slice(slice: RopeSlice<'_>) -> Self {
        if slice.len_bytes() <= SMALL {
            Self::Small(slice.into())
        } else {
            Self::Large(slice.into())
        }
    }

    #[must_use]
    pub fn from_string(text: String) -> Self {
        if text.len() <= SMALL {
            Self::Small(text)
        } else {
            Self::Large(Rope::from_str(&text))
        }
    }

    #[must_use]
    pub fn len_chars(&self) -> usize {
        match self {
            Self::Small(text) => text.chars().count(),
            Self::Large(rope) => rope.len_chars(),
        }
    }

    #[must_use]
    pub fn len_bytes(&self) -> usize {
        match self {
            Self::Small(text) => text.len(),
            Self::Large(rope) => rope.len_bytes(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len_bytes() == 0
    }

    /// Calls `f` with each contiguous piece, in order.
    pub fn for_each_chunk(&self, mut f: impl FnMut(&str)) {
        match self {
            Self::Small(text) => f(text),
            Self::Large(rope) => rope.chunks().for_each(f),
        }
    }

    fn insert_into(&self, rope: &mut Rope, at: usize) {
        match self {
            Self::Small(text) => rope.insert(at, text),
            Self::Large(piece) => {
                let tail = rope.split_off(at);
                rope.append(piece.clone());
                rope.append(tail);
            }
        }
    }
}

/// One replacement of text at a char index. It can always be undone.
#[derive(Clone, Debug)]
pub struct Change {
    pub at: usize,
    pub removed: Fragment,
    pub inserted: Fragment,
}

impl Change {
    /// Describes replacing `range` of `text` with `with`.
    #[must_use]
    pub fn replace(text: &Rope, range: Range<usize>, with: String) -> Self {
        Self {
            at: range.start,
            removed: Fragment::from_slice(text.slice(range)),
            inserted: Fragment::from_string(with),
        }
    }

    #[must_use]
    pub fn inverse(&self) -> Self {
        Self {
            at: self.at,
            removed: self.inserted.clone(),
            inserted: self.removed.clone(),
        }
    }

    #[must_use]
    pub fn is_noop(&self) -> bool {
        self.removed.is_empty() && self.inserted.is_empty()
    }

    /// Changes `text` and reports the edit in bytes.
    pub fn apply(&self, text: &mut Rope) -> EditSpan {
        let removed_end = self.at + self.removed.len_chars();
        let (start_byte, start) = byte_point(text, self.at);
        let (old_end_byte, old_end) = byte_point(text, removed_end);
        if removed_end > self.at {
            text.remove(self.at..removed_end);
        }
        if !self.inserted.is_empty() {
            self.inserted.insert_into(text, self.at);
        }
        let new_end_char = self.at + self.inserted.len_chars();
        let (new_end_byte, new_end) = byte_point(text, new_end_char);
        EditSpan {
            start_byte,
            old_end_byte,
            new_end_byte,
            start,
            old_end,
            new_end,
        }
    }

    /// Where a char index ends up once this change has been applied.
    #[must_use]
    pub fn map(&self, at: usize) -> usize {
        let removed = self.removed.len_chars();
        let inserted = self.inserted.len_chars();
        if at <= self.at {
            at
        } else if at >= self.at + removed {
            at - removed + inserted
        } else {
            self.at + (at - self.at).min(inserted)
        }
    }
}

/// The smallest single change that turns `old` into `new`.
#[must_use]
pub fn difference(old: &Rope, new: &Rope) -> Change {
    let common = |mut a: ropey::iter::Chars<'_>, mut b: ropey::iter::Chars<'_>, limit: usize| {
        let mut n = 0;
        while n < limit && a.next().is_some_and(|c| Some(c) == b.next()) {
            n += 1;
        }
        n
    };
    let shorter = old.len_chars().min(new.len_chars());
    let prefix = common(old.chars(), new.chars(), shorter);
    let suffix = common(
        old.chars_at(old.len_chars()).reversed(),
        new.chars_at(new.len_chars()).reversed(),
        shorter - prefix,
    );
    Change {
        at: prefix,
        removed: Fragment::from_slice(old.slice(prefix..old.len_chars() - suffix)),
        inserted: Fragment::from_slice(new.slice(prefix..new.len_chars() - suffix)),
    }
}

/// An editing command on a document.
#[derive(Clone, Debug)]
pub enum EditOp {
    /// Typed text; replaces the selection.
    Insert(String),
    /// Pasted text; line breaks are converted to the document's own.
    Paste(String),
    Newline,
    DeleteLeft,
    DeleteRight,
    DeleteWordLeft,
    DeleteWordRight,
    DeleteSelection,
    Indent,
    Unindent,
    ToggleComment {
        line: Option<&'static str>,
        block: Option<(&'static str, &'static str)>,
    },
    /// Replaces one range and puts the cursor after it.
    Replace(Range<usize>, String),
    /// Applies a prepared change and keeps the cursor near where it was.
    Apply(Change),
}

/// A replacement inside one line: position, chars removed, text inserted.
type LineEdit = (usize, usize, String);

impl Document {
    /// Runs an editing command. Returns whether the text changed.
    pub fn edit(&mut self, op: &EditOp) -> bool {
        match op {
            EditOp::Insert(typed) => self.type_text(typed),
            EditOp::Paste(pasted) => {
                let text = self.format.eol.convert(pasted);
                self.replace_selection(text, Kind::Other)
            }
            EditOp::Newline => self.newline(),
            EditOp::DeleteLeft => self.delete_to(prev_cluster, Kind::DeleteLeft),
            EditOp::DeleteRight => self.delete_to(next_cluster, Kind::DeleteRight),
            EditOp::DeleteWordLeft => self.delete_to(word_start_in_line, Kind::Other),
            EditOp::DeleteWordRight => self.delete_to(word_end_in_line, Kind::Other),
            EditOp::DeleteSelection => {
                !self.selection.is_empty() && self.replace_selection(String::new(), Kind::Other)
            }
            EditOp::Indent => self.indent(),
            EditOp::Unindent => self.unindent(),
            EditOp::ToggleComment { line, block } => match (line, block) {
                (Some(token), _) => self.toggle_line_comment(token),
                (None, Some((open, close))) => self.toggle_block_comment(open, close),
                (None, None) => false,
            },
            EditOp::Replace(range, with) => {
                let with = self.format.eol.convert(with);
                let change = Change::replace(&self.text, range.clone(), with);
                let end = change.at + change.inserted.len_chars();
                self.commit(vec![change], Selection::point(end), Kind::Other)
            }
            EditOp::Apply(change) => {
                let after = Selection::new(
                    change.map(self.selection.anchor),
                    change.map(self.selection.head),
                );
                self.commit(vec![change.clone()], after, Kind::Other)
            }
        }
    }

    fn type_text(&mut self, typed: &str) -> bool {
        let head = self.selection.head;
        if self.selection.is_empty() && matches!(typed, ")" | "]" | "}") {
            // A closing bracket on an otherwise blank line lines up with the
            // line that opened it.
            let line = self.text.char_to_line(head);
            let start = line_start(&self.text, line);
            let blank = |c: char| matches!(c, ' ' | '\t');
            if head > start && self.text.slice(start..head).chars().all(blank) {
                let mut probe = self.text.clone();
                probe.insert(head, typed);
                if let Some((_, open)) = matching_bracket(&probe, head, 200_000) {
                    let indent = self.leading_blanks(self.text.char_to_line(open));
                    let text = format!("{indent}{typed}");
                    let change = Change::replace(&self.text, start..head, text);
                    let end = change.at + change.inserted.len_chars();
                    return self.commit(vec![change], Selection::point(end), Kind::Other);
                }
            }
        }
        let kind = if self.selection.is_empty() && !typed.contains('\n') {
            Kind::Typing
        } else {
            Kind::Other
        };
        self.replace_selection(typed.to_owned(), kind)
    }

    fn replace_selection(&mut self, with: String, kind: Kind) -> bool {
        let change = Change::replace(&self.text, self.selection.range(), with);
        let end = change.at + change.inserted.len_chars();
        self.commit(vec![change], Selection::point(end), kind)
    }

    fn delete_to(&mut self, target: fn(&Rope, usize) -> usize, kind: Kind) -> bool {
        if !self.selection.is_empty() {
            return self.replace_selection(String::new(), Kind::Other);
        }
        let head = self.selection.head;
        let other = target(&self.text, head);
        let range = head.min(other)..head.max(other);
        if range.is_empty() {
            return false;
        }
        let at = range.start;
        let change = Change::replace(&self.text, range, String::new());
        self.commit(vec![change], Selection::point(at), kind)
    }

    /// The spaces and tabs a line begins with.
    fn leading_blanks(&self, line: usize) -> String {
        self.text
            .line(line)
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .collect()
    }

    fn newline(&mut self) -> bool {
        let range = self.selection.range();
        let line = self.text.char_to_line(range.start);
        let column = range.start - line_start(&self.text, line);
        let indent: String = self.leading_blanks(line).chars().take(column).collect();
        let eol = self.format.eol.as_str();
        let before = (column > 0).then(|| self.text.char(range.start - 1));
        let after = self.text.get_char(range.end);

        let mut text = format!("{eol}{indent}");
        let mut cursor = range.start;
        let opens =
            matches!(before, Some('{' | '[' | '(')) || before == Some(':') && self.colon_indents;
        if opens {
            text.push_str(&self.indent.unit());
            cursor += text.chars().count();
            let pair = (before, after);
            if matches!(
                pair,
                (Some('{'), Some('}')) | (Some('['), Some(']')) | (Some('('), Some(')'))
            ) {
                text.push_str(eol);
                text.push_str(&indent);
            }
        } else {
            cursor += text.chars().count();
        }
        let change = Change::replace(&self.text, range, text);
        self.commit(vec![change], Selection::point(cursor), Kind::Other)
    }

    /// Lines touched by the selection. A selection that ends at the very
    /// start of a line does not include that line.
    fn selected_lines(&self) -> Range<usize> {
        let range = self.selection.range();
        let first = self.text.char_to_line(range.start);
        let mut last = self.text.char_to_line(range.end);
        if last > first && range.end == line_start(&self.text, last) {
            last -= 1;
        }
        first..last + 1
    }

    fn indent(&mut self) -> bool {
        let lines = self.selected_lines();
        if self.selection.is_empty() || lines.len() == 1 && !self.whole_line_selected() {
            let unit = if self.indent.tabs {
                "\t".to_owned()
            } else {
                let start = self.selection.range().start;
                let line = self.text.char_to_line(start);
                let from = line_start(&self.text, line);
                let col = crate::position::char_to_col(&self.text, from, start, self.indent.width);
                " ".repeat(self.indent.width - col % self.indent.width)
            };
            return self.replace_selection(unit, Kind::Other);
        }
        let unit = self.indent.unit();
        let edits = lines
            .filter(|line| line_start(&self.text, *line) < line_end(&self.text, *line))
            .map(|line| (line_start(&self.text, line), 0, unit.clone()))
            .collect();
        self.edit_lines(edits)
    }

    fn whole_line_selected(&self) -> bool {
        let range = self.selection.range();
        let line = self.text.char_to_line(range.start);
        range.start == line_start(&self.text, line) && range.end >= line_end(&self.text, line)
    }

    fn unindent(&mut self) -> bool {
        let width = self.indent.width;
        let edits = self
            .selected_lines()
            .filter_map(|line| {
                let mut spaces = 0;
                for c in self.text.line(line).chars() {
                    match c {
                        '\t' if spaces == 0 => {
                            spaces = 1;
                            break;
                        }
                        ' ' if spaces < width => spaces += 1,
                        _ => break,
                    }
                }
                (spaces > 0).then(|| (line_start(&self.text, line), spaces, String::new()))
            })
            .collect();
        self.edit_lines(edits)
    }

    fn toggle_line_comment(&mut self, token: &str) -> bool {
        let lines: Vec<(usize, String)> = self
            .selected_lines()
            .map(|line| (line, self.leading_blanks(line)))
            .filter(|(line, blanks)| {
                line_start(&self.text, *line) + blanks.len() < line_end(&self.text, *line)
            })
            .collect();
        let starts_with = |at: usize, what: &str| {
            let mut chars = self.text.chars_at(at);
            what.chars().all(|c| chars.next() == Some(c))
        };
        let content = |(line, blanks): &(usize, String)| {
            line_start(&self.text, *line) + blanks.chars().count()
        };
        let commented = !lines.is_empty() && lines.iter().all(|l| starts_with(content(l), token));
        let edits = if commented {
            lines
                .iter()
                .map(|l| {
                    let at = content(l);
                    let len = token.chars().count();
                    let space = usize::from(starts_with(at + len, " "));
                    (at, len + space, String::new())
                })
                .collect()
        } else {
            // Align the markers with the least indented line.
            let column = lines.iter().map(|(_, b)| b.chars().count()).min();
            lines
                .iter()
                .map(|(line, _)| {
                    let at = line_start(&self.text, *line) + column.unwrap_or(0);
                    (at, 0, format!("{token} "))
                })
                .collect()
        };
        self.edit_lines(edits)
    }

    fn toggle_block_comment(&mut self, open: &str, close: &str) -> bool {
        let lines: Vec<(usize, usize, String)> = self
            .selected_lines()
            .map(|line| {
                let start = line_start(&self.text, line) + self.leading_blanks(line).len();
                let end = line_end(&self.text, line).max(start);
                (start, end, String::from(self.text.slice(start..end)))
            })
            .filter(|(start, end, _)| start < end)
            .collect();
        let inner = |body: &str| -> Option<(usize, usize)> {
            let rest = body.strip_prefix(open)?;
            let rest = rest.trim_end().strip_suffix(close)?;
            let lead = open.len() + usize::from(rest.starts_with(' '));
            let core = rest.trim_start_matches(' ');
            let tail = close.len() + usize::from(core.ends_with(' '));
            Some((lead, tail + body.len() - body.trim_end().len()))
        };
        let commented = !lines.is_empty() && lines.iter().all(|(_, _, body)| inner(body).is_some());
        let mut edits = Vec::with_capacity(lines.len() * 2);
        for (start, end, body) in &lines {
            if commented {
                if let Some((lead, tail)) = inner(body) {
                    edits.push((*start, lead, String::new()));
                    edits.push((end - tail, tail, String::new()));
                }
            } else {
                edits.push((*start, 0, format!("{open} ")));
                edits.push((*end, 0, format!(" {close}")));
            }
        }
        self.edit_lines(edits)
    }

    /// Applies ordered, separate replacements as one undoable step.
    fn edit_lines(&mut self, edits: Vec<LineEdit>) -> bool {
        if edits.is_empty() {
            return false;
        }
        let mut selection = self.selection;
        let changes = if edits.len() > MERGE_ABOVE {
            let merged = merge(&self.text, &edits);
            let grow = |at: usize| {
                let mut shifted = at;
                for (pos, removed, inserted) in &edits {
                    if *pos < at {
                        shifted = shifted - (*removed).min(at - pos) + inserted.chars().count();
                    }
                }
                shifted
            };
            selection = Selection::new(grow(selection.anchor), grow(selection.head));
            vec![merged]
        } else {
            let mut changes = Vec::with_capacity(edits.len());
            let mut offset = 0isize;
            for (at, removed, inserted) in edits {
                let removed = Fragment::from_slice(self.text.slice(at..at + removed));
                let change = Change {
                    at: at.saturating_add_signed(offset),
                    removed,
                    inserted: Fragment::from_string(inserted),
                };
                offset += change.inserted.len_chars().cast_signed()
                    - change.removed.len_chars().cast_signed();
                selection.anchor = change.map(selection.anchor);
                selection.head = change.map(selection.head);
                changes.push(change);
            }
            changes
        };
        self.commit(changes, selection, Kind::Other)
    }
}

/// Folds many ordered replacements into one change that spans them all.
#[must_use]
pub fn merge(text: &Rope, edits: &[LineEdit]) -> Change {
    let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
        return Change {
            at: 0,
            removed: Fragment::Small(String::new()),
            inserted: Fragment::Small(String::new()),
        };
    };
    let range = first.0..last.0 + last.1;
    let mut out = String::with_capacity(text.slice(range.clone()).len_bytes());
    let mut copied = range.start;
    for (at, removed, inserted) in edits {
        text.slice(copied..*at)
            .chunks()
            .for_each(|c| out.push_str(c));
        out.push_str(inserted);
        copied = at + removed;
    }
    Change::replace(text, range, out)
}
