//! Find and replace, below the text.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};

use crate::input::Input;
use crate::layout::inside;
use crate::paint;
use crate::palette::Palette;

#[derive(Clone, Debug, Default)]
pub struct FindBar {
    pub query: Input,
    /// Present when replacing.
    pub replace: Option<Input>,
    /// Whether typing goes to the replacement.
    pub in_replace: bool,
    pub note: String,
}

impl FindBar {
    #[must_use]
    pub const fn rows(&self) -> u16 {
        if self.replace.is_some() { 2 } else { 1 }
    }

    /// The field that receives typing.
    pub fn active(&mut self) -> &mut Input {
        match &mut self.replace {
            Some(replace) if self.in_replace => replace,
            _ => &mut self.query,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Query(Rect),
    Replace(Rect),
    Previous,
    Next,
    ReplaceOne,
    ReplaceAll,
    Close,
    Bar,
}

const LABEL: u16 = 9;
/// Columns kept free for the number of results.
const NOTE: u16 = 18;

/// Fields and buttons with their labels, for drawing and clicking.
fn parts(bar: &FindBar, area: Rect) -> Vec<(Rect, Part, &'static str)> {
    let mut out = Vec::new();
    let mut row = |y: u16, field: fn(Rect) -> Part, buttons: &[(Part, &'static str)]| {
        let widths = buttons.iter().map(|(_, label)| paint::width(label) + 1);
        let total = u16::try_from(widths.sum::<usize>()).unwrap_or(u16::MAX);
        let left = area.x + LABEL.min(area.width);
        let room = area.width.saturating_sub(LABEL + total + 1);
        let room = room.saturating_sub(NOTE).max(room.min(12));
        let slot = Rect::new(left, y, room.min(48), 1).intersection(area);
        out.push((slot, field(slot), ""));
        let mut x = slot.right() + 1;
        for (part, label) in buttons {
            let width = u16::try_from(paint::width(label)).unwrap_or(1);
            let slot = Rect::new(x, y, width, 1).intersection(area);
            out.push((slot, *part, *label));
            x += width + 1;
        }
    };
    row(
        area.y,
        Part::Query,
        &[
            (Part::Previous, " ‹ "),
            (Part::Next, " › "),
            (Part::Close, " × "),
        ],
    );
    if bar.replace.is_some() && area.height > 1 {
        row(
            area.y + 1,
            Part::Replace,
            &[(Part::ReplaceOne, " Replace "), (Part::ReplaceAll, " All ")],
        );
    }
    out
}

#[must_use]
pub fn part_at(bar: &FindBar, area: Rect, x: u16, y: u16) -> Option<Part> {
    let parts = parts(bar, area);
    let on = parts.iter().find(|(slot, ..)| inside(*slot, x, y));
    on.map(|(_, part, _)| *part)
        .or_else(|| inside(area, x, y).then_some(Part::Bar))
}

pub fn draw(buf: &mut Buffer, bar: &FindBar, palette: &Palette, area: Rect) -> Option<Position> {
    paint::fill(buf, area, palette.panel);
    if area.height == 0 {
        return None;
    }
    let mut cursor = None;
    let mut end = area.x;
    for (slot, part, label) in parts(bar, area) {
        match part {
            Part::Query(_) => {
                let room = LABEL.min(area.width);
                paint::put(buf, area.x + 1, slot.y, room, "Find", palette.panel_faint);
                let at = bar.query.draw(buf, slot, palette);
                if !bar.in_replace {
                    cursor = at;
                }
            }
            Part::Replace(_) => {
                let room = LABEL.min(area.width);
                paint::put(
                    buf,
                    area.x + 1,
                    slot.y,
                    room,
                    "Replace",
                    palette.panel_faint,
                );
                let at = bar
                    .replace
                    .as_ref()
                    .and_then(|r| r.draw(buf, slot, palette));
                if bar.in_replace {
                    cursor = at;
                }
            }
            _ => {
                paint::put(buf, slot.x, slot.y, slot.width, label, palette.button);
                if slot.y == area.y {
                    end = end.max(slot.right());
                }
            }
        }
    }
    let room = area.right().saturating_sub(end + 1);
    paint::put(buf, end + 1, area.y, room, &bar.note, palette.panel_faint);
    cursor
}
