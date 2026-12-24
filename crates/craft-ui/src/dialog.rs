//! Questions and prompts.

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};

use crate::input::Input;
use crate::layout::{centered, inside};
use crate::paint;
use crate::palette::Palette;

#[derive(Clone, Debug, Default)]
pub struct Dialog {
    pub title: String,
    pub body: Vec<String>,
    /// A text field, for prompts.
    pub input: Option<Input>,
    /// Shown under the text field, for example why a name is not accepted.
    pub problem: String,
    pub buttons: Vec<&'static str>,
    pub selected: usize,
}

impl Dialog {
    pub fn step(&mut self, forward: bool) {
        let len = self.buttons.len().max(1);
        self.selected = if forward {
            self.selected + 1
        } else {
            self.selected + len - 1
        } % len;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub area: Rect,
    pub input: Rect,
    pub buttons: Vec<Rect>,
}

/// Splits text into lines that fit; long words such as paths are cut hard.
fn wrap(text: &str, room: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    let mut used = 0;
    for word in text.split_inclusive(' ') {
        let width = paint::width(word.trim_end());
        if used > 0 && used + width > room {
            lines.push(String::new());
            used = 0;
        }
        for c in word.chars() {
            if used >= room {
                lines.push(String::new());
                used = 0;
            }
            if let Some(line) = lines.last_mut() {
                line.push(c);
            }
            used += paint::width(c.encode_utf8(&mut [0; 4]));
        }
    }
    lines
}

fn body(dialog: &Dialog, room: usize) -> Vec<String> {
    let lines = dialog.body.iter();
    lines.flat_map(|line| wrap(line, room.max(1))).collect()
}

fn button_width(label: &str) -> u16 {
    u16::try_from(paint::width(label) + 4).unwrap_or(u16::MAX)
}

#[must_use]
pub fn place(dialog: &Dialog, area: Rect) -> Place {
    let buttons: u16 = dialog.buttons.iter().map(|b| button_width(b) + 1).sum();
    let widest = dialog.body.iter().map(|l| paint::width(l)).max();
    let widest = u16::try_from(widest.unwrap_or(0)).unwrap_or(u16::MAX);
    let width = widest.clamp(46, 76).max(buttons).saturating_add(4);
    let width = width.min(area.width);
    let room = usize::from(width.saturating_sub(4));
    let text = u16::try_from(body(dialog, room).len()).unwrap_or(u16::MAX);
    let input = if dialog.input.is_some() { 2 } else { 0 };
    let height = text.saturating_add(input + 4);
    let place = centered(area, width, height);

    let bottom = place.bottom().saturating_sub(2).max(place.y);
    let mut x = place.x + 2;
    let mut slots = Vec::new();
    for label in &dialog.buttons {
        let wanted = button_width(label);
        let width = wanted.min(place.right().saturating_sub(x + 1));
        slots.push(Rect::new(x, bottom, width, 1).intersection(area));
        x = x.saturating_add(wanted + 1).min(place.right());
    }
    let input_y = bottom.saturating_sub(3).max(place.y);
    Place {
        area: place,
        input: Rect::new(
            place.x + 2,
            input_y,
            width.saturating_sub(4),
            u16::from(dialog.input.is_some()),
        )
        .intersection(area),
        buttons: slots,
    }
}

/// What part of a dialog the mouse is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Button(usize),
    Input(Rect),
    Body,
}

#[must_use]
pub fn part_at(dialog: &Dialog, area: Rect, x: u16, y: u16) -> Option<Part> {
    let place = place(dialog, area);
    if let Some(index) = place.buttons.iter().position(|b| inside(*b, x, y)) {
        return Some(Part::Button(index));
    }
    if inside(place.input, x, y) {
        return Some(Part::Input(place.input));
    }
    inside(place.area, x, y).then_some(Part::Body)
}

pub fn draw(buf: &mut Buffer, dialog: &Dialog, palette: &Palette, area: Rect) -> Option<Position> {
    let place = place(dialog, area);
    let inner = paint::frame(
        buf,
        place.area,
        &dialog.title,
        palette.popup,
        palette.popup_border,
    );
    let room = place.area.width.saturating_sub(4);
    // Buttons and the text field stay visible when the text does not fit.
    let limit = if dialog.input.is_some() {
        place.input.y
    } else {
        inner.bottom().saturating_sub(2)
    };
    let lines = body(dialog, usize::from(room));
    for (y, line) in (inner.top()..limit).zip(&lines) {
        paint::put(buf, place.area.x + 2, y, room, line, palette.popup);
    }
    let cursor = dialog
        .input
        .as_ref()
        .and_then(|input| input.draw(buf, place.input, palette));
    if !dialog.problem.is_empty() {
        let style = palette.popup.fg(palette.error.fg.unwrap_or_default());
        let y = place.input.bottom();
        paint::put(buf, place.input.x, y, room, &dialog.problem, style);
    }
    for (index, (slot, label)) in place.buttons.iter().zip(&dialog.buttons).enumerate() {
        let style = if index == dialog.selected {
            palette.button_selected
        } else {
            palette.button
        };
        paint::fill(buf, *slot, style);
        paint::put(
            buf,
            slot.x + 2,
            slot.y,
            slot.width.saturating_sub(2),
            label,
            style,
        );
    }
    cursor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words_and_long_paths() {
        assert_eq!(wrap("one two three", 8), ["one two ", "three"]);
        assert_eq!(wrap("/aaaa/bbbb/cccc", 6), ["/aaaa/", "bbbb/c", "ccc"]);
        assert_eq!(wrap("", 6), [""]);
    }

    #[test]
    fn every_button_can_be_clicked() {
        let dialog = Dialog {
            body: vec!["Save changes?".into()],
            input: Some(Input::default()),
            buttons: vec!["Save", "Don't save", "Cancel"],
            ..Dialog::default()
        };
        let area = Rect::new(0, 0, 80, 24);
        let placed = place(&dialog, area);
        for (index, button) in placed.buttons.iter().enumerate() {
            let hit = part_at(&dialog, area, button.x, button.y);
            assert_eq!(hit, Some(Part::Button(index)));
        }
        let input = placed.input;
        assert_eq!(
            part_at(&dialog, area, input.x, input.y),
            Some(Part::Input(input))
        );
        assert_eq!(part_at(&dialog, area, 0, 0), None);
    }
}
