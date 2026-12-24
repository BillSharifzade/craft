//! The tree, and work on files and folders.

use std::io;
use std::path::{Component, Path, PathBuf};

use craft_fs::ops::{self, OpError};
use craft_fs::tree::Entry;

use super::{App, name, stop};
use crate::command::{Clash, Command, FileOp, TreeStep};
use crate::workers::{Cancel, Job};

/// A folder that is being read.
#[derive(Debug)]
pub struct Listing {
    cancel: Cancel,
    /// It changed meanwhile, so read it once more.
    again: bool,
}

/// A file or folder that was cut or copied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clipped {
    path: PathBuf,
    cut: bool,
}

/// File work on its way.
#[derive(Debug)]
pub struct Running {
    id: u64,
    op: FileOp,
    cancel: Cancel,
}

impl Running {
    /// Whether this renames or removes `path` or a folder around it.
    pub(super) fn moves(&self, path: &Path) -> bool {
        source(&self.op).is_some_and(|from| path.starts_with(from))
    }
}

/// What will no longer be where it was.
fn source(op: &FileOp) -> Option<&Path> {
    match op {
        FileOp::Move { from, .. } => Some(from),
        FileOp::Trash(path) | FileOp::Delete(path) => Some(path),
        FileOp::Copy { .. } | FileOp::CreateFile(_) | FileOp::CreateDir(_) => None,
    }
}

impl App {
    // Reading folders

    pub(super) fn list(&mut self, folder: &Path) {
        if let Some(listing) = self.listings.get_mut(folder) {
            listing.again = true;
            return;
        }
        let cancel = Cancel::default();
        let listing = Listing {
            cancel: cancel.clone(),
            again: false,
        };
        self.listings.insert(folder.to_path_buf(), listing);
        self.jobs.push(Job::List {
            path: folder.to_path_buf(),
            cancel,
        });
    }

