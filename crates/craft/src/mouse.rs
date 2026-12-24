//! Turns clicks, drags and the wheel into commands.

use std::ops::Range;
use std::time::{Duration, Instant};

use craft_core::position::last_line;
use craft_core::selection::{line_at, word_at};
use craft_core::{Motion, Selection};
use craft_ui::dialog::Part;
use craft_ui::find_bar::Part as FindPart;
use craft_ui::hit::Hit;
use craft_ui::{menu, paint, picker};
use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

use crate::app::{App, Overlay};
use crate::command::{Command, Focus};
use crate::config::Side;

/// Clicks this close together count as one double or triple click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Rows per notch of the wheel.
const WHEEL: isize = 3;
/// How often the text scrolls while a selection is dragged past its edge.
const EDGE_SCROLL: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
    Char,
    Word,
    Line,
}

/// What holding the left button is doing.
#[derive(Clone, Debug)]
enum Drag {
    /// Selecting, starting from this range.
    Select {
        from: Range<usize>,
        unit: Unit,
    },
    /// Holding a scrollbar this far below the top of its thumb.
    EditorScroll(u16),
    TreeScroll(u16),
    Border,
    /// Selecting in a text field.
    Field(Rect),
}

#[derive(Debug, Default)]
pub struct Mouse {
    drag: Option<Drag>,
    last_click: Option<(Instant, u16, u16)>,
    clicks: u32,
    at: (u16, u16),
    /// Set while a drag is held outside the text.
    scroll_due: Option<Instant>,
}

impl Mouse {
    pub(crate) const fn scroll_due(&self) -> Option<Instant> {
        self.scroll_due
    }

    /// Counts clicks on one spot.
    fn click(&mut self, now: Instant, x: u16, y: u16) -> u32 {
        let repeated = self
            .last_click
            .is_some_and(|(at, lx, ly)| (lx, ly) == (x, y) && now - at < DOUBLE_CLICK);
        self.clicks = if repeated { self.clicks % 3 + 1 } else { 1 };
        self.last_click = Some((now, x, y));
        self.clicks
    }
}

