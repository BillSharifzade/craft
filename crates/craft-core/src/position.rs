//! Conversions between char indices, byte offsets, screen columns and rows.
//!
//! This is the only place where `ropey` char indices meet the byte offsets
//! that tree-sitter uses.

use std::ops::ControlFlow;

use ropey::Rope;
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

/// A line and a byte column in it, as tree-sitter counts them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BytePoint {
    pub row: usize,
    pub column: usize,
}

/// One edit expressed in bytes, ready for an incremental parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditSpan {
    pub start_byte: usize,
    pub old_end_byte: usize,
    pub new_end_byte: usize,
    pub start: BytePoint,
    pub old_end: BytePoint,
    pub new_end: BytePoint,
}

impl EditSpan {
    /// Whether nothing was removed.
    #[must_use]
    pub const fn is_insertion(&self) -> bool {
        self.start_byte == self.old_end_byte
    }
}

/// How the text is laid out on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    /// Columns per tab stop.
    pub tab: usize,
    /// Width to wrap at, or `None` when long lines scroll sideways.
    pub wrap: Option<usize>,
    /// Rows a page motion moves by.
    pub page: usize,
}

/// Byte offset and point of a char index.
#[must_use]
pub fn byte_point(text: &Rope, char_idx: usize) -> (usize, BytePoint) {
    let byte = text.char_to_byte(char_idx);
    let row = text.char_to_line(char_idx);
    let column = byte - text.line_to_byte(row);
    (byte, BytePoint { row, column })
}

/// Index of the last line; a text always has at least one.
#[must_use]
pub fn last_line(text: &Rope) -> usize {
    text.len_lines().saturating_sub(1)
}

/// Char index where `line` begins.
#[must_use]
pub fn line_start(text: &Rope, line: usize) -> usize {
    text.line_to_char(line.min(last_line(text)))
}

/// Char index where `line` ends, not counting its line break.
#[must_use]
pub fn line_end(text: &Rope, line: usize) -> usize {
    if line >= last_line(text) {
        return text.len_chars();
    }
    let start = text.line_to_char(line);
    let newline = text.line_to_char(line + 1) - 1;
    if newline > start && text.char(newline - 1) == '\r' {
        newline - 1
    } else {
        newline
    }
}

/// Columns a grapheme cluster takes when it starts at `col`.
#[must_use]
pub fn cluster_width(cluster: &str, col: usize, tab: usize) -> usize {
    match cluster.as_bytes() {
        [b'\t'] => tab - col % tab,
        [_] => 1,
        // Zero-width characters still get a cell, so nothing in a file is
        // invisible and the cursor always has somewhere to be.
        _ => cluster.width().max(1),
    }
}

/// One grapheme cluster on its way to the screen.
#[derive(Clone, Copy, Debug)]
pub struct Cluster<'a> {
    pub text: &'a str,
    pub char_idx: usize,
    pub byte: usize,
    pub col: usize,
    pub width: usize,
}

/// Where a walk starts reporting; everything before it is skipped quickly.
#[derive(Clone, Copy, Debug)]
pub enum From {
    Col(usize),
    Char(usize),
}

/// Where a walk ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop {
    pub char_idx: usize,
    pub byte: usize,
    pub col: usize,
}

fn is_plain(chunk: &str) -> bool {
    // Checked block by block so the compiler can use wide registers.
    chunk.as_bytes().chunks(64).all(|block| {
        block
            .iter()
            .fold(true, |ok, b| ok & (b.wrapping_sub(0x20) < 0x5F))
    })
}

