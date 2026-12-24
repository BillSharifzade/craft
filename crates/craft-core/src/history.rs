//! Undo and redo as groups of reversible changes.

use crate::edit::Change;
use crate::edit::Fragment;
use crate::selection::Selection;

/// Old groups are dropped once the history holds more text than this…
const MAX_BYTES: usize = 64 << 20;
/// …but the most recent ones are always kept.
const MIN_GROUPS: usize = 50;

/// What produced a change; neighbouring changes of one kind undo together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Typing,
    DeleteLeft,
    DeleteRight,
    Other,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub changes: Vec<Change>,
    pub before: Selection,
    pub after: Selection,
    state_before: u64,
    state_after: u64,
}

impl Group {
    fn bytes(&self) -> usize {
        let size = |c: &Change| c.removed.len_bytes() + c.inserted.len_bytes();
        self.changes.iter().map(size).sum::<usize>() + size_of::<Self>()
    }
}

/// The undo and redo stacks of one document.
#[derive(Debug, Default)]
pub struct History {
    undo: Vec<Group>,
    redo: Vec<Group>,
    /// Kind of the newest group while it may still grow.
    open: Option<Kind>,
    /// Names the current text; going back to it brings the old name back.
    state: u64,
    last_state: u64,
    bytes: usize,
}

impl History {
    /// Identity of the current text. Equal states mean equal text.
    #[must_use]
    pub const fn state(&self) -> u64 {
        self.state
    }

    /// Ends the current group, so the next edit undoes on its own.
    pub fn close_group(&mut self) {
        self.open = None;
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub(crate) fn record(
        &mut self,
        changes: Vec<Change>,
        before: Selection,
        after: Selection,
        kind: Kind,
    ) {
        self.redo.clear();
        self.last_state += 1;
        let state_before = self.state;
        self.state = self.last_state;

        let joined = self.open == Some(kind)
            && changes.len() == 1
            && self.undo.last_mut().is_some_and(|group| {
                let ok = group.changes.last_mut().is_some_and(|last| {
                    let grown = join(last, &changes[0], kind);
                    if grown {
                        self.bytes +=
                            changes[0].inserted.len_bytes() + changes[0].removed.len_bytes();
                    }
                    grown
                });
                if ok {
                    group.after = after;
                    group.state_after = self.state;
                }
                ok
            });
        if !joined {
            let group = Group {
                changes,
                before,
                after,
                state_before,
                state_after: self.state,
            };
            self.bytes += group.bytes();
            self.undo.push(group);
            self.trim();
        }
        self.open = (kind != Kind::Other).then_some(kind);
    }

    fn trim(&mut self) {
        let mut drop = 0;
        while self.bytes > MAX_BYTES && self.undo.len() - drop > MIN_GROUPS {
            self.bytes = self.bytes.saturating_sub(self.undo[drop].bytes());
            drop += 1;
        }
        self.undo.drain(..drop);
    }

    /// Takes the group to undo; the caller applies its inverse.
    pub(crate) fn undo(&mut self) -> Option<Group> {
        self.open = None;
        let group = self.undo.pop()?;
        self.state = group.state_before;
        self.redo.push(group.clone());
        Some(group)
    }

    /// Takes the group to apply again.
    pub(crate) fn redo(&mut self) -> Option<Group> {
        self.open = None;
        let group = self.redo.pop()?;
        self.state = group.state_after;
        self.undo.push(group.clone());
        Some(group)
    }
}

/// Extends `last` with `next` when they are parts of one gesture.
fn join(last: &mut Change, next: &Change, kind: Kind) -> bool {
    let (Fragment::Small(last_in), Fragment::Small(last_out)) =
        (&mut last.inserted, &mut last.removed)
    else {
        return false;
    };
    let (Fragment::Small(next_in), Fragment::Small(next_out)) = (&next.inserted, &next.removed)
    else {
        return false;
    };
    match kind {
        Kind::Typing => {
            let adjacent = next.at == last.at + last_in.chars().count();
            // A new word starts a new step, so undo goes back word by word.
            let new_word =
                last_in.ends_with(char::is_whitespace) && !next_in.starts_with(char::is_whitespace);
            if !adjacent || !next_out.is_empty() || new_word {
                return false;
            }
            last_in.push_str(next_in);
        }
        Kind::DeleteLeft => {
            if next.at + next_out.chars().count() != last.at || next_out.contains('\n') {
                return false;
            }
            last_out.insert_str(0, next_out);
            last.at = next.at;
        }
        Kind::DeleteRight => {
            if next.at != last.at || next_out.contains('\n') {
                return false;
            }
            last_out.push_str(next_out);
        }
        Kind::Other => return false,
    }
    true
}