impl App {
    pub(crate) fn mouse(&mut self, event: MouseEvent) {
        let (x, y) = (event.column, event.row);
        self.mouse_state().at = (x, y);
        let shift = event.modifiers.contains(KeyModifiers::SHIFT);
        match event.kind {
            MouseEventKind::Down(button) => {
                self.clear_message();
                self.dirty = true;
                match button {
                    MouseButton::Left => self.press(x, y, shift),
                    MouseButton::Right => self.context_menu(x, y),
                    MouseButton::Middle => {
                        if let Hit::Tab(at) | Hit::TabClose(at) = self.hit(x, y) {
                            self.close_tab(at);
                        }
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => self.drag(x, y),
            MouseEventKind::Up(_) => {
                let mouse = self.mouse_state();
                mouse.drag = None;
                mouse.scroll_due = None;
            }
            MouseEventKind::ScrollUp => self.wheel(x, y, -1),
            MouseEventKind::ScrollDown => self.wheel(x, y, 1),
            MouseEventKind::ScrollLeft => self.run(Command::Scroll { rows: 0, cols: -4 }),
            MouseEventKind::ScrollRight => self.run(Command::Scroll { rows: 0, cols: 4 }),
            _ => {}
        }
    }

    fn close_tab(&mut self, at: usize) {
        if let Some(open) = self.docs.get(at) {
            self.run(Command::Close(open.doc.id));
        }
    }

    fn press(&mut self, x: u16, y: u16, shift: bool) {
        let now = self.time();
        let clicks = self.mouse_state().click(now, x, y);
        match self.hit(x, y) {
            Hit::Nothing | Hit::Overlay | Hit::TreeEmpty => {
                if self.overlay_mut().is_none() && self.hit(x, y) == Hit::TreeEmpty {
                    self.focus = Focus::Tree;
                    self.tree_mut().select(None);
                }
            }
            Hit::Outside => self.press_outside(),
            Hit::Menu(at) => {
                if let Some(Overlay::Menu(_, commands)) = self.overlay_mut()
                    && let Some(Some(command)) = commands.get(at)
                {
                    let command = command.clone();
                    self.choose(command);
                }
            }
            Hit::Dialog(part) => self.press_dialog(part, x, shift),
            Hit::PickerRow(at) => self.pick(at),
            Hit::PickerInput => {
                let area = picker::place(self.layout().area).input;
                self.press_field(area, x, shift);
            }
            Hit::Tab(at) => {
                if let Some(open) = self.docs.get(at) {
                    self.run(Command::Activate(open.doc.id));
                }
            }
            Hit::TabClose(at) => self.close_tab(at),
            Hit::TabsBack => self.run(Command::ScrollTabs(-1)),
            Hit::TabsForward => self.run(Command::ScrollTabs(1)),
            Hit::TabsEmpty | Hit::NoFile => self.focus = Focus::Editor,
            Hit::Gutter(row) => self.press_text(row, 0, 1, shift),
            Hit::Text(row, col) => self.press_text(row, col, clicks, shift),
            Hit::EditorScroll => {
                let (area, total, top) = self.editor_bar();
                let hold = grab(area, total, top, y);
                self.mouse_state().drag = Some(Drag::EditorScroll(hold));
                self.drag(x, y);
            }
            Hit::TreeScroll => {
                let area = self.layout().tree_scroll;
                let hold = grab(area, self.tree.rows().len(), self.tree_top(), y);
                self.mouse_state().drag = Some(Drag::TreeScroll(hold));
                self.drag(x, y);
            }
            Hit::Border => self.mouse_state().drag = Some(Drag::Border),
            Hit::TreeRow(row) => {
                self.focus = Focus::Tree;
                let id = self.tree.rows()[row];
                self.tree_mut().select(Some(id));
                self.run(Command::TreeOpen);
            }
            Hit::Find(part) => self.press_find(part, x, shift),
            Hit::StatusPath => self.run(Command::Reveal),
            Hit::StatusPosition => self.run(Command::GoToLine),
        }
    }

    /// A click beside a menu or the file list closes it. Questions stay,
    /// because an accidental click is not an answer.
    fn press_outside(&mut self) {
        if !matches!(self.overlay_mut(), Some(Overlay::Dialog(_))) {
            self.choose(Command::Cancel);
        }
    }

    fn press_dialog(&mut self, part: Part, x: u16, shift: bool) {
        match part {
            Part::Button(at) => {
                if let Some(Overlay::Dialog(question)) = self.overlay_mut()
                    && let Some(command) = question.commands.get(at)
                {
                    let command = command.clone();
                    self.choose(command);
                }
            }
            Part::Input(area) => self.press_field(area, x, shift),
            Part::Body => {}
        }
    }

    fn press_field(&mut self, area: Rect, x: u16, extend: bool) {
        let input = match self.overlay_mut() {
            Some(Overlay::Dialog(question)) => question.dialog.input.as_mut(),
            Some(Overlay::Picker(picker)) => Some(&mut picker.input),
            Some(Overlay::Menu(..)) => None,
            None => self.find_field(),
        };
        if let Some(input) = input {
            input.click(area, x, extend);
            self.mouse_state().drag = Some(Drag::Field(area));
            self.dirty = true;
        }
    }

    fn press_find(&mut self, part: FindPart, x: u16, shift: bool) {
        match part {
            FindPart::Query(area) | FindPart::Replace(area) => {
                self.focus = Focus::Find;
                self.focus_replace(matches!(part, FindPart::Replace(_)));
                self.press_field(area, x, shift);
            }
            FindPart::Previous => self.run(Command::FindPrevious),
            FindPart::Next => self.run(Command::FindNext),
            FindPart::ReplaceOne => self.run(Command::ReplaceOne),
            FindPart::ReplaceAll => self.run(Command::ReplaceAll),
            FindPart::Close => self.run(Command::CloseFind),
            FindPart::Bar => self.focus = Focus::Find,
        }
    }

    fn press_text(&mut self, row: u16, col: u16, clicks: u32, shift: bool) {
        self.focus = Focus::Editor;
        let Some(at) = self.char_under(row.cast_signed().into(), col) else {
            return;
        };
        let Some(open) = self.active() else { return };
        let text = &open.doc.text;
        let (from, unit) = match clicks {
            _ if shift => {
                let anchor = open.doc.selection.anchor;
                (anchor..anchor, Unit::Char)
            }
            2 => (word_at(text, at), Unit::Word),
            3 => (line_at(text, at), Unit::Line),
            _ => (at..at, Unit::Char),
        };
        if unit == Unit::Char {
            self.run(Command::Select(Selection::new(from.start, at)));
        } else {
            self.run(Command::Select(Selection::new(from.start, from.end)));
        }
        self.mouse_state().drag = Some(Drag::Select { from, unit });
    }

    /// Char index under a place in the text area, which may be outside it.
    fn char_under(&self, row: isize, col: u16) -> Option<usize> {
        let metrics = self.view().editor?.metrics;
        let open = self.active()?;
        Some(open.doc.char_at(&metrics, row, col.into()))
    }

    fn drag(&mut self, x: u16, y: u16) {
        let Some(drag) = self.mouse_state().drag.clone() else {
            return;
        };
        self.dirty = true;
        match drag {
            Drag::Select { from, unit } => {
                let area = self.layout().text;
                let outside = y < area.top() || y >= area.bottom();
                let now = self.time();
                let mouse = self.mouse_state();
                if !outside {
                    mouse.scroll_due = None;
                } else if mouse.scroll_due.is_none() {
                    mouse.scroll_due = Some(now);
                }
                self.extend_to(x, y, &from, unit);
            }
            Drag::EditorScroll(hold) => {
                let (area, total, _) = self.editor_bar();
                let y = i32::from(y) - i32::from(area.y) - i32::from(hold);
                self.scroll_to_line(paint::thumb_to_top(total, area.height, y));
            }
            Drag::TreeScroll(hold) => {
                let area = self.layout().tree_scroll;
                let y = i32::from(y) - i32::from(area.y) - i32::from(hold);
                let total = self.tree.rows().len();
                self.set_tree_top(paint::thumb_to_top(total, area.height, y));
            }
            Drag::Border => {
                let left = self.config.sidebar == Side::Left;
                let width = self.layout().sidebar_width_at(x, left);
                self.run(Command::SidebarWidth(width));
            }
            Drag::Field(area) => self.press_field(area, x.max(area.x), true),
        }
    }

    /// Extends a selection to the mouse in whole units.
    fn extend_to(&mut self, x: u16, y: u16, from: &Range<usize>, unit: Unit) {
        let area = self.layout().text;
        let bottom = area.bottom().saturating_sub(1);
        // Beyond an edge the nearest visible row is meant.
        let row = y.clamp(area.top(), bottom.max(area.top())) - area.top();
        let col = x.saturating_sub(area.x);
        let Some(at) = self.char_under(row.cast_signed().into(), col) else {
            return;
        };
        let Some(open) = self.active() else { return };
        let to = match unit {
            Unit::Char => at..at,
            Unit::Word => word_at(&open.doc.text, at),
            Unit::Line => line_at(&open.doc.text, at),
        };
        let selection = if to.start < from.start {
            Selection::new(from.end, to.start)
        } else {
            Selection::new(from.start, to.end.max(from.end))
        };
        self.run(Command::Select(selection));
    }

    /// Goes on scrolling while a selection is held beyond the text.
    pub(crate) fn drag_beyond_edge(&mut self) {
        let now = self.time();
        let area = self.layout().text;
        let mouse = self.mouse_state();
        if mouse.scroll_due.is_none_or(|due| due > now) {
            return;
        }
        let (x, y) = mouse.at;
        let Some(Drag::Select { from, unit }) = mouse.drag.clone() else {
            mouse.scroll_due = None;
            return;
        };
        mouse.scroll_due = Some(now + EDGE_SCROLL);
        // The further away, the faster.
        let rows = if y < area.top() {
            y.cast_signed() - area.top().cast_signed()
        } else {
            y.cast_signed() - area.bottom().cast_signed() + 1
        };
        self.run(Command::Scroll {
            rows: rows.into(),
            cols: 0,
        });
        self.extend_to(x, y, &from, unit);
    }

    fn context_menu(&mut self, x: u16, y: u16) {
        if self.overlay_mut().is_some() {
            return self.press_outside();
        }
        match self.hit(x, y) {
            Hit::TreeRow(row) => {
                self.focus = Focus::Tree;
                let id = self.tree.rows()[row];
                self.tree_mut().select(Some(id));
                self.open_tree_menu(x, y);
            }
            Hit::TreeEmpty => {
                self.focus = Focus::Tree;
                self.tree_mut().select(None);
                self.open_tree_menu(x, y);
            }
            Hit::Text(row, col) => {
                self.focus = Focus::Editor;
                let at = self.char_under(row.cast_signed().into(), col);
                let selected = self.active().map(|open| open.doc.selection.range());
                // A click on the selection is about the selection.
                if let (Some(at), Some(selected)) = (at, selected)
                    && !selected.contains(&at)
                {
                    self.run(Command::Move {
                        motion: Motion::To(at),
                        extend: false,
                    });
                }
                self.open_editor_menu(x, y);
            }
            Hit::Tab(at) | Hit::TabClose(at) => {
                if let Some(open) = self.docs.get(at) {
                    self.run(Command::Activate(open.doc.id));
                    self.focus = Focus::Editor;
                    self.open_tab_menu(x, y);
                }
            }
            _ => {}
        }
    }

    fn wheel(&mut self, x: u16, y: u16, direction: isize) {
        self.dirty = true;
        let area = self.layout().area;
        match self.overlay_mut() {
            Some(Overlay::Menu(menu, _)) => {
                if craft_ui::layout::inside(menu::place(menu, area), x, y) {
                    menu.step(direction > 0);
                }
                return;
            }
            Some(Overlay::Picker(picker)) => return picker.step(direction > 0),
            Some(Overlay::Dialog(_)) => return,
            None => {}
        }
        match self.hit(x, y) {
            Hit::TreeRow(_) | Hit::TreeEmpty | Hit::TreeScroll => {
                let rows = self.tree.rows().len();
                let most = rows.saturating_sub(self.layout().tree.height.into());
                let top = self.tree_top().saturating_add_signed(direction * WHEEL);
                self.set_tree_top(top.min(most));
            }
            Hit::Tab(_) | Hit::TabClose(_) | Hit::TabsBack | Hit::TabsForward | Hit::TabsEmpty => {
                self.run(Command::ScrollTabs(direction));
            }
            Hit::Text(..) | Hit::Gutter(_) | Hit::EditorScroll => self.run(Command::Scroll {
                rows: direction * WHEEL,
                cols: 0,
            }),
            _ => {}
        }
    }

    /// Area, total lines and top line of the editor's scrollbar.
    fn editor_bar(&self) -> (Rect, usize, usize) {
        let (total, top) = self.active().map_or((0, 0), |open| {
            (last_line(&open.doc.text) + 1, open.doc.view.top.line)
        });
        (self.layout().scroll, total, top)
    }
}

/// How far below the top of the thumb it was grabbed. A click beside the
/// thumb takes it by the middle, which moves it there.
fn grab(area: Rect, total: usize, top: usize, y: u16) -> u16 {
    let Some((start, len)) = paint::thumb(total, top, area.height) else {
        return 0;
    };
    let y = y.saturating_sub(area.y);
    if (start..start + len).contains(&y) {
        y - start
    } else {
        len / 2
    }
}
