//! The text area with line numbers, selection and scrollbar.

use std::ops::{ControlFlow, Range};

use craft_core::position::{self, From, RowPos, last_line, line_rows, walk};
use craft_core::{Document, Metrics};
use craft_syntax::{Span, Token};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Style};

use crate::layout::Layout;
use crate::paint;
use crate::palette::Palette;

/// A document and everything drawn on top of it.
#[derive(Clone, Copy, Debug)]
pub struct EditorView<'a> {
    pub doc: &'a Document,
    pub metrics: Metrics,
    /// Highlighting, ordered by byte offset.
    pub spans: &'a [Span],
    /// Search hits on screen as ordered char ranges.
    pub found: &'a [Range<usize>],
    /// The bracket at the cursor and its partner.
    pub brackets: Option<(usize, usize)>,
    pub focused: bool,
}

/// Background of a character, by what covers it.
struct Covers<'a> {
    selection: Range<usize>,
    found: &'a [Range<usize>],
    brackets: Option<(usize, usize)>,
}

impl Covers<'_> {
    fn background(&self, at: usize, palette: &Palette) -> Option<Color> {
        if self.selection.contains(&at) {
            return Some(palette.selection);
        }
        let next = self.found.partition_point(|r| r.end <= at);
        if self.found.get(next).is_some_and(|r| r.contains(&at)) {
            return Some(palette.found);
        }
        let on_bracket = self.brackets.is_some_and(|(a, b)| at == a || at == b);
        on_bracket.then_some(palette.bracket)
    }
}

/// Draws the visible lines; the cost does not depend on the file size.
pub fn draw(
    buf: &mut Buffer,
    view: &EditorView<'_>,
    palette: &Palette,
    layout: &Layout,
) -> Option<Position> {
    let doc = view.doc;
    let text = &doc.text;
    let area = layout.text;
    let last = last_line(text);
    let current = text.char_to_line(doc.selection.head);
    let covers = Covers {
        selection: doc.selection.range(),
        found: view.found,
        brackets: view.brackets,
    };
    let mut cursor = None;
    let mut rows = Vec::new();
    let mut number = String::new();
    let mut at = doc.view.top;
    let mut y = 0;
    while y < area.height && at.line <= last {
        line_rows(text, at.line, &view.metrics, &mut rows);
        let line_end = position::line_end(text, at.line);
        for row in at.row.min(rows.len() - 1)..rows.len() {
            if y == area.height {
                break;
            }
            let screen_y = area.y + y;
            if row == 0 && layout.gutter.width > 0 {
                use std::fmt::Write;
                number.clear();
                let _ = write!(number, "{}", at.line + 1);
                let style = if at.line == current {
                    palette.gutter_current
                } else {
                    palette.gutter
                };
                let right = layout.gutter.right() - 2;
                paint::put_right(
                    buf,
                    right + 1,
                    screen_y,
                    layout.gutter.width - 1,
                    &number,
                    style,
                );
            }
            let end = rows.get(row + 1).copied().unwrap_or(line_end);
            let last_row = row + 1 == rows.len();
            let line = Row {
                start: rows[row],
                end,
                last: last_row,
                area: Rect::new(area.x, screen_y, area.width, 1),
            };
            if let Some(x) = draw_row(buf, view, palette, &covers, &line) {
                cursor = Some(Position::new(x, screen_y));
            }
            y += 1;
        }
        at = RowPos {
            line: at.line + 1,
            row: 0,
        };
    }
    paint::scrollbar(
        buf,
        layout.scroll,
        last + 1,
        doc.view.top.line,
        palette.thumb,
    );
    cursor.filter(|_| view.focused)
}

struct Row {
    start: usize,
    end: usize,
    /// Last screen row of its line.
    last: bool,
    area: Rect,
}

/// Draws one screen row and returns the column of the cursor, if it is here.
fn draw_row(
    buf: &mut Buffer,
    view: &EditorView<'_>,
    palette: &Palette,
    covers: &Covers<'_>,
    row: &Row,
) -> Option<u16> {
    let text = &view.doc.text;
    let head = view.doc.selection.head;
    let left = if view.metrics.wrap.is_some() {
        0
    } else {
        view.doc.view.left
    };
    let room = usize::from(row.area.width);
    let mut cursor = None;
    let mut token_at = usize::MAX;
    let mut token_style: (Token, Style) = (Token::Plain, palette.text);
    let mut cut = false;

    let stop = walk(
        text,
        row.start,
        row.end,
        view.metrics.tab,
        From::Col(left),
        |c| {
            let Some(column) = c.col.checked_sub(left) else {
                // Half of a wide character is scrolled out; leave it blank.
                return ControlFlow::Continue(());
            };
            if column >= room {
                cut = true;
                return ControlFlow::Break(());
            }
            let x = row.area.x + u16::try_from(column).unwrap_or(0);
            if c.char_idx == head {
                cursor = Some(x);
            }
            // Spans are ordered; start with a search, then step along.
            if token_at == usize::MAX {
                token_at = view.spans.partition_point(|s| s.end <= c.byte);
            }
            while view.spans.get(token_at).is_some_and(|s| s.end <= c.byte) {
                token_at += 1;
            }
            let token = match view.spans.get(token_at) {
                Some(span) if span.start <= c.byte => span.token,
                _ => Token::Plain,
            };
            if token != token_style.0 {
                token_style = (token, palette.token(token));
            }
            let mut style = token_style.1;
            if let Some(bg) = covers.background(c.char_idx, palette) {
                style = style.bg(bg);
            }
            let columns = u16::try_from(c.width.min(room - column)).unwrap_or(1);
            let (symbol, stand_in) = if c.text == "\t" || c.width > room - column {
                (" ", false)
            } else {
                paint::glyph(c.text)
            };
            if stand_in {
                style = style.fg(palette.gutter.fg.unwrap_or(Color::Reset));
            }
            paint::cell(buf, x, row.area.y, columns, symbol, style);
            ControlFlow::Continue(())
        },
    );

    if row.last && !cut {
        let column = stop
            .col
            .checked_sub(left)
            .filter(|c| *c < room.max(1))
            .and_then(|c| u16::try_from(c).ok());
        if let Some(column) = column {
            let x = row.area.x + column;
            if head == row.end {
                cursor = Some(x);
            }
            // A selected line break shows as one selected cell.
            if covers.selection.contains(&row.end) && row.area.width > column {
                paint::cell(
                    buf,
                    x,
                    row.area.y,
                    1,
                    " ",
                    palette.text.bg(palette.selection),
                );
            }
        }
    }
    cursor
}

/// Draws the area shown when no file is open.
pub fn draw_empty(buf: &mut Buffer, hints: &[(&str, &str)], palette: &Palette, area: Rect) {
    let rows = u16::try_from(hints.len()).unwrap_or(0);
    if area.height < rows + 2 || area.width < 30 {
        return;
    }
    let top = area.y + (area.height - rows) / 2;
    let middle = area.x + area.width / 2;
    for (y, (key, what)) in (top..).zip(hints) {
        paint::put_right(buf, middle - 1, y, 14, key, palette.text);
        paint::put(buf, middle + 1, y, 20, what, palette.gutter);
    }
}
