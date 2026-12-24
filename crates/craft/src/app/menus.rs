//! What the context menus offer.

use craft_core::EditOp;
use craft_ui::Menu;
use craft_ui::menu::Item;

use super::App;
use super::dialogs::Overlay;
use crate::command::{Command, Focus};

/// Label, keys, command and whether it can be used now.
type Entry = Option<(&'static str, &'static str, Command, bool)>;

const LINE: Entry = None;

fn on(label: &'static str, keys: &'static str, command: Command) -> Entry {
    Some((label, keys, command, true))
}

impl App {
    fn open_menu(&mut self, x: u16, y: u16, entries: Vec<Entry>) {
        let mut items = Vec::new();
        let mut commands = Vec::new();
        for entry in entries {
            let (item, command) = match entry {
                None => (Item::Separator, None),
                Some((label, keys, command, enabled)) => (
                    Item::Action {
                        label: label.to_owned(),
                        keys,
                        enabled,
                    },
                    Some(command),
                ),
            };
            items.push(item);
            commands.push(command);
        }
        let menu = Menu {
            items,
            selected: None,
            x,
            y,
        };
        self.overlay = Some(Overlay::Menu(menu, commands));
        self.dirty = true;
    }

    /// The menu of the selected row in the tree, or of the root.
    pub(crate) fn open_tree_menu(&mut self, x: u16, y: u16) {
        let is_root = self.subject_file().is_none();
        let some = |label, keys, command| Some((label, keys, command, !is_root));
        let hidden = if self.tree.shows_hidden() {
            "Hide hidden files"
        } else {
            "Show hidden files"
        };
        let entries = vec![
            some("Open", "Enter", Command::TreeOpen),
            LINE,
            on("New file…", "Ctrl+N", Command::NewFile),
            on("New folder…", "F7", Command::NewFolder),
            LINE,
            some("Cut", "Ctrl+X", Command::CutFile),
            some("Copy", "Ctrl+C", Command::CopyFile),
            Some((
                "Paste",
                "Ctrl+V",
                Command::PasteFile,
                self.has_clipped_file(),
            )),
            some("Duplicate", "Ctrl+D", Command::Duplicate),
            some("Rename…", "F2", Command::Rename),
            some("Move…", "F6", Command::MoveTo),
            LINE,
            on("Copy path", "Alt+C", Command::CopyPath),
            on(
                "Copy relative path",
                "Alt+Shift+C",
                Command::CopyRelativePath,
            ),
            on("Open containing folder", "Alt+O", Command::OpenFolder),
            on(hidden, ".", Command::ToggleHidden),
            LINE,
            some("Delete…", "Del", Command::Trash),
            some("Delete permanently…", "Shift+Del", Command::DeleteForever),
        ];
        self.open_menu(x, y, entries);
    }

    pub(crate) fn open_editor_menu(&mut self, x: u16, y: u16) {
        let Some(open) = self.active() else { return };
        let selected = !open.doc.selection.is_empty();
        let history = (open.doc.history.can_undo(), open.doc.history.can_redo());
        let entries = vec![
            Some(("Cut", "Ctrl+X", Command::Cut, selected)),
            Some(("Copy", "Ctrl+C", Command::Copy, selected)),
            on("Paste", "Ctrl+V", Command::Paste),
            Some((
                "Delete",
                "Del",
                Command::Edit(EditOp::DeleteSelection),
                selected,
            )),
            on("Select all", "Ctrl+A", Command::SelectAll),
            LINE,
            Some(("Undo", "Ctrl+Z", Command::Undo, history.0)),
            Some(("Redo", "Ctrl+Y", Command::Redo, history.1)),
            LINE,
            on("Comment", "Ctrl+/", Command::ToggleComment),
            on("Indent", "Tab", Command::Edit(EditOp::Indent)),
            on("Unindent", "Shift+Tab", Command::Edit(EditOp::Unindent)),
            on("Soft wrap", "Alt+Z", Command::ToggleWrap),
            LINE,
            on("Find…", "Ctrl+F", Command::Find),
            on("Replace…", "Ctrl+R", Command::Replace),
            on("Go to line…", "Ctrl+G", Command::GoToLine),
        ];
        self.open_menu(x, y, entries);
    }

    /// The menu of the active tab.
    pub(crate) fn open_tab_menu(&mut self, x: u16, y: u16) {
        if self.active.is_none() {
            return;
        }
        let entries = vec![
            on("Save", "Ctrl+S", Command::Save),
            on("Save as…", "Alt+S", Command::SaveAs),
            on("Close", "Ctrl+W", Command::CloseActive),
            LINE,
            on("Copy path", "Alt+C", Command::CopyPath),
            on(
                "Copy relative path",
                "Alt+Shift+C",
                Command::CopyRelativePath,
            ),
            on("Reveal in tree", "Alt+R", Command::Reveal),
            on("Open containing folder", "Alt+O", Command::OpenFolder),
        ];
        self.open_menu(x, y, entries);
    }

    /// The menu for the keyboard, next to what it is about.
    pub(super) fn open_menu_at_cursor(&mut self) {
        if self.focus == Focus::Tree {
            let area = self.layout.tree;
            let row = self.tree.selected_row().unwrap_or(0);
            let row = u16::try_from(row.saturating_sub(self.tree_top)).unwrap_or(0);
            let y = area.y + row.min(area.height.saturating_sub(1)) + 1;
            self.open_tree_menu(area.x + 2, y);
        } else if let Some(at) = self.chrome.cursor {
            self.open_editor_menu(at.x, at.y + 1);
        } else {
            let area = self.layout.text;
            self.open_editor_menu(area.x, area.y);
        }
        // Chosen with the keyboard, so there should be a choice.
        if let Some(Overlay::Menu(menu, _)) = &mut self.overlay {
            menu.step(true);
        }
    }
}
