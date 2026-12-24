//! Prepares everything a frame needs and draws it.

use std::ops::Range;

use craft_core::position::last_line;
use craft_core::selection::matching_bracket;
use craft_fs::tree::FileTree;
use craft_ui::editor_view::EditorView;
use craft_ui::layout::Shape;
use craft_ui::tabs::{self, Tab, TabsView};
use craft_ui::{Hit, Layout, OverlayView, StatusView, TreeView, View};
use ratatui::buffer::Buffer;
use ratatui::layout::Position;

use super::App;
use super::dialogs::Overlay;
use crate::command::Focus;
use crate::config::Side;

/// How far to look for the partner of a bracket.
const BRACKET_LIMIT: usize = 100_000;

const HINTS: &[(&str, &str)] = &[
    ("Ctrl+P", "open a file by name"),
    ("Ctrl+E", "files or editor"),
    ("Ctrl+B", "show or hide files"),
    ("Ctrl+N", "new file"),
    ("Alt+M", "menu"),
    ("Ctrl+Q", "quit"),
];

/// Parts of the window that are derived from the state. They are kept, so
/// that drawing itself has nothing to work out.
#[derive(Debug, Default)]
pub struct Chrome {
    tabs: Vec<Tab>,
    first_tab: usize,
    /// Scroll the tabs to the active one before drawing.
    pub follow_active: bool,
    path: String,
    details: String,
    position: Option<(usize, usize)>,
    found: Vec<Range<usize>>,
    brackets: Option<(usize, usize)>,
    /// Where the text cursor was drawn last.
    pub cursor: Option<Position>,
}

impl App {
    /// Brings scrolling, layout and texts in line with the state.
    pub fn prepare(&mut self) {
        let lines = self.active().map(|open| last_line(&open.doc.text) + 1);
        self.layout = Layout::new(&Shape {
            area: self.area,
            sidebar: self.sidebar_visible.then_some(self.sidebar_width),
            sidebar_left: self.config.sidebar == Side::Left,
            find: self.find.as_ref().map_or(0, |find| find.bar.rows()),
            lines,
        });
        self.prepare_document();
        self.refresh_find();
        self.prepare_tree();
        self.prepare_tabs();
        self.prepare_status();
        self.chrome.found = self.visible_matches();
    }

    fn prepare_document(&mut self) {
        let metrics = self.metrics();
        let size = (
            usize::from(self.layout.text.width),
            usize::from(self.layout.text.height),
        );
        let Some(open) = self.active_mut() else {
            self.chrome.position = None;
            self.chrome.brackets = None;
            return;
        };
        let doc = &mut open.doc;
        let last = last_line(&doc.text);
        doc.view.top.line = doc.view.top.line.min(last);
        if metrics.wrap.is_none() {
            doc.view.top.row = 0;
        }
        if let Some(margin) = open.reveal.take() {
            doc.view
                .reveal(&doc.text, doc.selection.head, &metrics, size, margin);
        }
        let position = doc.cursor_line_col(metrics.tab);
        let head = doc.selection.head;
        let brackets = doc
            .selection
            .is_empty()
            .then(|| matching_bracket(&doc.text, head, BRACKET_LIMIT))
            .flatten();
        self.chrome.position = Some(position);
        self.chrome.brackets = brackets;
        let visible = self.active().map(|open| self.visible_bytes(open));
        let job = visible.and_then(|visible| self.active_mut()?.highlight(visible));
        self.jobs.extend(job);
    }

    fn prepare_tree(&mut self) {
        let height = usize::from(self.layout.tree.height);
        let most = self.tree.rows().len().saturating_sub(height);
        if std::mem::take(&mut self.tree_reveal)
            && let Some(row) = self.tree.selected_row()
        {
            let lowest = row.saturating_sub(height.saturating_sub(1));
            self.tree_top = self.tree_top.clamp(lowest, row);
        }
        self.tree_top = self.tree_top.min(most);
    }

    fn prepare_tabs(&mut self) {
        // Reuses the titles, as most frames do not change them.
        self.chrome.tabs.truncate(self.docs.len());
        for (at, open) in self.docs.iter().enumerate() {
            let tab = Tab {
                title: open.doc.title(),
                modified: open.doc.is_modified(),
            };
            match self.chrome.tabs.get_mut(at) {
                Some(old) if *old == tab => {}
                Some(old) => *old = tab,
                None => self.chrome.tabs.push(tab),
            }
        }
        let last = self.docs.len().saturating_sub(1);
        self.chrome.first_tab = self.chrome.first_tab.min(last);
        if std::mem::take(&mut self.chrome.follow_active) {
            let first = tabs::scroll_to_active(&self.tabs(), self.layout.tabs);
            self.chrome.first_tab = first;
        }
    }

