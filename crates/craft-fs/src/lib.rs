//! Everything that touches the disk: loading, saving, the recovery journal,
//! file operations, the file tree and change notifications.

pub mod index;
pub mod journal;
pub mod load;
pub mod ops;
pub mod save;
pub mod tree;
pub mod watch;

/// An I/O error in words, without the numeric code `std` appends.
#[must_use]
pub fn describe(error: &std::io::Error) -> String {
    let mut text = error.to_string();
    if let Some(at) = text.find(" (os error") {
        text.truncate(at);
    }
    text
}
