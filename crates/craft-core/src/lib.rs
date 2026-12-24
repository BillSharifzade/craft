//! Pure editing logic: text, selections, edits, undo and search.
//!
//! Nothing in this crate touches the disk or the terminal.

pub mod buffer;
pub mod edit;
pub mod fuzzy;
pub mod hash;
pub mod history;
pub mod position;
pub mod search;
pub mod selection;

pub use buffer::{DiskStamp, DocId, Document, Encoding, Eol, FileFormat, Indent, ViewState};
pub use edit::{Change, EditOp, Fragment};
pub use position::{BytePoint, EditSpan, Metrics};
pub use ropey::Rope;
pub use selection::{Motion, Selection};
