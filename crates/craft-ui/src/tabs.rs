//! The slim row of open files.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::paint;
use crate::palette::Palette;

/// The longest file name shown in full.
const MAX_NAME: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub title: String,
    pub modified: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct TabsView<'a> {
    pub tabs: &'a [Tab],
    pub active: Option<usize>,
    /// Index of the leftmost visible tab.
    pub first: usize,
}

/// Where one tab is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub index: usize,
    pub area: Rect,
    /// Column of the close mark.
    pub close: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slots {
    pub slots: Vec<Slot>,
    /// Arrows appear only when some tabs are out of sight.
    pub back: Option<u16>,
    pub forward: Option<u16>,
}

fn columns(tab: &Tab) -> u16 {
    let name = paint::width(&tab.title).min(MAX_NAME);
    let mark = if tab.modified { 2 } else { 0 };
    // " name × " or " name ● × "
    u16::try_from(name + mark + 4).unwrap_or(u16::MAX)
}

/// Places the tabs that fit, starting with the first visible one.
#[must_use]
pub fn place(view: &TabsView<'_>, area: Rect) -> Slots {
    let mut out = Slots::default();
    if area.height == 0 || area.width < 6 {
        return out;
    }
    let mut x = area.x;
    if view.first > 0 {
        out.back = Some(x);
        x += 2;
    }
    for (index, tab) in view.tabs.iter().enumerate().skip(view.first) {
        let more = index + 1 < view.tabs.len();
        let edge = area.right() - if more { 2 } else { 0 };
        let mut width = columns(tab);
        if x + width > edge {
            // The first tab is shown even when it has to be cut.
            if out.slots.is_empty() && edge > x + 4 {
                width = edge - x;
            } else {
                out.forward = Some(area.right() - 1);
                break;
            }
        }
        out.slots.push(Slot {
            index,
            area: Rect::new(x, area.y, width, 1),
            close: x + width - 2,
        });
        x += width;
    }
    out
}

/// The first visible tab that brings the active one into view.
#[must_use]
pub fn scroll_to_active(view: &TabsView<'_>, area: Rect) -> usize {
    let last = view.tabs.len().saturating_sub(1);
    let mut first = view.first.min(last);
    let Some(active) = view.active else {
        return first;
    };
    first = first.min(active);
    while first < active {
        let placed = place(&TabsView { first, ..*view }, area);
        if placed.slots.iter().any(|s| s.index == active) {
            break;
        }
        first += 1;
    }
    first
}

pub fn draw(buf: &mut Buffer, view: &TabsView<'_>, palette: &Palette, area: Rect) {
    paint::fill(buf, area, palette.panel);
    let placed = place(view, area);
    for slot in &placed.slots {
        let tab = &view.tabs[slot.index];
        let active = view.active == Some(slot.index);
        let style = if active {
            palette.text
        } else {
            palette.panel_faint
        };
        paint::fill(buf, slot.area, style);
        let mark = if tab.modified { 2 } else { 0 };
        let room = slot.area.width.saturating_sub(4 + mark);
        let used = paint::put(buf, slot.area.x + 1, area.y, room, &tab.title, style);
        if tab.modified {
            let x = slot.area.x + 2 + used;
            paint::put(buf, x, area.y, 1, "●", style.patch(palette.accent));
        }
        let faint = style.fg(palette.panel_faint.fg.unwrap_or_default());
        paint::put(buf, slot.close, area.y, 1, "×", faint);
    }
    for (x, arrow) in [(placed.back, "‹"), (placed.forward, "›")] {
        if let Some(x) = x {
            paint::put(buf, x, area.y, 1, arrow, palette.panel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_active_tab_is_always_visible() {
        let tabs: Vec<Tab> = (0..20)
            .map(|n| Tab {
                title: format!("file-{n}.rs"),
                modified: n % 3 == 0,
            })
            .collect();
        for width in 12..80 {
            let area = Rect::new(3, 0, width, 1);
            for active in 0..tabs.len() {
                let mut view = TabsView {
                    tabs: &tabs,
                    active: Some(active),
                    first: 0,
                };
                view.first = scroll_to_active(&view, area);
                let placed = place(&view, area);
                assert!(placed.slots.iter().any(|s| s.index == active));
                for slot in &placed.slots {
                    assert!(slot.area.right() <= area.right());
                    assert!(slot.close > slot.area.x && slot.close < slot.area.right());
                }
                assert_eq!(placed.back.is_some(), view.first > 0);
            }
        }
    }
}
