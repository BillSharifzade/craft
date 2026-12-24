//! Small drawing helpers. Everything that comes from a file or a file name
//! passes through [`glyph`], so it can never send commands to the terminal.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Visible pictures of the control characters 0 to 31, three bytes each.
const CONTROLS: &str = "␀␁␂␃␄␅␆␇␈␉␊␋␌␍␎␏␐␑␒␓␔␕␖␗␘␙␚␛␜␝␞␟";

/// What to show for a grapheme cluster, and whether it is a stand-in.
#[must_use]
pub fn glyph(cluster: &str) -> (&str, bool) {
    if let [byte] = cluster.as_bytes() {
        return match byte {
            0..32 => {
                let at = usize::from(*byte) * 3;
                (&CONTROLS[at..at + 3], true)
            }
            127 => ("␡", true),
            _ => (cluster, false),
        };
    }
    let control = cluster.chars().next().is_some_and(char::is_control);
    if control || cluster.width() == 0 {
        return ("\u{FFFD}", true);
    }
    // Endless stacks of accents can choke a terminal.
    if cluster.len() > 64 {
        let first = cluster.chars().next().map_or(0, char::len_utf8);
        return (&cluster[..first], false);
    }
    (cluster, false)
}

/// Columns that [`put`] needs for a text.
#[must_use]
pub fn width(text: &str) -> usize {
    text.graphemes(true).map(|g| g.width().max(1)).sum()
}

/// Draws text in at most `room` columns, ending in `…` when it is cut.
/// Returns the columns used.
pub fn put(buf: &mut Buffer, x: u16, y: u16, room: u16, text: &str, style: Style) -> u16 {
    if room == 0 || y < buf.area.top() || y >= buf.area.bottom() {
        return 0;
    }
    let room = room.min(buf.area.right().saturating_sub(x));
    let fits = width(text) <= usize::from(room);
    let limit = if fits { room } else { room.saturating_sub(1) };
    let mut used = 0;
    for cluster in text.graphemes(true) {
        let columns = u16::try_from(cluster.width().max(1)).unwrap_or(u16::MAX);
        if columns > limit - used {
            break;
        }
        cell(buf, x + used, y, columns, glyph(cluster).0, style);
        used += columns;
    }
    if !fits && used < room {
        cell(buf, x + used, y, 1, "…", style);
        used += 1;
    }
    used
}

/// Draws text ending at the right edge of its room; returns its start.
pub fn put_right(buf: &mut Buffer, right: u16, y: u16, room: u16, text: &str, style: Style) -> u16 {
    let columns = u16::try_from(width(text)).unwrap_or(u16::MAX).min(room);
    let x = right.saturating_sub(columns);
    put(buf, x, y, columns, text, style);
    x
}

/// Sets one cluster and styles all the columns it covers.
pub fn cell(buf: &mut Buffer, x: u16, y: u16, columns: u16, symbol: &str, style: Style) {
    if let Some(cell) = buf.cell_mut((x, y)) {
        cell.set_symbol(symbol).set_style(style);
    }
    for x in x + 1..x.saturating_add(columns) {
        if let Some(cell) = buf.cell_mut((x, y)) {
            cell.reset();
            cell.set_style(style);
        }
    }
}

/// Clears an area and gives it one style.
pub fn fill(buf: &mut Buffer, area: Rect, style: Style) {
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.reset();
                cell.set_style(style);
            }
        }
    }
}

