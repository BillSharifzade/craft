//! Syntax highlighting: languages, incremental parsing and colours.

pub mod highlighter;
pub mod registry;
pub mod theme;

pub use highlighter::{HighlightError, Highlighter, Span, shift_spans};
pub use registry::{LangId, Language, detect};
pub use theme::{Rgb, Style, Theme, Token};