/// Visits the clusters of `start..end`, counting columns from zero at `start`.
///
/// Runs of plain ASCII before `from` are skipped a whole chunk at a time,
/// which keeps very long lines usable.
pub fn walk(
    text: &Rope,
    start: usize,
    end: usize,
    tab: usize,
    from: From,
    mut visit: impl FnMut(Cluster<'_>) -> ControlFlow<()>,
) -> Stop {
    let mut at = Stop {
        char_idx: start,
        byte: text.char_to_byte(start),
        col: 0,
    };
    if start >= end {
        return at;
    }
    let slice = text.slice(start..end);
    let mut chunks = slice.chunks().filter(|c| !c.is_empty()).peekable();
    let mut carry = String::new();
    while let Some(chunk) = chunks.next() {
        let next = chunks.peek();
        let closed = next.is_none_or(|n| n.as_bytes()[0].is_ascii());
        if carry.is_empty() && closed && is_plain(chunk) {
            let skip = match from {
                From::Col(col) => col.saturating_sub(at.col),
                From::Char(idx) => idx.saturating_sub(at.char_idx),
            }
            .min(chunk.len());
            for i in skip..chunk.len() {
                let cluster = Cluster {
                    text: &chunk[i..=i],
                    char_idx: at.char_idx + i,
                    byte: at.byte + i,
                    col: at.col + i,
                    width: 1,
                };
                if visit(cluster).is_break() {
                    return Stop {
                        char_idx: at.char_idx + i,
                        byte: at.byte + i,
                        col: at.col + i,
                    };
                }
            }
            at.char_idx += chunk.len();
            at.byte += chunk.len();
            at.col += chunk.len();
            continue;
        }

        // A cluster may continue in the next chunk, so hold the last one back.
        let is_last = next.is_none();
        carry.push_str(chunk);
        let held = if is_last {
            carry.len()
        } else {
            carry
                .grapheme_indices(true)
                .next_back()
                .map_or(0, |(i, _)| i)
        };
        for cluster in carry[..held].graphemes(true) {
            let width = cluster_width(cluster, at.col, tab);
            let chars = cluster.chars().count();
            let wanted = match from {
                From::Col(col) => at.col + width > col,
                From::Char(idx) => at.char_idx + chars > idx,
            };
            if wanted
                && visit(Cluster {
                    text: cluster,
                    char_idx: at.char_idx,
                    byte: at.byte,
                    col: at.col,
                    width,
                })
                .is_break()
            {
                return at;
            }
            at.char_idx += chars;
            at.byte += cluster.len();
            at.col += width;
        }
        carry.drain(..held);
    }
    at
}

/// Screen column of `target`, counted from the row that starts at `start`.
#[must_use]
pub fn char_to_col(text: &Rope, start: usize, target: usize, tab: usize) -> usize {
    walk(text, start, target, tab, From::Char(target), |_| {
        ControlFlow::Continue(())
    })
    .col
}

/// Char index of the cluster that covers `col` in the row `start..end`.
#[must_use]
pub fn col_to_char(text: &Rope, start: usize, end: usize, col: usize, tab: usize) -> usize {
    walk(text, start, end, tab, From::Col(col), |_| {
        ControlFlow::Break(())
    })
    .char_idx
}

/// The next cluster boundary after `char_idx`.
#[must_use]
pub fn next_cluster(text: &Rope, char_idx: usize) -> usize {
    let len = text.len_chars();
    if char_idx >= len {
        return len;
    }
    let mut chars = text.chars_at(char_idx);
    let first = chars.next().unwrap_or(' ');
    match chars.next() {
        None => return len,
        Some(second) if first != '\r' && first.is_ascii() && second.is_ascii() => {
            return char_idx + 1;
        }
        Some(_) => {}
    }
    let byte = text.char_to_byte(char_idx);
    let (mut chunk, mut chunk_start, ..) = text.chunk_at_byte(byte);
    let mut cursor = GraphemeCursor::new(byte, text.len_bytes(), true);
    loop {
        match cursor.next_boundary(chunk, chunk_start) {
            Ok(Some(boundary)) => return text.byte_to_char(boundary),
            Ok(None) => return len,
            Err(GraphemeIncomplete::NextChunk) => {
                let next = chunk_start + chunk.len();
                (chunk, chunk_start, ..) = text.chunk_at_byte(next);
            }
            Err(GraphemeIncomplete::PreContext(end)) => {
                let (context, context_start, ..) = text.chunk_at_byte(end - 1);
                cursor.provide_context(&context[..end - context_start], context_start);
            }
            Err(_) => return char_idx + 1,
        }
    }
}

/// The cluster boundary before `char_idx`.
#[must_use]
pub fn prev_cluster(text: &Rope, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    let char_idx = char_idx.min(text.len_chars());
    let mut chars = text.chars_at(char_idx);
    let last = chars.prev().unwrap_or(' ');
    match chars.prev() {
        None => return 0,
        Some(before) if last.is_ascii() && before.is_ascii() && before != '\r' => {
            return char_idx - 1;
        }
        Some(_) => {}
    }
    let byte = text.char_to_byte(char_idx);
    let (mut chunk, mut chunk_start, ..) = text.chunk_at_byte(byte.saturating_sub(1));
    let mut cursor = GraphemeCursor::new(byte, text.len_bytes(), true);
    loop {
        match cursor.prev_boundary(chunk, chunk_start) {
            Ok(Some(boundary)) => return text.byte_to_char(boundary),
            Ok(None) => return 0,
            Err(GraphemeIncomplete::PrevChunk) => {
                (chunk, chunk_start, ..) = text.chunk_at_byte(chunk_start - 1);
            }
            Err(GraphemeIncomplete::PreContext(end)) => {
                let (context, context_start, ..) = text.chunk_at_byte(end - 1);
                cursor.provide_context(&context[..end - context_start], context_start);
            }
            Err(_) => return char_idx - 1,
        }
    }
}

/// Fills `rows` with the char index where each screen row of `line` starts.
pub fn line_rows(text: &Rope, line: usize, metrics: &Metrics, rows: &mut Vec<usize>) {
    rows.clear();
    let mut start = line_start(text, line);
    rows.push(start);
    let Some(width) = metrics.wrap else { return };
    let width = width.max(1);
    let end = line_end(text, line);
    loop {
        // Prefer to break after white space; fall back to a hard break.
        let mut after_space = None;
        let mut overflow = None;
        walk(
            text,
            start,
            end,
            metrics.tab,
            From::Char(start),
            |cluster| {
                if cluster.col + cluster.width > width && cluster.char_idx > start {
                    overflow = Some(cluster.char_idx);
                    return ControlFlow::Break(());
                }
                if matches!(cluster.text, " " | "\t") {
                    after_space = Some(cluster.char_idx + 1);
                }
                ControlFlow::Continue(())
            },
        );
        let Some(overflow) = overflow else { return };
        start = after_space.unwrap_or(overflow);
        rows.push(start);
    }
}

/// A screen row: a line and the wrapped row inside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct RowPos {
    pub line: usize,
    pub row: usize,
}