    pub(super) fn listed(&mut self, folder: &Path, result: io::Result<Vec<Entry>>) {
        let again = self.listings.remove(folder).is_some_and(|l| l.again);
        let Some(id) = self.tree.find(folder) else {
            return;
        };
        match result {
            Ok(entries) => {
                let first = !self.tree.is_loaded(id);
                self.dirty |= self.tree.set_children(id, entries) || first;
                if id == self.tree.root() {
                    self.tree_note = None;
                    if self.tree.selected().is_none() && self.revealing.is_none() {
                        self.tree.select(self.tree.rows().first().copied());
                    }
                }
                if again {
                    self.list(folder);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                if again {
                    self.list(folder);
                }
            }
            Err(e) => {
                let problem = craft_fs::describe(&e);
                self.dirty = true;
                if id == self.tree.root() {
                    self.tree.set_children(id, Vec::new());
                    self.tree_note = Some(problem);
                } else {
                    self.tree.collapse(id);
                    if e.kind() != io::ErrorKind::NotFound {
                        self.warn(format!("{}: {problem}", name(folder)));
                    }
                }
            }
        }
        self.reveal_step();
    }

    // Moving around in the tree

    pub(super) fn tree_step(&mut self, step: TreeStep) {
        let len = self.tree.rows().len();
        if len == 0 {
            return;
        }
        self.tree_reveal = true;
        let last = len - 1;
        let page = usize::from(self.layout.tree.height).max(2) - 1;
        let row = self.tree.selected_row();
        let by = |delta: isize| row.map_or(0, |row| row.saturating_add_signed(delta).min(last));
        let row = match step {
            TreeStep::Rows(delta) => by(delta),
            TreeStep::Pages(delta) => by(delta * page.cast_signed()),
            TreeStep::First => 0,
            TreeStep::Last => last,
            TreeStep::In => {
                let Some(id) = self.tree.selected() else {
                    return;
                };
                if !self.tree.node(id).dir {
                    return;
                }
                if !self.tree.is_expanded(id) {
                    return self.toggle_folder(id);
                }
                let below = by(1);
                let is_inside = self.tree.parent(self.tree.rows()[below]) == Some(id);
                if is_inside { below } else { by(0) }
            }
            TreeStep::Out => {
                let Some(id) = self.tree.selected() else {
                    return;
                };
                if self.tree.is_expanded(id) {
                    return self.toggle_folder(id);
                }
                let parent = self.tree.parent(id);
                parent.and_then(|id| self.tree.row_of(id)).unwrap_or(by(0))
            }
        };
        self.tree.select(Some(self.tree.rows()[row]));
    }

    pub(super) fn tree_open(&mut self) {
        let Some(id) = self.tree.selected() else {
            return;
        };
        if self.tree.node(id).dir {
            self.toggle_folder(id);
        } else {
            let path = self.tree.path(id);
            self.open(&path, None);
        }
    }

    pub(super) fn toggle_folder(&mut self, id: craft_fs::tree::NodeId) {
        let path = self.tree.path(id);
        if self.tree.is_expanded(id) {
            self.tree.collapse(id);
            if let Some(listing) = self.listings.get(&path) {
                stop(&listing.cancel);
            }
        } else {
            self.tree.expand(id);
            // Also when it was read before; it was not watched while closed.
            self.list(&path);
        }
    }

    pub(super) fn reveal_active(&mut self) {
        if let Some(path) = self.active().and_then(|open| open.doc.path.clone()) {
            self.sidebar_visible = true;
            self.reveal(path);
        }
    }

    /// Selects a path in the tree, opening the folders around it.
    pub(super) fn reveal(&mut self, path: PathBuf) {
        self.revealing = Some(path);
        self.reveal_step();
    }

    /// Goes on as far as folders have been read.
    fn reveal_step(&mut self) {
        let Some(path) = &self.revealing else { return };
        let Some((id, rest)) = self.tree.find_deepest(path) else {
            let text = format!("{} is outside this folder", name(path));
            self.revealing = None;
            return self.tell(text);
        };
        if rest.as_os_str().is_empty() {
            let mut names = path.strip_prefix(self.tree.root_path()).into_iter();
            let hidden = names.any(|rest| rest.iter().any(craft_fs::tree::FileTree::is_hidden));
            if hidden && !self.tree.shows_hidden() {
                self.tree.set_show_hidden(true);
            }
            self.revealing = None;
            self.tree.select(Some(id));
            self.tree_reveal = true;
            self.dirty = true;
            return;
        }
        let folder = self.tree.path(id);
        let reading = self.listings.contains_key(&folder);
        if self.tree.is_expanded(id) && self.tree.is_loaded(id) && !reading {
            // It is simply not there.
            self.revealing = None;
        } else if !reading {
            self.tree.expand(id);
            self.list(&folder);
        }
    }

    // Working on files

    /// The folder in which new things are made.
    pub(super) fn target_folder(&self) -> PathBuf {
        let root = self.tree.root_path().to_path_buf();
        let Some(path) = self.subject() else {
            return root;
        };
        let is_folder = self
            .tree
            .find(&path)
            .is_some_and(|id| self.tree.node(id).dir);
        if is_folder {
            path
        } else {
            path.parent().map_or(root, Path::to_path_buf)
        }
    }

    pub(super) fn clip_file(&mut self, cut: bool) {
        let Some(path) = self.subject_file() else {
            return;
        };
        let verb = if cut { "Move" } else { "Copy" };
        self.tell(format!(
            "{verb} {}: choose a folder and press Ctrl+V",
            name(&path)
        ));
        self.clipped = Some(Clipped { path, cut });
    }

    pub(super) fn has_clipped_file(&self) -> bool {
        self.clipped.is_some()
    }

    pub(super) fn paste_file(&mut self) {
        let Some(Clipped { path: from, cut }) = self.clipped.clone() else {
            return self.tell("Nothing was cut or copied");
        };
        let Some(file) = from.file_name() else { return };
        let to = self.target_folder().join(file);
        if cut {
            self.clipped = None;
            if to != from {
                self.start(FileOp::Move {
                    from,
                    to,
                    clash: Clash::Ask,
                });
            }
        } else {
            // Pasting next to the original makes a copy with a new name.
            let clash = if to == from {
                Clash::KeepBoth
            } else {
                Clash::Ask
            };
            self.start(FileOp::Copy { from, to, clash });
        }
    }

    pub(super) fn duplicate(&mut self) {
        if let Some(from) = self.subject_file() {
            let to = from.clone();
            self.start(FileOp::Copy {
                from,
                to,
                clash: Clash::KeepBoth,
            });
        }
    }

    /// Like `subject`, but never the root itself.
    pub(super) fn subject_file(&self) -> Option<PathBuf> {
        self.subject().filter(|path| path != self.tree.root_path())
    }

    pub(super) fn start(&mut self, op: FileOp) {
        // A file that is being saved must not move at the same time.
        let docs = source(&op).map(|from| self.docs_below(from));
        let saving = docs
            .unwrap_or_default()
            .into_iter()
            .any(|id| self.doc(id).is_some_and(super::OpenDoc::is_saving));
        if saving {
            self.waiting.push(op);
            return;
        }
        let id = self.id();
        let cancel = Cancel::default();
        self.jobs.push(Job::Files {
            id,
            op: op.clone(),
            cancel: cancel.clone(),
        });
        self.running.push(Running { id, op, cancel });
    }

    /// Starts what had to wait for a save.
    pub(super) fn start_waiting(&mut self) {
        for op in std::mem::take(&mut self.waiting) {
            self.start(op);
        }
    }

    pub(super) fn stop_file_work(&mut self) {
        self.waiting.clear();
        for running in &self.running {
            stop(&running.cancel);
        }
    }

    /// What is going on, for the status line.
    pub(super) fn working_on(&self) -> Option<String> {
        self.running.first().and_then(|running| {
            let (verb, path) = match &running.op {
                FileOp::Copy { from, .. } => ("Copying", from),
                FileOp::Move { from, .. } => ("Moving", from),
                FileOp::Trash(path) | FileOp::Delete(path) => ("Deleting", path),
                FileOp::CreateFile(_) | FileOp::CreateDir(_) => return None,
            };
            Some(format!("{verb} {}…", name(path)))
        })
    }

    pub(super) fn files_done(&mut self, id: u64, result: Result<PathBuf, OpError>) {
        let Some(at) = self.running.iter().position(|running| running.id == id) else {
            return;
        };
        let op = self.running.remove(at).op;
        self.dirty = true;
        match result {
            Ok(path) => self.succeeded(&op, path),
            Err(OpError::Exists(taken)) => self.taken(op, &taken),
            Err(OpError::Cancelled) => self.tell("Stopped; nothing was changed"),
            Err(e) => {
                self.warn(match &op {
                    FileOp::Trash(path) => {
                        format!("{} was not deleted: {e}", name(path))
                    }
                    _ => e.to_string(),
                });
                // Part of the work may have been done.
                self.refresh(&op);
            }
        }
        self.save_waiting();
        self.leave();
    }

    fn succeeded(&mut self, op: &FileOp, path: PathBuf) {
        self.refresh(op);
        match op {
            FileOp::CreateFile(_) => {
                self.open(&path, None);
                self.reveal(path);
            }
            FileOp::CreateDir(_) => self.reveal(path),
            FileOp::Copy { .. } => {
                self.tell(format!("Copied to {}", self.show(&path)));
                self.reveal(path);
            }
            FileOp::Move { from, .. } => {
                self.follow_move(from, &path);
                self.tell(format!("{} is now {}", name(from), self.show(&path)));
                if self.clipped.as_ref().is_some_and(|c| c.path == *from) {
                    self.clipped = None;
                }
                self.reveal(path);
            }
            FileOp::Trash(_) | FileOp::Delete(_) => {
                let what = name(&path);
                self.tell(if matches!(op, FileOp::Trash(_)) {
                    format!("{what} was moved to the trash")
                } else {
                    format!("{what} was deleted")
                });
                for id in self.docs_below(&path) {
                    // Unsaved edits stay open; they are the only copy now.
                    if self.doc(id).is_some_and(super::OpenDoc::is_clean) {
                        let focus = self.focus;
                        self.drop_doc(id);
                        self.focus = focus;
                    }
                }
            }
        }
    }

    /// Reads the folders again that an operation touched.
    fn refresh(&mut self, op: &FileOp) {
        let (from, to) = match op {
            FileOp::Move { from, to, .. } => (Some(from), Some(to)),
            FileOp::Copy { to: path, .. }
            | FileOp::CreateFile(path)
            | FileOp::CreateDir(path)
            | FileOp::Trash(path)
            | FileOp::Delete(path) => (None, Some(path)),
        };
        for path in [from, to].into_iter().flatten() {
            // New folders may have been made on the way; the deepest known
            // one is where the change shows.
            let folder = path.parent().and_then(|dir| self.tree.find_deepest(dir));
            if let Some((id, _)) = folder
                && self.tree.is_expanded(id)
            {
                self.list(&self.tree.path(id));
            }
        }
    }

    /// The name is taken: let the user decide.
    fn taken(&mut self, op: FileOp, taken: &Path) {
        let with = |clash| {
            let mut op = op.clone();
            if let FileOp::Move { clash: c, .. } | FileOp::Copy { clash: c, .. } = &mut op {
                *c = clash;
            }
            Command::Files(op)
        };
        match &op {
            FileOp::Move { .. } | FileOp::Copy { .. } => self.ask(
                "Name already taken",
                vec![
                    format!("“{}” already exists there.", name(taken)),
                    "If you replace it, the old one goes to the trash.".to_owned(),
                ],
                vec![
                    ("Cancel", Command::Cancel),
                    ("Keep both", with(Clash::KeepBoth)),
                    ("Replace", with(Clash::Replace)),
                ],
            ),
            _ => self.warn(format!("“{}” already exists", name(taken))),
        }
    }

    pub(super) fn copy_path(&mut self, relative: bool) {
        let Some(path) = self.subject() else { return };
        let text = if relative {
            let root = self.tree.root_path();
            match path.strip_prefix(root) {
                Ok(rest) if rest.as_os_str().is_empty() => ".".to_owned(),
                Ok(rest) => rest.to_string_lossy().into_owned(),
                Err(_) => path.to_string_lossy().into_owned(),
            }
        } else {
            path.to_string_lossy().into_owned()
        };
        self.tell(format!("Copied {text}"));
        self.copy(text);
    }

    pub(super) fn open_folder(&mut self) {
        let Some(path) = self.subject() else { return };
        let folder = match path.parent() {
            Some(parent) if path != self.tree.root_path() => parent.to_path_buf(),
            _ => path,
        };
        self.tell(format!("Opening {}", folder.display()));
        self.jobs.push(Job::OpenFolder(folder));
    }

    /// Turns what was typed into a path: absolute, from the home folder, or
    /// relative to `base`.
    pub(super) fn typed_path(&self, base: &Path, typed: &str) -> Result<PathBuf, String> {
        let typed = typed.trim();
        if typed.is_empty() {
            return Err("Type a name".to_owned());
        }
        let path = match typed.strip_prefix("~/") {
            Some(rest) => std::env::home_dir()
                .ok_or("There is no home folder")?
                .join(rest),
            None => base.join(typed),
        };
        // `..` is resolved here, so every path has one spelling.
        let mut clean = PathBuf::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    clean.pop();
                }
                Component::CurDir => {}
                part => clean.push(part),
            }
        }
        if clean.file_name().is_none() {
            return Err("That is not a name".to_owned());
        }
        Ok(clean)
    }

    /// Checks a new name; the disk is asked again when it is used.
    pub(super) fn free_path(&self, base: &Path, typed: &str) -> Result<PathBuf, String> {
        let path = self.typed_path(base, typed)?;
        if ops::exists(&path) {
            return Err(format!("“{}” already exists", name(&path)));
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moves_and_deletions_take_a_file_away() {
        let running = |op| Running {
            id: 1,
            op,
            cancel: Cancel::default(),
        };
        let from = PathBuf::from("/a/b");
        let file = Path::new("/a/b/c.txt");
        let moving = running(FileOp::Move {
            from: from.clone(),
            to: "/x".into(),
            clash: Clash::Ask,
        });
        assert!(moving.moves(file));
        assert!(!moving.moves(Path::new("/a/bc")));
        assert!(running(FileOp::Trash(from.clone())).moves(file));
        let copying = running(FileOp::Copy {
            from,
            to: "/x".into(),
            clash: Clash::Ask,
        });
        assert!(!copying.moves(file));
    }
}
