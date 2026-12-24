//! Finds out what is under the mouse.

use craft_core::position::last_line;

use crate::dialog;
use crate::find_bar;
use crate::layout::inside;
use crate::menu;
use crate::picker;
use crate::status;
use crate::tabs;
use crate::{OverlayView, View};

/// Something the mouse can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Nothing,
    /// Beside an open menu, dialog or list.
    Outside,
    Menu(usize),
    Dialog(dialog::Part),
    PickerInput,
    PickerRow(usize),
    /// On an overlay, but not on anything that reacts.
    Overlay,
    Tab(usize),
    TabClose(usize),
    TabsBack,
    TabsForward,
    TabsEmpty,
    /// Row and column inside the text area.
    Text(u16, u16),
    Gutter(u16),
    /// The editor area while no file is open.
    NoFile,
    EditorScroll,
    Border,
    TreeRow(usize),
    /// Below the last file, or on the name of the root.
    TreeEmpty,
    TreeScroll,
    Find(find_bar::Part),
    StatusPath,
    StatusPosition,
}

#[must_use]
pub fn hit(view: &View<'_>, x: u16, y: u16) -> Hit {
    let layout = &view.layout;
    match view.overlay {
        Some(OverlayView::Menu(menu)) => {
            return match menu::item_at(menu, layout.area, x, y) {
                Some(index) => Hit::Menu(index),
                None if inside(menu::place(menu, layout.area), x, y) => Hit::Overlay,
                None => Hit::Outside,
            };
        }
        Some(OverlayView::Dialog(dialog)) => {
            return dialog::part_at(dialog, layout.area, x, y).map_or(Hit::Outside, Hit::Dialog);
        }
        Some(OverlayView::Picker(picker)) => {
            let place = picker::place(layout.area);
            return match picker::row_at(picker, layout.area, x, y) {
                Some(index) => Hit::PickerRow(index),
                None if inside(place.input, x, y) => Hit::PickerInput,
                None if inside(place.area, x, y) => Hit::Overlay,
                None => Hit::Outside,
            };
        }
        None => {}
    }
    let on = |area| inside(area, x, y);
    if on(layout.border) {
        return Hit::Border;
    }
    if on(layout.tabs) {
        let placed = tabs::place(&view.tabs, layout.tabs);
        if placed.back == Some(x) {
            return Hit::TabsBack;
        }
        if placed.forward == Some(x) {
            return Hit::TabsForward;
        }
        return match placed.slots.iter().find(|s| inside(s.area, x, y)) {
            Some(slot) if slot.close == x => Hit::TabClose(slot.index),
            Some(slot) => Hit::Tab(slot.index),
            None => Hit::TabsEmpty,
        };
    }
    if let Some(find) = view.find
        && let Some(part) = find_bar::part_at(find, layout.find, x, y)
    {
        return Hit::Find(part);
    }
    if on(layout.scroll) {
        // Without anything to scroll the bar is just the edge of the text.
        let lines = view.editor.map_or(0, |e| last_line(&e.doc.text) + 1);
        return if lines > usize::from(layout.scroll.height) {
            Hit::EditorScroll
        } else {
            Hit::Text(y - layout.text.y, x - layout.text.x)
        };
    }
    if on(layout.text) {
        return Hit::Text(y - layout.text.y, x - layout.text.x);
    }
    if on(layout.gutter) {
        return Hit::Gutter(y - layout.gutter.y);
    }
    if on(layout.editor) {
        return Hit::NoFile;
    }
    if on(layout.tree_scroll) && view.tree.tree.rows().len() > usize::from(layout.tree.height) {
        return Hit::TreeScroll;
    }
    if on(layout.tree) || on(layout.tree_scroll) {
        let row = usize::from(y - layout.tree.y) + view.tree.top;
        return if row < view.tree.tree.rows().len() {
            Hit::TreeRow(row)
        } else {
            Hit::TreeEmpty
        };
    }
    if on(layout.tree_head) {
        return Hit::TreeEmpty;
    }
    if on(layout.status) {
        let parts = status::place(&view.status, layout.status);
        if inside(parts.position, x, y) {
            return Hit::StatusPosition;
        }
        if inside(parts.path, x, y) {
            return Hit::StatusPath;
        }
    }
    Hit::Nothing
}
