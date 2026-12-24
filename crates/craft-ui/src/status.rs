//! The status line.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::paint;
use crate::palette::Palette;

#[derive(Clone, Debug, Default)]
pub struct StatusView<'a> {
    /// Path of the open file, or a hint when there is none.
    pub path: &'a str,
    pub modified: bool,
    /// Replaces the path until the next key press.
    pub message: Option<&'a str>,
    pub is_error: bool,
    /// Line and column, counted from one.
    pub position: Option<(usize, usize)>,
    /// Language, encoding and line ending.
    pub details: &'a str,
}

/// Where the clickable parts are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub path: Rect,
    pub position: Rect,
    details: Rect,
}

impl StatusView<'_> {
    fn position_text(&self) -> String {
        self.position
            .map_or_else(String::new, |(line, col)| format!("Ln {line}, Col {col}"))
    }
}

#[must_use]
pub fn place(view: &StatusView<'_>, area: Rect) -> Parts {
    let columns = |text: &str| u16::try_from(paint::width(text)).unwrap_or(u16::MAX);
    let mut right = area.right().saturating_sub(1);
    let mut left_room = area.width.saturating_sub(2);
    // Details give way first, then the position.
    let mut take = |width: u16| {
        if width == 0 || left_room < width + 12 {
            return Rect::default();
        }
        left_room -= width + 2;
        right -= width;
        let part = Rect::new(right, area.y, width, area.height);
        right = right.saturating_sub(2);
        part
    };
    let position = view.position_text();
    let wide_enough = area.width > columns(&position) + columns(view.details) + 26;
    let details = take(if wide_enough {
        columns(view.details)
    } else {
        0
    });
    let position = take(columns(&position));
    Parts {
        path: Rect::new(area.x + 1, area.y, left_room, area.height).intersection(area),
        position,
        details,
    }
}

pub fn draw(buf: &mut Buffer, view: &StatusView<'_>, palette: &Palette, area: Rect) {
    paint::fill(buf, area, palette.panel);
    if area.height == 0 {
        return;
    }
    let parts = place(view, area);
    if let Some(message) = view.message {
        let style = if view.is_error {
            palette.error
        } else {
            palette.panel
        };
        // A long message is worth more than what is on the right.
        let whole = area.width.saturating_sub(2);
        let fits = paint::width(message) <= usize::from(parts.path.width);
        let room = if fits { parts.path.width } else { whole };
        paint::put(buf, area.x + 1, area.y, room, message, style);
        if !fits {
            return;
        }
    } else {
        let mark = if view.modified { 2 } else { 0 };
        let room = parts.path.width.saturating_sub(mark);
        let used = paint::put(buf, parts.path.x, area.y, room, view.path, palette.panel);
        if view.modified && parts.path.width > 2 {
            let style = palette.panel.patch(palette.accent);
            paint::put(buf, parts.path.x + used + 1, area.y, 1, "●", style);
        }
    }
    let position = view.position_text();
    for (part, text) in [
        (parts.position, position.as_str()),
        (parts.details, view.details),
    ] {
        paint::put(buf, part.x, area.y, part.width, text, palette.panel_faint);
    }
}
