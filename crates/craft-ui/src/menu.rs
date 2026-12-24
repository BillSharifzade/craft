//! Context menus.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::layout::inside;
use crate::paint;
use crate::palette::Palette;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Action {
        label: String,
        /// The keyboard equivalent, shown on the right.
        keys: &'static str,
        enabled: bool,
    },
    Separator,
}

#[derive(Clone, Debug)]
pub struct Menu {
    pub items: Vec<Item>,
    pub selected: Option<usize>,
    /// Where the menu was asked for.
    pub x: u16,
    pub y: u16,
}

impl Menu {
    fn can_select(&self, index: usize) -> bool {
        matches!(
            self.items.get(index),
            Some(Item::Action { enabled: true, .. })
        )
    }

    /// Moves the highlight, skipping what cannot be chosen.
    pub fn step(&mut self, forward: bool) {
        let len = self.items.len();
        let mut at = self.selected.unwrap_or(if forward { len - 1 } else { 0 });
        for _ in 0..len {
            at = if forward { at + 1 } else { at + len - 1 } % len;
            if self.can_select(at) {
                self.selected = Some(at);
                return;
            }
        }
    }

    /// First visible item when not all of them fit.
    fn first(&self, rows: u16) -> usize {
        let rows = usize::from(rows).max(1);
        self.selected.map_or(0, |at| (at + 1).saturating_sub(rows))
    }
}

/// The box of a menu, moved so that it stays on screen.
#[must_use]
pub fn place(menu: &Menu, area: Rect) -> Rect {
    let widest = menu.items.iter().map(|item| match item {
        Item::Action { label, keys, .. } => paint::width(label) + paint::width(keys) + 3,
        Item::Separator => 0,
    });
    let width = u16::try_from(widest.max().unwrap_or(0) + 4).unwrap_or(u16::MAX);
    let height = u16::try_from(menu.items.len() + 2).unwrap_or(u16::MAX);
    let (width, height) = (width.min(area.width), height.min(area.height));
    Rect::new(
        menu.x.min(area.right() - width).max(area.x),
        menu.y.min(area.bottom() - height).max(area.y),
        width,
        height,
    )
}

/// The item under the mouse, if it can be chosen.
#[must_use]
pub fn item_at(menu: &Menu, area: Rect, x: u16, y: u16) -> Option<usize> {
    let place = place(menu, area);
    let rows = place.height.saturating_sub(2);
    let inner = Rect::new(place.x, place.y + 1, place.width, rows);
    let index = usize::from(y.checked_sub(inner.y)?) + menu.first(rows);
    (inside(inner, x, y) && menu.can_select(index)).then_some(index)
}

pub fn draw(buf: &mut Buffer, menu: &Menu, palette: &Palette, area: Rect) {
    let place = place(menu, area);
    let inner = paint::frame(buf, place, "", palette.popup, palette.popup_border);
    let first = menu.first(inner.height);
    let items = menu.items.iter().enumerate().skip(first);
    for (y, (index, item)) in (inner.top()..inner.bottom()).zip(items) {
        match item {
            Item::Separator => {
                for x in inner.left()..inner.right() {
                    paint::cell(buf, x, y, 1, "─", palette.popup_border);
                }
            }
            Item::Action {
                label,
                keys,
                enabled,
            } => {
                let chosen = menu.selected == Some(index);
                let style = match (chosen, enabled) {
                    (true, _) => palette.row_focused,
                    (false, true) => palette.popup,
                    (false, false) => palette.popup_faint,
                };
                paint::fill(
                    buf,
                    Rect {
                        y,
                        height: 1,
                        ..inner
                    },
                    style,
                );
                let room = inner.width.saturating_sub(2);
                paint::put(buf, inner.x + 1, y, room, label, style);
                let used = u16::try_from(paint::width(label)).unwrap_or(room);
                let faint = if chosen { style } else { palette.popup_faint };
                paint::put_right(
                    buf,
                    inner.right().saturating_sub(1),
                    y,
                    room.saturating_sub(used + 1),
                    keys,
                    faint,
                );
            }
        }
    }
}