    fn prepare_status(&mut self) {
        let (path, details) = match self.active() {
            Some(open) => {
                let path = open.doc.path.as_deref();
                let format = &open.doc.format;
                let lang = open.lang.map_or("Plain text", |lang| lang.get().name);
                let bom = if format.bom { " BOM" } else { "" };
                let encoding = format.encoding.name();
                let eol = format.eol_name();
                let mut details = format!("{lang}  {encoding}{bom}  {eol}");
                if let Some(problem) = open.highlight_problem() {
                    details = format!("{problem}  {details}");
                }
                (path.map(|path| self.show(path)), details)
            }
            None => (None, String::new()),
        };
        // Work that takes a while is worth more than the path.
        let busy = self
            .opening()
            .map(|name| format!("Opening {name}…"))
            .or_else(|| self.working_on());
        self.chrome.path = busy
            .or(path)
            .unwrap_or_else(|| self.tree.root_path().to_string_lossy().into_owned());
        self.chrome.details = details;
    }

    fn tabs(&self) -> TabsView<'_> {
        let active = self
            .docs
            .iter()
            .position(|open| Some(open.doc.id) == self.active);
        TabsView {
            tabs: &self.chrome.tabs,
            active,
            first: self.chrome.first_tab,
        }
    }

    /// The state as the drawing code sees it.
    #[must_use]
    pub fn view(&self) -> View<'_> {
        let editor = self.active().map(|open| EditorView {
            doc: &open.doc,
            metrics: self.metrics_for(Some(open)),
            spans: &open.spans,
            found: &self.chrome.found,
            brackets: self.chrome.brackets,
            focused: self.focus == Focus::Editor,
        });
        View {
            palette: &self.palette,
            layout: self.layout,
            tabs: self.tabs(),
            editor,
            hints: HINTS,
            tree: TreeView {
                tree: &self.tree,
                top: self.tree_top,
                focused: self.focus == Focus::Tree && self.overlay.is_none(),
                note: self.tree_note.as_deref(),
            },
            status: StatusView {
                path: &self.chrome.path,
                modified: self.active().is_some_and(|open| open.doc.is_modified()),
                message: self.message.as_ref().map(|m| m.text.as_str()),
                is_error: self.message.as_ref().is_some_and(|m| m.is_error),
                position: self.chrome.position,
                details: &self.chrome.details,
            },
            find: self.find.as_ref().map(|find| &find.bar),
            find_focused: self.focus == Focus::Find,
            overlay: self.overlay.as_ref().map(|overlay| match overlay {
                Overlay::Menu(menu, _) => OverlayView::Menu(menu),
                Overlay::Dialog(question) => OverlayView::Dialog(&question.dialog),
                Overlay::Picker(picker) => OverlayView::Picker(picker),
            }),
        }
    }

    /// Draws a prepared frame and returns where the cursor belongs.
    pub fn draw(&mut self, buf: &mut Buffer) -> Option<Position> {
        self.dirty = false;
        let cursor = craft_ui::draw(buf, &self.view());
        if self.overlay.is_none() {
            self.chrome.cursor = cursor;
        }
        cursor
    }

    /// What is under the mouse.
    pub(crate) fn hit(&self, x: u16, y: u16) -> Hit {
        craft_ui::hit(&self.view(), x, y)
    }

    pub(super) fn scroll_tabs(&mut self, delta: isize) {
        let last = self.docs.len().saturating_sub(1);
        self.chrome.first_tab = self.chrome.first_tab.saturating_add_signed(delta).min(last);
    }

    pub(crate) const fn layout(&self) -> &Layout {
        &self.layout
    }

    pub(crate) const fn tree_top(&self) -> usize {
        self.tree_top
    }

    pub(crate) fn set_tree_top(&mut self, top: usize) {
        self.tree_top = top;
        self.dirty = true;
    }

    pub(crate) const fn overlay_mut(&mut self) -> Option<&mut Overlay> {
        self.overlay.as_mut()
    }

    pub(crate) const fn tree_mut(&mut self) -> &mut FileTree {
        &mut self.tree
    }
}
