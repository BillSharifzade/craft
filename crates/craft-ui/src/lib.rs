//! Draws the program's state and says what is under the mouse.
//!
//! Nothing here changes any state. Drawing and hit testing share the same
//! geometry, so a click always lands on what is shown.

pub mod dialog;
pub mod editor_view;
pub mod find_bar;
pub mod hit;
pub mod input;
pub mod layout;
pub mod menu;
pub mod paint;
pub mod palette;
pub mod picker;
pub mod status;
pub mod tabs;
pub mod tree_view;

use ratatui::buffer::Buffer;
use ratatui::layout::Position;

pub use dialog::Dialog;
pub use editor_view::EditorView;
pub use find_bar::FindBar;
pub use hit::{Hit, hit};
pub use input::Input;
pub use layout::Layout;
pub use menu::Menu;
pub use palette::Palette;
pub use picker::Picker;
pub use status::StatusView;
pub use tabs::{Tab, TabsView};
pub use tree_view::TreeView;

/// What is on top of the normal screen.
#[derive(Clone, Copy, Debug)]
pub enum OverlayView<'a> {
    Menu(&'a Menu),
    Dialog(&'a Dialog),
    Picker(&'a Picker),
}

/// Everything needed to draw one frame.
#[derive(Debug)]
pub struct View<'a> {
    pub palette: &'a Palette,
    pub layout: Layout,
    pub tabs: TabsView<'a>,
    pub editor: Option<EditorView<'a>>,
    /// Hints for the empty editor area.
    pub hints: &'a [(&'a str, &'a str)],
    pub tree: TreeView<'a>,
    pub status: StatusView<'a>,
    pub find: Option<&'a FindBar>,
    pub find_focused: bool,
    pub overlay: Option<OverlayView<'a>>,
}

/// Draws a frame and returns where the terminal cursor belongs.
pub fn draw(buf: &mut Buffer, view: &View<'_>) -> Option<Position> {
    let palette = view.palette;
    let layout = &view.layout;
    buf.set_style(layout.editor, palette.text);
    let mut cursor = match &view.editor {
        Some(editor) => editor_view::draw(buf, editor, palette, layout),
        None => {
            editor_view::draw_empty(buf, view.hints, palette, layout.editor);
            None
        }
    };
    tabs::draw(buf, &view.tabs, palette, layout.tabs);
    if layout.has_sidebar() {
        tree_view::draw(buf, &view.tree, palette, layout);
    }
    if let Some(find) = view.find {
        let at = find_bar::draw(buf, find, palette, layout.find);
        if view.find_focused {
            cursor = at;
        }
    }
    status::draw(buf, &view.status, palette, layout.status);
    match view.overlay {
        Some(OverlayView::Menu(menu)) => {
            menu::draw(buf, menu, palette, layout.area);
            None
        }
        Some(OverlayView::Dialog(dialog)) => dialog::draw(buf, dialog, palette, layout.area),
        Some(OverlayView::Picker(picker)) => picker::draw(buf, picker, palette, layout.area),
        None => cursor,
    }
}
