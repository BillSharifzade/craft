//! Colours: what each kind of text looks like in the dark and light theme.

/// The kind of a highlighted piece of text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Token {
    /// Ordinary text; also resets the colour inside another token.
    Plain,
    Comment,
    Keyword,
    Operator,
    Punctuation,
    String,
    Escape,
    Number,
    Constant,
    Function,
    Type,
    Property,
    Parameter,
    Builtin,
    Tag,
    Attribute,
    Label,
    Heading,
    Strong,
    Emphasis,
    Link,
}

impl Token {
    /// Maps a query capture such as `function.method` to a token. Unknown
    /// captures are ignored.
    #[must_use]
    pub fn from_capture(name: &str) -> Option<Self> {
        let mut name = name;
        loop {
            if let Some(token) = Self::exact(name) {
                return Some(token);
            }
            name = &name[..name.rfind('.')?];
        }
    }

    fn exact(name: &str) -> Option<Self> {
        Some(match name {
            "none" | "embedded" | "variable" | "markup" => Self::Plain,
            "comment" => Self::Comment,
            "keyword" | "conditional" | "repeat" | "storageclass" | "preproc" | "import"
            | "charset" | "media" | "supports" | "keyframes" | "type.qualifier" => Self::Keyword,
            "operator" => Self::Operator,
            "punctuation" | "delimiter" => Self::Punctuation,
            "string" | "text.literal" | "markup.raw" => Self::String,
            "escape" | "string.escape" | "string.special" | "string.regexp"
            | "character.special" => Self::Escape,
            "number" | "float" | "boolean" => Self::Number,
            "constant" => Self::Constant,
            "function" | "method" => Self::Function,
            "type" | "constructor" | "namespace" | "module" => Self::Type,
            "property" | "field" | "variable.member" | "string.special.key" => Self::Property,
            "parameter" | "variable.parameter" => Self::Parameter,
            "variable.builtin" => Self::Builtin,
            "tag" => Self::Tag,
            "attribute" => Self::Attribute,
            "label" => Self::Label,
            "text.title" | "markup.heading" => Self::Heading,
            "text.strong" => Self::Strong,
            "text.emphasis" => Self::Emphasis,
            "text.uri" | "text.reference" | "markup.link" | "string.special.uri" => Self::Link,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Style {
    pub fg: Rgb,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// All colours of the interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub text: Rgb,
    pub background: Rgb,
    /// Sidebar, tab row and status line.
    pub panel: Rgb,
    pub panel_text: Rgb,
    /// Secondary text: line numbers, hints, inactive tabs.
    pub faint: Rgb,
    pub border: Rgb,
    pub selection: Rgb,
    /// The current row in the tree, menus and lists.
    pub cursor_row: Rgb,
    pub bracket: Rgb,
    pub found: Rgb,
    pub scrollbar: Rgb,
    pub accent: Rgb,
    pub error: Rgb,
    /// Menus and dialogs.
    pub popup: Rgb,
    code: Code,
}

/// Colours of code; a small set keeps the page calm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Code {
    comment: Rgb,
    keyword: Rgb,
    string: Rgb,
    escape: Rgb,
    number: Rgb,
    function: Rgb,
    kind: Rgb,
    property: Rgb,
    tag: Rgb,
    mark: Rgb,
}

impl Theme {
    pub const DARK: Self = Self {
        text: Rgb(212, 212, 207),
        background: Rgb(27, 28, 30),
        panel: Rgb(34, 35, 38),
        panel_text: Rgb(190, 190, 186),
        faint: Rgb(132, 135, 138),
        border: Rgb(54, 56, 60),
        selection: Rgb(47, 71, 97),
        cursor_row: Rgb(52, 56, 62),
        bracket: Rgb(74, 80, 88),
        found: Rgb(92, 78, 38),
        scrollbar: Rgb(78, 81, 86),
        accent: Rgb(136, 178, 212),
        error: Rgb(230, 140, 132),
        popup: Rgb(41, 43, 47),
        code: Code {
            comment: Rgb(132, 138, 134),
            keyword: Rgb(197, 157, 201),
            string: Rgb(163, 187, 138),
            escape: Rgb(134, 188, 178),
            number: Rgb(214, 168, 120),
            function: Rgb(140, 180, 214),
            kind: Rgb(217, 195, 138),
            property: Rgb(170, 196, 208),
            tag: Rgb(217, 143, 136),
            mark: Rgb(158, 163, 166),
        },
    };

    pub const LIGHT: Self = Self {
        text: Rgb(44, 46, 48),
        background: Rgb(251, 251, 249),
        panel: Rgb(238, 238, 235),
        panel_text: Rgb(66, 68, 70),
        faint: Rgb(104, 107, 110),
        border: Rgb(212, 212, 208),
        selection: Rgb(196, 217, 238),
        cursor_row: Rgb(216, 220, 224),
        bracket: Rgb(206, 212, 218),
        found: Rgb(247, 226, 150),
        scrollbar: Rgb(186, 188, 190),
        accent: Rgb(32, 94, 148),
        error: Rgb(176, 42, 34),
        popup: Rgb(244, 244, 241),
        code: Code {
            comment: Rgb(106, 114, 108),
            keyword: Rgb(134, 58, 140),
            string: Rgb(66, 108, 38),
            escape: Rgb(20, 112, 104),
            number: Rgb(150, 82, 20),
            function: Rgb(32, 94, 148),
            kind: Rgb(126, 92, 14),
            property: Rgb(52, 98, 118),
            tag: Rgb(162, 56, 48),
            mark: Rgb(98, 102, 106),
        },
    };

    #[must_use]
    pub const fn style(&self, token: Token) -> Style {
        let code = &self.code;
        let fg = match token {
            Token::Plain | Token::Parameter | Token::Strong | Token::Emphasis => self.text,
            Token::Comment => code.comment,
            Token::Keyword | Token::Builtin => code.keyword,
            Token::Operator | Token::Punctuation => code.mark,
            Token::String => code.string,
            Token::Escape | Token::Link => code.escape,
            Token::Number | Token::Constant => code.number,
            Token::Function | Token::Heading => code.function,
            Token::Type | Token::Attribute | Token::Label => code.kind,
            Token::Property => code.property,
            Token::Tag => code.tag,
        };
        Style {
            fg,
            bold: matches!(token, Token::Heading | Token::Strong),
            italic: matches!(token, Token::Emphasis),
            underline: matches!(token, Token::Link),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(Rgb(r, g, b): Rgb) -> f64 {
        let linear = |c: u8| {
            let c = f64::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    fn contrast(a: Rgb, b: Rgb) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn everything_is_readable() {
        for (name, t) in [("dark", Theme::DARK), ("light", Theme::LIGHT)] {
            let c = t.code;
            let code = [
                t.text, c.comment, c.keyword, c.string, c.escape, c.number, c.function, c.kind,
                c.property, c.tag, c.mark, t.faint,
            ];
            for fg in code {
                let ratio = contrast(fg, t.background);
                assert!(ratio >= 4.5, "{name}: {fg:?} on the page is {ratio:.2}");
            }
            for bg in [t.panel, t.popup, t.cursor_row] {
                for fg in [t.panel_text, t.text] {
                    assert!(contrast(fg, bg) >= 4.5, "{name}: {fg:?} on {bg:?}");
                }
            }
            for fg in [t.faint, t.error, t.accent] {
                let ratio = contrast(fg, t.panel);
                assert!(ratio >= 4.0, "{name}: {fg:?} on the panel is {ratio:.2}");
            }
            for bg in [t.selection, t.found, t.bracket] {
                assert!(contrast(t.text, bg) >= 4.5, "{name}: text on {bg:?}");
            }
        }
    }

    #[test]
    fn captures_fall_back_to_their_parent() {
        assert_eq!(
            Token::from_capture("function.method.call"),
            Some(Token::Function)
        );
        assert_eq!(
            Token::from_capture("variable.parameter"),
            Some(Token::Parameter)
        );
        assert_eq!(Token::from_capture("spell"), None);
    }
}