/// Clears an area and draws a box around it. Returns the inside.
pub fn frame(buf: &mut Buffer, area: Rect, title: &str, style: Style, line: Style) -> Rect {
    fill(buf, area, style);
    if area.width < 2 || area.height < 2 {
        return area;
    }
    let (right, bottom) = (area.right() - 1, area.bottom() - 1);
    for x in area.left()..=right {
        cell(buf, x, area.top(), 1, "─", line);
        cell(buf, x, bottom, 1, "─", line);
    }
    for y in area.top()..=bottom {
        cell(buf, area.left(), y, 1, "│", line);
        cell(buf, right, y, 1, "│", line);
    }
    for (x, y, corner) in [
        (area.left(), area.top(), "┌"),
        (right, area.top(), "┐"),
        (area.left(), bottom, "└"),
        (right, bottom, "┘"),
    ] {
        cell(buf, x, y, 1, corner, line);
    }
    if !title.is_empty() && area.width > 6 {
        let text = format!(" {title} ");
        put(
            buf,
            area.left() + 2,
            area.top(),
            area.width - 4,
            &text,
            style,
        );
    }
    Rect::new(area.x + 1, area.y + 1, area.width - 2, area.height - 2)
}

/// First row and length of a scrollbar thumb, or `None` if all is visible.
#[must_use]
pub fn thumb(total: usize, top: usize, height: u16) -> Option<(u16, u16)> {
    let rows = usize::from(height);
    if rows == 0 || total <= rows {
        return None;
    }
    let len = (rows * rows / total).clamp(1, rows);
    let start = top.min(total - rows) * (rows - len) / (total - rows);
    Some((u16::try_from(start).ok()?, u16::try_from(len).ok()?))
}

/// The top row that puts the start of the thumb at `y`.
#[must_use]
pub fn thumb_to_top(total: usize, height: u16, y: i32) -> usize {
    let rows = usize::from(height);
    let Some((_, len)) = thumb(total, 0, height) else {
        return 0;
    };
    let track = rows - usize::from(len);
    let y = usize::try_from(y).unwrap_or(0).min(track);
    (y * (total - rows) + track / 2)
        .checked_div(track)
        .unwrap_or(0)
}

pub fn scrollbar(buf: &mut Buffer, area: Rect, total: usize, top: usize, color: Color) {
    if let Some((start, len)) = thumb(total, top, area.height) {
        for y in area.y + start..area.y + start + len {
            if let Some(cell) = buf.cell_mut((area.x, y)) {
                cell.set_bg(color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_become_pictures() {
        assert_eq!(glyph("\x1b"), ("␛", true));
        assert_eq!(glyph("\0"), ("␀", true));
        assert_eq!(glyph("\x1f"), ("␟", true));
        assert_eq!(glyph("\x7f"), ("␡", true));
        assert_eq!(glyph("\u{9b}"), ("\u{FFFD}", true));
        assert_eq!(glyph("\u{202e}"), ("\u{FFFD}", true));
        assert_eq!(glyph("a"), ("a", false));
        let zalgo = format!("a{}", "\u{301}".repeat(100));
        assert_eq!(glyph(&zalgo), ("a", false));
    }

    #[test]
    fn text_is_cut_to_its_room() {
        let mut buf = Buffer::empty(Rect::new(0, 0, 6, 1));
        assert_eq!(put(&mut buf, 0, 0, 5, "abc", Style::new()), 3);
        assert_eq!(put(&mut buf, 0, 0, 5, "abcdefg", Style::new()), 5);
        assert_eq!(buf[(4, 0)].symbol(), "…");
        assert_eq!(put(&mut buf, 0, 0, 4, "漢字漢", Style::new()), 3);
        assert_eq!(buf[(2, 0)].symbol(), "…");
        assert_eq!(put(&mut buf, 5, 0, 50, "xyz", Style::new()), 1);
        assert_eq!(put(&mut buf, 0, 9, 50, "xyz", Style::new()), 0);
    }

    #[test]
    fn dragging_a_thumb_reaches_both_ends() {
        for total in [11, 50, 1000, 100_000] {
            assert_eq!(thumb_to_top(total, 10, -5), 0);
            assert_eq!(thumb_to_top(total, 10, 99), total - 10, "{total}");
            let (start, len) = thumb(total, total, 10).unwrap_or_default();
            assert_eq!(start + len, 10);
        }
        assert_eq!(thumb(5, 0, 10), None);
    }
}
