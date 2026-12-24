//! The cursor, the selection and everything that moves them.

use std::ops::Range;

use ropey::Rope;

use crate::position::{
    Metrics, char_to_col, col_to_char, last_line, line_end, line_start, next_cluster, prev_cluster,
    row_of, row_range, step_rows,
};

/// A selection between two char indices; `head` is where the cursor is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
    /// Column that vertical motion tries to return to.
    pub goal: Option<usize>,
}

impl Selection {
    #[must_use]
    pub const fn point(at: usize) -> Self {
        Self::new(at, at)
    }

    #[must_use]
    pub const fn new(anchor: usize, head: usize) -> Self {
        Self {
            anchor,
            head,
            goal: None,
        }
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    /// Keeps the selection inside a text of `len` chars.
    #[must_use]
    pub fn clamp(self, len: usize) -> Self {
        Self::new(self.anchor.min(len), self.head.min(len))
    }
}

/// A way to move the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    PageUp,
    PageDown,
    /// First non-blank character, or column zero when already there.
    LineStart,
    LineEnd,
    TextStart,
    TextEnd,
    To(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Mark,
}

fn class(c: char) -> Class {
    if c.is_whitespace() {
        Class::Space
    } else if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else {
        Class::Mark
    }
}

/// Start of the word before `at`.
#[must_use]
pub fn word_left(text: &Rope, at: usize) -> usize {
    let mut chars = text.chars_at(at);
    let mut pos = at;
    let mut kind = None;
    while let Some(c) = chars.prev() {
        let this = class(c);
        match kind {
            None if this == Class::Space => {}
            None => kind = Some(this),
            Some(k) if k != this => break,
            Some(_) => {}
        }
        pos -= 1;
    }
    pos
}

/// End of the word after `at`.
#[must_use]
pub fn word_right(text: &Rope, at: usize) -> usize {
    let mut pos = at;
    let mut kind = None;
    for c in text.chars_at(at) {
        let this = class(c);
        match kind {
            None if this == Class::Space => {}
            None => kind = Some(this),
            Some(k) if k != this => break,
            Some(_) => {}
        }
        pos += 1;
    }
    pos
}

/// The run of same-class characters around `at`, never crossing a line break.
#[must_use]
pub fn word_at(text: &Rope, at: usize) -> Range<usize> {
    let line = text.char_to_line(at);
    let (start, end) = (line_start(text, line), line_end(text, line));
    if start == end {
        return start..start;
    }
    let inside = at.clamp(start, end - 1);
    let kind = class(text.char(inside));
    let mut left = inside;
    let mut chars = text.chars_at(inside);
    while left > start && chars.prev().is_some_and(|c| class(c) == kind) {
        left -= 1;
    }
    let mut right = inside;
    let mut chars = text.chars_at(inside);
    while right < end && chars.next().is_some_and(|c| class(c) == kind) {
        right += 1;
    }
    left..right
}

/// The whole line around `at`, including its line break.
#[must_use]
pub fn line_at(text: &Rope, at: usize) -> Range<usize> {
    let line = text.char_to_line(at);
    let end = if line >= last_line(text) {
        text.len_chars()
    } else {
        text.line_to_char(line + 1)
    };
    line_start(text, line)..end
}

fn vertical(text: &Rope, sel: Selection, delta: isize, metrics: &Metrics) -> Selection {
    let from = row_of(text, sel.head, metrics);
    let goal = sel.goal.unwrap_or_else(|| {
        let (start, _) = row_range(text, from, metrics);
        char_to_col(text, start, sel.head, metrics.tab)
    });
    let to = step_rows(text, from, delta, metrics);
    let head = if to == from {
        // Already on the first or last row: go to the very end of it.
        if delta < 0 { 0 } else { text.len_chars() }
    } else {
        let (start, end) = row_range(text, to, metrics);
        let at = col_to_char(text, start, end, goal, metrics.tab);
        // The end of a wrapped row is the start of the next one.
        if at == end && end < line_end(text, to.line) {
            prev_cluster(text, at)
        } else {
            at
        }
    };
    Selection {
        anchor: sel.anchor,
        head,
        goal: Some(goal),
    }
}

/// Moves the cursor. Without `extend` the selection collapses.
#[must_use]
pub fn apply_motion(
    text: &Rope,
    sel: Selection,
    motion: Motion,
    extend: bool,
    metrics: &Metrics,
) -> Selection {
    let page = metrics.page.max(1).cast_signed();
    let head = sel.head;
    let mut next = match motion {
        Motion::Left if !extend && !sel.is_empty() => Selection::point(sel.range().start),
        Motion::Right if !extend && !sel.is_empty() => Selection::point(sel.range().end),
        Motion::Left => Selection::new(sel.anchor, prev_cluster(text, head)),
        Motion::Right => Selection::new(sel.anchor, next_cluster(text, head)),
        Motion::WordLeft => Selection::new(sel.anchor, word_left(text, head)),
        Motion::WordRight => Selection::new(sel.anchor, word_right(text, head)),
        Motion::Up => vertical(text, sel, -1, metrics),
        Motion::Down => vertical(text, sel, 1, metrics),
        Motion::PageUp => vertical(text, sel, -page, metrics),
        Motion::PageDown => vertical(text, sel, page, metrics),
        Motion::LineStart => {
            let (row_start, row_end) = row_range(text, row_of(text, head, metrics), metrics);
            let line = text.char_to_line(head);
            let target = if row_start == line_start(text, line) {
                let blanks = text
                    .slice(row_start..row_end)
                    .chars()
                    .take_while(|c| matches!(c, ' ' | '\t'))
                    .count();
                if head == row_start + blanks {
                    row_start
                } else {
                    row_start + blanks
                }
            } else {
                row_start
            };
            Selection::new(sel.anchor, target)
        }
        Motion::LineEnd => {
            let (start, end) = row_range(text, row_of(text, head, metrics), metrics);
            let wrapped = end < line_end(text, text.char_to_line(head));
            let end = if wrapped && end > start {
                prev_cluster(text, end)
            } else {
                end
            };
            Selection::new(sel.anchor, end)
        }
        Motion::TextStart => Selection::new(sel.anchor, 0),
        Motion::TextEnd => Selection::new(sel.anchor, text.len_chars()),
        Motion::To(at) => Selection::new(sel.anchor, at.min(text.len_chars())),
    };
    if !extend {
        next.anchor = next.head;
    }
    next
}

/// Finds the bracket at or before `at` and its partner.
///
/// At most `limit` characters are looked at in either direction.
#[must_use]
pub fn matching_bracket(text: &Rope, at: usize, limit: usize) -> Option<(usize, usize)> {
    let candidates = [Some(at), at.checked_sub(1)];
    candidates
        .into_iter()
        .flatten()
        .find_map(|pos| partner(text, pos, limit).map(|other| (pos, other)))
}

fn partner(text: &Rope, pos: usize, limit: usize) -> Option<usize> {
    const PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];
    let c = text.get_char(pos)?;
    let (open, close) = PAIRS.into_iter().find(|(o, k)| c == *o || c == *k)?;
    let mut depth = 0usize;
    if c == open {
        for (i, other) in text.chars_at(pos).take(limit).enumerate() {
            if other == open {
                depth += 1;
            } else if other == close {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + i);
                }
            }
        }
    } else {
        let mut chars = text.chars_at(pos + 1);
        for i in 0..limit {
            let other = chars.prev()?;
            if other == close {
                depth += 1;
            } else if other == open {
                depth -= 1;
                if depth == 0 {
                    return Some(pos - i);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: Metrics = Metrics {
        tab: 4,
        wrap: None,
        page: 3,
    };

    fn go(text: &str, from: usize, motion: Motion) -> usize {
        apply_motion(
            &Rope::from_str(text),
            Selection::point(from),
            motion,
            false,
            &M,
        )
        .head
    }

    #[test]
    fn words() {
        assert_eq!(go("foo bar.baz", 0, Motion::WordRight), 3);
        assert_eq!(go("foo bar.baz", 3, Motion::WordRight), 7);
        assert_eq!(go("foo bar.baz", 7, Motion::WordRight), 8);
        assert_eq!(go("foo bar.baz", 11, Motion::WordLeft), 8);
        assert_eq!(go("foo bar.baz", 7, Motion::WordLeft), 4);
        assert_eq!(go("foo", 0, Motion::WordLeft), 0);
        let text = Rope::from_str("let föö_1 = 2;\n");
        assert_eq!(word_at(&text, 5), 4..9);
        assert_eq!(word_at(&text, 9), 9..10);
        assert_eq!(word_at(&text, 14), 13..14);
        assert_eq!(word_at(&text, 15), 15..15);
    }

    #[test]
    fn vertical_motion_keeps_its_column() {
        let text = Rope::from_str("long line\nab\nlong line");
        let mut sel = Selection::point(7);
        sel = apply_motion(&text, sel, Motion::Down, false, &M);
        assert_eq!(sel.head, 12);
        sel = apply_motion(&text, sel, Motion::Down, false, &M);
        assert_eq!(sel.head, 20);
        sel = apply_motion(&text, sel, Motion::Down, false, &M);
        assert_eq!(sel.head, text.len_chars());
        sel = apply_motion(&text, Selection::point(3), Motion::Up, false, &M);
        assert_eq!(sel.head, 0);
    }

    #[test]
    fn home_toggles_and_selection_collapses() {
        assert_eq!(go("    x", 5, Motion::LineStart), 4);
        assert_eq!(go("    x", 4, Motion::LineStart), 0);
        assert_eq!(go("    x", 0, Motion::LineStart), 4);
        let text = Rope::from_str("abcdef");
        let sel = Selection::new(1, 4);
        assert_eq!(apply_motion(&text, sel, Motion::Left, false, &M).head, 1);
        assert_eq!(apply_motion(&text, sel, Motion::Right, false, &M).head, 4);
        assert_eq!(
            apply_motion(&text, sel, Motion::Right, true, &M),
            Selection::new(1, 5)
        );
    }

    #[test]
    fn wrapped_rows_are_walked_one_at_a_time() {
        let text = Rope::from_str("aaaa bbbb cccc\nd");
        let m = Metrics { wrap: Some(5), ..M };
        let down = |sel| apply_motion(&text, sel, Motion::Down, false, &m);
        let mut sel = Selection::point(2);
        sel = down(sel);
        assert_eq!(sel.head, 7);
        sel = down(sel);
        assert_eq!(sel.head, 12);
        sel = down(sel);
        assert_eq!(sel.head, 16);
        let end = apply_motion(&text, Selection::point(1), Motion::LineEnd, false, &m);
        assert_eq!(end.head, 4);
    }

    #[test]
    fn brackets() {
        let text = Rope::from_str("f(a[1], {b})");
        assert_eq!(matching_bracket(&text, 1, 100), Some((1, 11)));
        assert_eq!(matching_bracket(&text, 12, 100), Some((11, 1)));
        assert_eq!(matching_bracket(&text, 4, 100), Some((3, 5)));
        assert_eq!(matching_bracket(&text, 1, 5), None);
        assert_eq!(matching_bracket(&Rope::from_str(")("), 0, 9), None);
        assert_eq!(matching_bracket(&Rope::new(), 0, 9), None);
    }
}
