//! Theme colours as terminal styles.

use craft_syntax::{Rgb, Theme, Token};
use ratatui::style::{Color, Modifier, Style};

#[derive(Clone, Debug)]
pub struct Palette {
    theme: Theme,
    true_color: bool,
    pub text: Style,
    pub gutter: Style,
    pub gutter_current: Style,
    pub panel: Style,
    pub panel_faint: Style,
    pub border: Style,
    pub popup: Style,
    pub popup_faint: Style,
    pub popup_border: Style,
    pub field: Style,
    pub button: Style,
    pub button_selected: Style,
    pub row_focused: Style,
    pub row: Style,
    pub accent: Style,
    pub error: Style,
    pub selection: Color,
    pub bracket: Color,
    pub found: Color,
    pub thumb: Color,
}

impl Palette {
    /// Prepares the styles; without `true_color` the nearest of the 256
    /// standard colours are used.
    #[must_use]
    pub fn new(theme: Theme, true_color: bool) -> Self {
        let c = |rgb| color(rgb, true_color);
        let on = |fg, bg| Style::new().fg(c(fg)).bg(c(bg));
        Self {
            theme,
            true_color,
            text: on(theme.text, theme.background),
            gutter: on(theme.faint, theme.background),
            gutter_current: on(theme.text, theme.background),
            panel: on(theme.panel_text, theme.panel),
            panel_faint: on(theme.faint, theme.panel),
            border: on(theme.border, theme.panel),
            popup: on(theme.panel_text, theme.popup),
            popup_faint: on(theme.faint, theme.popup),
            popup_border: on(theme.border, theme.popup),
            field: on(theme.text, theme.background),
            button: on(theme.panel_text, theme.cursor_row),
            button_selected: on(theme.background, theme.accent),
            row_focused: on(theme.text, theme.selection),
            row: on(theme.text, theme.cursor_row),
            accent: Style::new().fg(c(theme.accent)),
            error: on(theme.error, theme.panel),
            selection: c(theme.selection),
            bracket: c(theme.bracket),
            found: c(theme.found),
            thumb: c(theme.scrollbar),
        }
    }

    #[must_use]
    pub fn token(&self, token: Token) -> Style {
        let style = self.theme.style(token);
        let mut modifier = Modifier::empty();
        modifier.set(Modifier::BOLD, style.bold);
        modifier.set(Modifier::ITALIC, style.italic);
        modifier.set(Modifier::UNDERLINED, style.underline);
        self.text
            .fg(color(style.fg, self.true_color))
            .add_modifier(modifier)
    }
}

fn color(Rgb(r, g, b): Rgb, true_color: bool) -> Color {
    if true_color {
        return Color::Rgb(r, g, b);
    }
    // The 256-colour palette has a 6×6×6 cube and a ramp of 24 greys.
    const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let nearest = |v: u8| (0u8..6).min_by_key(|i| STEPS[usize::from(*i)].abs_diff(v));
    let distance = |x: u8, y: u8, z: u8| {
        let d = |a: u8, b: u8| u32::from(a.abs_diff(b)).pow(2);
        d(x, r) + d(y, g) + d(z, b)
    };
    let cube = [r, g, b].map(|v| nearest(v).unwrap_or(0));
    let [cr, cg, cb] = cube.map(|i| STEPS[usize::from(i)]);
    let grey = (0u8..24).min_by_key(|i| {
        let v = 8 + i * 10;
        distance(v, v, v)
    });
    let grey = grey.unwrap_or(0);
    let v = 8 + grey * 10;
    if distance(v, v, v) < distance(cr, cg, cb) {
        Color::Indexed(232 + grey)
    } else {
        Color::Indexed(16 + 36 * cube[0] + 6 * cube[1] + cube[2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_back_to_256_colours() {
        assert_eq!(color(Rgb(255, 0, 0), false), Color::Indexed(196));
        assert_eq!(color(Rgb(28, 28, 28), false), Color::Indexed(234));
        assert_eq!(color(Rgb(1, 2, 3), true), Color::Rgb(1, 2, 3));
    }
}
