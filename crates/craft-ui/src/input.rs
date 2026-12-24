//! A single line of editable text.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;
use unicode_segmentation::UnicodeSegmentation;

use crate::paint;
use crate::palette::Palette;

/// Text with a cursor and a selection, both as byte offsets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    text: String,
    cursor: usize,
    anchor: usize,
}

/// How to move in or change an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

impl Input {
    /// Starts with everything selected, so typing replaces it.
    #[must_use]
    pub fn selected(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            cursor: text.len(),
            anchor: 0,
            text,
        }
    }

    /// Starts with only the first `len` bytes selected.
    #[must_use]
    pub fn select_first(text: impl Into<String>, len: usize) -> Self {
        let text = text.into();
        let len = text.floor_char_boundary(len);
        Self {
            text,
            cursor: len,
            anchor: 0,
        }
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn selection(&self) -> &str {
        &self.text[self.anchor.min(self.cursor)..self.anchor.max(self.cursor)]
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    /// Replaces the selection. Line breaks and controls are left out.
    pub fn insert(&mut self, text: &str) {
        let start = self.anchor.min(self.cursor);
        let end = self.anchor.max(self.cursor);
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        self.text.replace_range(start..end, &clean);
        self.cursor = start + clean.len();
        self.anchor = self.cursor;
    }

    fn target(&self, step: Move) -> usize {
        let before = &self.text[..self.cursor];
        let after = &self.text[self.cursor..];
        match step {
            Move::Left => before.grapheme_indices(true).next_back().map_or(0, |g| g.0),
            Move::Right => self.cursor + after.graphemes(true).next().map_or(0, str::len),
            Move::WordLeft => before
                .unicode_word_indices()
                .next_back()
                .map_or(0, |(at, _)| at),
            Move::WordRight => after
                .unicode_word_indices()
                .next()
                .map_or(self.text.len(), |(at, word)| self.cursor + at + word.len()),
            Move::Start => 0,
            Move::End => self.text.len(),
        }
    }

    pub fn move_by(&mut self, step: Move, extend: bool) {
        let collapse = !extend && self.anchor != self.cursor;
        self.cursor = match step {
            Move::Left if collapse => self.anchor.min(self.cursor),
            Move::Right if collapse => self.anchor.max(self.cursor),
            _ => self.target(step),
        };
        if !extend {
            self.anchor = self.cursor;
        }
    }

    /// Deletes the selection, or up to where `step` leads.
    pub fn delete(&mut self, step: Move) {
        if self.anchor == self.cursor {
            self.cursor = self.target(step);
        }
        self.insert("");
    }

    /// Bytes scrolled out on the left and the column of the cursor.
    fn scroll(&self, room: u16) -> (usize, u16) {
        let room = usize::from(room).max(1);
        let mut start = 0;
        let mut column = paint::width(&self.text[..self.cursor]);
        for cluster in self.text.graphemes(true) {
            if column < room {
                break;
            }
            column -= paint::width(cluster);
            start += cluster.len();
        }
        (start, u16::try_from(column).unwrap_or(0))
    }

    /// Puts the cursor under the mouse.
    pub fn click(&mut self, area: Rect, x: u16, extend: bool) {
        let (start, _) = self.scroll(area.width);
        let mut left = usize::from(x.saturating_sub(area.x));
        let mut at = start;
        for cluster in self.text[start..].graphemes(true) {
            let columns = paint::width(cluster);
            if left < columns {
                break;
            }
            left -= columns;
            at += cluster.len();
        }
        self.cursor = at;
        if !extend {
            self.anchor = at;
        }
    }

    /// Draws the field and returns where its cursor is.
    pub fn draw(&self, buf: &mut Buffer, area: Rect, palette: &Palette) -> Option<Position> {
        paint::fill(buf, area, palette.field);
        if area.width == 0 || area.height == 0 {
            return None;
        }
        let (start, column) = self.scroll(area.width);
        let chosen = self.anchor.min(self.cursor)..self.anchor.max(self.cursor);
        let mut x = area.x;
        for (at, cluster) in self.text[start..].grapheme_indices(true) {
            let columns = u16::try_from(paint::width(cluster)).unwrap_or(1);
            if x + columns > area.right() {
                break;
            }
            let bg = if chosen.contains(&(start + at)) {
                palette.selection
            } else {
                palette.field.bg.unwrap_or(Color::Reset)
            };
            let symbol = paint::glyph(cluster).0;
            paint::cell(buf, x, area.y, columns, symbol, palette.field.bg(bg));
            x += columns;
        }
        Some(Position::new(area.x + column.min(area.width - 1), area.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_like_a_text_field() {
        let mut input = Input::selected("old name");
        input.insert("new\n name");
        assert_eq!(input.text(), "new name");
        input.move_by(Move::WordLeft, false);
        input.delete(Move::Left);
        input.insert("-é");
        assert_eq!(input.text(), "new-éname");
        input.move_by(Move::Left, false);
        input.delete(Move::Right);
        assert_eq!(input.text(), "new-name");
        input.move_by(Move::Start, true);
        assert_eq!(input.selection(), "new-");
        input.move_by(Move::Right, false);
        input.delete(Move::End);
        assert_eq!(input.text(), "new-");
        input.select_all();
        input.delete(Move::Left);
        assert_eq!(input.text(), "");
        input.delete(Move::WordLeft);
        input.move_by(Move::WordRight, false);
    }

    #[test]
    fn clicking_and_scrolling_agree() {
        let area = Rect::new(2, 0, 5, 1);
        let mut input = Input::selected("abcdefghij");
        let (start, column) = input.scroll(5);
        assert_eq!((start, column), (6, 4));
        input.click(area, 3, false);
        input.insert("|");
        assert_eq!(input.text(), "abcdefg|hij");
        let mut name = Input::select_first("main.rs", 4);
        name.insert("lib");
        assert_eq!(name.text(), "lib.rs");
    }
}
