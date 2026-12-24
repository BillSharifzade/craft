//! Divides the screen.

use ratatui::layout::{Position, Rect};

/// Columns the editor always keeps when a sidebar is open.
const MIN_EDITOR: u16 = 16;
/// Narrowest useful sidebar.
pub const MIN_SIDEBAR: u16 = 10;

/// What decides the layout.
#[derive(Clone, Copy, Debug, Default)]
pub struct Shape {
    pub area: Rect,
    /// Width of the sidebar including its border, or `None` when hidden.
    pub sidebar: Option<u16>,
    pub sidebar_left: bool,
    /// Rows of the find bar.
    pub find: u16,
    /// Lines in the document, which decide the width of the line numbers.
    pub lines: Option<usize>,
}

/// Where everything is. Parts that do not fit have no area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub area: Rect,
    pub tabs: Rect,
    pub editor: Rect,
    pub gutter: Rect,
    pub text: Rect,
    pub scroll: Rect,
    pub find: Rect,
    pub border: Rect,
    pub tree_head: Rect,
    pub tree: Rect,
    pub tree_scroll: Rect,
    pub status: Rect,
}

impl Layout {
    #[must_use]
    pub fn new(shape: &Shape) -> Self {
        let area = shape.area;
        let mut layout = Self {
            area,
            ..Self::default()
        };
        // The status line goes first when there is hardly any room.
        let status = u16::from(area.height >= 2);
        let body = Rect {
            height: area.height - status,
            ..area
        };
        layout.status = Rect::new(area.x, body.bottom(), area.width, status);

        let widest = area.width.saturating_sub(MIN_EDITOR);
        let sidebar = shape
            .sidebar
            .map(|w| w.max(MIN_SIDEBAR).min(widest))
            .filter(|w| *w >= MIN_SIDEBAR);
        let mut main = body;
        if let Some(width) = sidebar {
            main.width -= width;
            let side_x = if shape.sidebar_left {
                main.x += width;
                layout.border = Rect::new(body.x + width - 1, body.y, 1, body.height);
                body.x
            } else {
                layout.border = Rect::new(main.right(), body.y, 1, body.height);
                main.right() + 1
            };
            let side = Rect::new(side_x, body.y, width - 1, body.height);
            layout.tree_head = Rect {
                height: side.height.min(1),
                ..side
            };
            let rows = Rect::new(
                side.x,
                side.y + 1,
                side.width,
                side.height.saturating_sub(1),
            );
            layout.tree_scroll = Rect::new(rows.right() - 1, rows.y, 1, rows.height);
            layout.tree = Rect {
                width: rows.width - 1,
                ..rows
            };
        }

        let tabs = u16::from(main.height >= 2);
        layout.tabs = Rect {
            height: tabs,
            ..main
        };
        main.y += tabs;
        main.height -= tabs;
        let find = shape.find.min(main.height.saturating_sub(1));
        main.height -= find;
        layout.find = Rect::new(main.x, main.bottom(), main.width, find);
        layout.editor = main;

        if let Some(lines) = shape.lines {
            let digits = u16::try_from(lines.max(1).ilog10() + 1).unwrap_or(1).max(3);
            // Line numbers give way before the text does.
            let gutter = if main.width >= digits + 12 {
                digits + 2
            } else {
                0
            };
            let scroll = u16::from(main.width > 4);
            layout.gutter = Rect {
                width: gutter,
                ..main
            };
            layout.text = Rect {
                x: main.x + gutter,
                width: main.width - gutter - scroll,
                ..main
            };
            layout.scroll = Rect {
                x: main.right().saturating_sub(1),
                width: scroll,
                ..main
            };
        }
        layout
    }

    #[must_use]
    pub const fn has_sidebar(&self) -> bool {
        self.border.width > 0
    }

    /// The sidebar width that puts its border under the mouse.
    #[must_use]
    pub fn sidebar_width_at(&self, x: u16, left: bool) -> u16 {
        let width = if left {
            (x + 1).saturating_sub(self.area.x)
        } else {
            self.area.right().saturating_sub(x)
        };
        self.clamp_sidebar(width)
    }

    /// The nearest sidebar width that fits the screen.
    #[must_use]
    pub fn clamp_sidebar(&self, width: u16) -> u16 {
        let widest = self.area.width.saturating_sub(MIN_EDITOR).max(MIN_SIDEBAR);
        width.clamp(MIN_SIDEBAR, widest)
    }

    /// The sidebar width on screen, border included.
    #[must_use]
    pub const fn sidebar_width(&self) -> u16 {
        self.tree_head.width + self.border.width
    }
}

/// Whether a position is inside an area.
#[must_use]
pub const fn inside(area: Rect, x: u16, y: u16) -> bool {
    area.contains(Position { x, y })
}

/// A box of the given size in the middle of an area, or as much as fits.
#[must_use]
pub fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 3,
        width,
        height,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(l: &Layout) -> [Rect; 9] {
        [
            l.tabs,
            l.gutter,
            l.text,
            l.scroll,
            l.find,
            l.border,
            l.tree_head,
            l.tree,
            l.tree_scroll,
        ]
    }

    #[test]
    fn parts_never_overlap_or_leave_the_screen() {
        for width in 0..90 {
            for height in 0..12 {
                for sidebar in [None, Some(0), Some(30), Some(500)] {
                    for left in [false, true] {
                        let layout = Layout::new(&Shape {
                            area: Rect::new(0, 0, width, height),
                            sidebar,
                            sidebar_left: left,
                            find: 2,
                            lines: Some(12_345),
                        });
                        let mut used = vec![0u8; usize::from(width) * usize::from(height)];
                        for part in parts(&layout).into_iter().chain([layout.status]) {
                            for p in part.positions() {
                                assert!(p.x < width && p.y < height, "{layout:?}");
                                used[usize::from(p.y) * usize::from(width) + usize::from(p.x)] += 1;
                            }
                        }
                        assert!(used.iter().all(|n| *n <= 1), "{layout:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_border_follows_the_mouse() {
        for left in [false, true] {
            let mut shape = Shape {
                area: Rect::new(0, 0, 100, 30),
                sidebar: Some(30),
                sidebar_left: left,
                ..Shape::default()
            };
            let layout = Layout::new(&shape);
            for x in [40, 55] {
                shape.sidebar = Some(layout.sidebar_width_at(x, left));
                assert_eq!(Layout::new(&shape).border.x, x);
            }
        }
    }
}
