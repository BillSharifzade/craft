//! The file tree in the sidebar.

use craft_fs::tree::FileTree;
use ratatui::buffer::Buffer;

use crate::layout::Layout;
use crate::paint;
use crate::palette::Palette;

#[derive(Clone, Copy, Debug)]
pub struct TreeView<'a> {
    pub tree: &'a FileTree,
    /// First visible row.
    pub top: usize,
    pub focused: bool,
    /// Shown instead of the files, for example an error.
    pub note: Option<&'a str>,
}

pub fn draw(buf: &mut Buffer, view: &TreeView<'_>, palette: &Palette, layout: &Layout) {
    let side = layout.tree_head.union(layout.tree_scroll);
    paint::fill(buf, side, palette.panel);
    for y in layout.border.top()..layout.border.bottom() {
        paint::cell(buf, layout.border.x, y, 1, "│", palette.border);
    }
    let tree = view.tree;
    let head = layout.tree_head;
    let name = tree.node(tree.root()).name.to_string_lossy();
    let room = head.width.saturating_sub(2);
    paint::put(buf, head.x + 1, head.y, room, &name, palette.panel_faint);

    let area = layout.tree;
    if let Some(note) = view.note {
        let room = area.width.saturating_sub(2);
        paint::put(buf, area.x + 1, area.y, room, note, palette.error);
    }
    let selected = tree.selected();
    let rows = tree.rows().iter().skip(view.top);
    for (y, id) in (area.top()..area.bottom()).zip(rows) {
        let node = tree.node(*id);
        let style = match (selected == Some(*id), view.focused) {
            (true, true) => palette.row_focused,
            (true, false) => palette.row,
            (false, _) => palette.panel,
        };
        if selected == Some(*id) {
            paint::fill(
                buf,
                ratatui::layout::Rect {
                    y,
                    height: 1,
                    ..area
                },
                style,
            );
        }
        // Deep folders stop indenting before they push the names out.
        let indent = (node.depth * 2).min(area.width / 2) + 1;
        let x = area.x + indent;
        let room = area.width.saturating_sub(indent);
        if node.dir {
            let arrow = if tree.is_expanded(*id) { "▾" } else { "▸" };
            paint::put(buf, x, y, room.min(1), arrow, style);
        }
        let name = node.name.to_string_lossy();
        paint::put(buf, x + 2, y, room.saturating_sub(2), &name, style);
    }
    paint::scrollbar(
        buf,
        layout.tree_scroll,
        tree.rows().len(),
        view.top,
        palette.thumb,
    );
}
