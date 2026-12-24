//! The quick open list.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use unicode_segmentation::UnicodeSegmentation;

use crate::input::Input;
use crate::layout::inside;
use crate::paint;
use crate::palette::Palette;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Path relative to the root.
    pub path: String,
    /// Byte offsets of the characters that matched.
    pub matched: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Picker {
    pub input: Input,
    pub rows: Vec<Row>,
    pub selected: usize,
    /// Shown on the right of the text field, such as the number of files.
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub area: Rect,
    pub input: Rect,
    pub list: Rect,
}

impl Picker {
    pub fn step(&mut self, forward: bool) {
        let len = self.rows.len().max(1);
        self.selected = if forward {
            self.selected + 1
        } else {
            self.selected + len - 1
        } % len;
    }

    fn first(&self, rows: u16) -> usize {
        (self.selected + 1).saturating_sub(usize::from(rows).max(1))
    }
}

#[must_use]
pub fn place(area: Rect) -> Place {
    let width = (area.width * 2 / 3).clamp(40, 90).min(area.width);
    let height = (area.height * 2 / 3).clamp(6, 22).min(area.height);
    let x = area.x + (area.width - width) / 2;
    let frame = Rect::new(x, area.y, width, height);
    let room = width.saturating_sub(4);
    Place {
        area: frame,
        input: Rect::new(x + 2, area.y + 1, room, 1).intersection(frame),
        list: Rect::new(
            x + 1,
            area.y + 2,
            width.saturating_sub(2),
            height.saturating_sub(3),
        )
        .intersection(frame),
    }
}

#[must_use]
pub fn row_at(picker: &Picker, area: Rect, x: u16, y: u16) -> Option<usize> {
    let list = place(area).list;
    if !inside(list, x, y) {
        return None;
    }
    let index = usize::from(y - list.y) + picker.first(list.height);
    (index < picker.rows.len()).then_some(index)
}

pub fn draw(buf: &mut Buffer, picker: &Picker, palette: &Palette, area: Rect) -> Option<Position> {
    let place = place(area);
    paint::frame(
        buf,
        place.area,
        "Open file",
        palette.popup,
        palette.popup_border,
    );
    let note = u16::try_from(paint::width(&picker.note)).unwrap_or(0);
    let mut field = place.input;
    if note > 0 && field.width > note + 20 {
        field.width -= note + 1;
        let right = place.input.right();
        paint::put_right(buf, right, field.y, note, &picker.note, palette.popup_faint);
    }
    let cursor = picker.input.draw(buf, field, palette);
    let list = place.list;
    let first = picker.first(list.height);
    let rows = picker.rows.iter().enumerate().skip(first);
    for (y, (index, row)) in (list.top()..list.bottom()).zip(rows) {
        let style = if index == picker.selected {
            palette.row_focused
        } else {
            palette.popup
        };
        paint::fill(
            buf,
            Rect {
                y,
                height: 1,
                ..list
            },
            style,
        );
        draw_path(buf, list, y, row, style, palette);
    }
    cursor
}

fn draw_path(
    buf: &mut Buffer,
    list: Rect,
    y: u16,
    row: &Row,
    style: ratatui::style::Style,
    palette: &Palette,
) {
    let room = usize::from(list.width.saturating_sub(2));
    // Long paths lose their beginning; the file name matters most.
    let mut hidden = 0;
    let mut width = paint::width(&row.path);
    for cluster in row.path.graphemes(true) {
        if width <= room {
            break;
        }
        width -= paint::width(cluster);
        hidden += cluster.len();
    }
    let mut x = list.x + 1;
    for (at, cluster) in row.path[hidden..].grapheme_indices(true) {
        let columns = u16::try_from(paint::width(cluster)).unwrap_or(1);
        let style = if row.matched.contains(&(hidden + at)) {
            style.patch(palette.accent)
        } else {
            style
        };
        paint::cell(buf, x, y, columns, paint::glyph(cluster).0, style);
        x += columns;
    }
}