/// The screen row that holds `char_idx`.
#[must_use]
pub fn row_of(text: &Rope, char_idx: usize, metrics: &Metrics) -> RowPos {
    let line = text.char_to_line(char_idx.min(text.len_chars()));
    if metrics.wrap.is_none() {
        return RowPos { line, row: 0 };
    }
    let mut rows = Vec::new();
    line_rows(text, line, metrics, &mut rows);
    RowPos {
        line,
        row: rows.partition_point(|start| *start <= char_idx) - 1,
    }
}

/// Char range of a screen row; the end excludes the line break.
#[must_use]
pub fn row_range(text: &Rope, pos: RowPos, metrics: &Metrics) -> (usize, usize) {
    if metrics.wrap.is_none() {
        return (line_start(text, pos.line), line_end(text, pos.line));
    }
    let mut rows = Vec::new();
    line_rows(text, pos.line, metrics, &mut rows);
    let row = pos.row.min(rows.len() - 1);
    let end = rows
        .get(row + 1)
        .copied()
        .unwrap_or_else(|| line_end(text, pos.line));
    (rows[row], end)
}

/// Moves a screen row by `delta`, stopping at either end of the text.
#[must_use]
pub fn step_rows(text: &Rope, pos: RowPos, delta: isize, metrics: &Metrics) -> RowPos {
    let last = last_line(text);
    let mut pos = RowPos {
        line: pos.line.min(last),
        row: pos.row,
    };
    if metrics.wrap.is_none() {
        return RowPos {
            line: pos.line.saturating_add_signed(delta).min(last),
            row: 0,
        };
    }
    let mut rows = Vec::new();
    line_rows(text, pos.line, metrics, &mut rows);
    pos.row = pos.row.min(rows.len() - 1);
    for _ in 0..delta.unsigned_abs() {
        if delta < 0 {
            if pos.row > 0 {
                pos.row -= 1;
            } else if pos.line > 0 {
                pos.line -= 1;
                line_rows(text, pos.line, metrics, &mut rows);
                pos.row = rows.len() - 1;
            } else {
                break;
            }
        } else if pos.row + 1 < rows.len() {
            pos.row += 1;
        } else if pos.line < last {
            pos.line += 1;
            pos.row = 0;
            line_rows(text, pos.line, metrics, &mut rows);
        } else {
            break;
        }
    }
    pos
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Metrics = Metrics {
        tab: 4,
        wrap: None,
        page: 10,
    };

    #[test]
    fn line_ends_exclude_breaks() {
        let text = Rope::from_str("ab\r\ncd\n\r\nlast");
        assert_eq!(text.len_lines(), 4);
        assert_eq!(line_end(&text, 0), 2);
        assert_eq!(line_end(&text, 1), 6);
        assert_eq!(line_end(&text, 2), 7);
        assert_eq!(line_end(&text, 3), text.len_chars());
    }

    #[test]
    fn lone_cr_and_unicode_breaks_are_not_lines() {
        let text = Rope::from_str("a\rb\u{2028}c\u{b}d");
        assert_eq!(text.len_lines(), 1);
    }

    #[test]
    fn columns_count_tabs_and_wide_characters() {
        let text = Rope::from_str("a\t漢字é\u{200b}x");
        let col = |target| char_to_col(&text, 0, target, 4);
        assert_eq!(col(1), 1);
        assert_eq!(col(2), 4);
        assert_eq!(col(3), 6);
        assert_eq!(col(4), 8);
        assert_eq!(col(5), 9);
        assert_eq!(col(6), 10); // the zero-width space still has a cell
        let end = text.len_chars();
        assert_eq!(col_to_char(&text, 0, end, 2, 4), 1);
        assert_eq!(col_to_char(&text, 0, end, 5, 4), 2);
        assert_eq!(col_to_char(&text, 0, end, 99, 4), end);
    }

    #[test]
    fn clusters_move_as_one() {
        let text = Rope::from_str("e\u{301}👨‍👩‍👧🇦🇿\r\nz");
        let mut stops = vec![0];
        while let Some(&at) = stops.last() {
            let next = next_cluster(&text, at);
            if next == at {
                break;
            }
            stops.push(next);
        }
        assert_eq!(stops, [0, 2, 7, 9, 11, 12]);
        let mut back = vec![text.len_chars()];
        while *back.last().unwrap_or(&0) > 0 {
            back.push(prev_cluster(&text, back[back.len() - 1]));
        }
        back.reverse();
        assert_eq!(back, stops);
    }

    #[test]
    fn walk_agrees_across_chunk_borders() {
        // Long enough for several rope chunks, with clusters on the seams.
        let source: String = (0..4000)
            .map(|n| match n % 7 {
                0 => "漢",
                1 => "e\u{301}",
                2 => "\t",
                3 => "👨‍👩‍👧",
                _ => "a",
            })
            .collect();
        let text = Rope::from_str(&source);
        let mut col = 0;
        let mut expected = Vec::new();
        for cluster in source.graphemes(true) {
            expected.push((cluster.to_owned(), col));
            col += cluster_width(cluster, col, 4);
        }
        let mut seen = Vec::new();
        let stop = walk(&text, 0, text.len_chars(), 4, From::Col(0), |c| {
            assert_eq!(text.byte_to_char(c.byte), c.char_idx);
            seen.push((c.text.to_owned(), c.col));
            ControlFlow::Continue(())
        });
        assert_eq!(seen, expected);
        assert_eq!(stop.col, col);
    }

    #[test]
    fn long_plain_lines_skip_to_the_right_place() {
        let text = Rope::from_str(&"0123456789".repeat(50_000));
        assert_eq!(char_to_col(&text, 0, 432_109, 4), 432_109);
        assert_eq!(col_to_char(&text, 0, 500_000, 432_109, 4), 432_109);
    }

    #[test]
    fn wrapping_prefers_spaces() {
        let text = Rope::from_str("hello brave world\nabcdefghijkl");
        let metrics = Metrics {
            wrap: Some(8),
            ..PLAIN
        };
        let mut rows = Vec::new();
        line_rows(&text, 0, &metrics, &mut rows);
        assert_eq!(rows, [0, 6, 12]);
        line_rows(&text, 1, &metrics, &mut rows);
        assert_eq!(rows, [18, 26]);
        assert_eq!(row_of(&text, 13, &metrics), RowPos { line: 0, row: 2 });
        assert_eq!(
            step_rows(&text, RowPos { line: 0, row: 2 }, 1, &metrics),
            RowPos { line: 1, row: 0 }
        );
        assert_eq!(
            step_rows(&text, RowPos { line: 1, row: 1 }, -4, &metrics),
            RowPos { line: 0, row: 0 }
        );
    }

    #[test]
    fn wrapping_survives_a_width_narrower_than_a_character() {
        let text = Rope::from_str("漢字漢字");
        let metrics = Metrics {
            wrap: Some(1),
            ..PLAIN
        };
        let mut rows = Vec::new();
        line_rows(&text, 0, &metrics, &mut rows);
        assert_eq!(rows, [0, 1, 2, 3]);
    }
}
