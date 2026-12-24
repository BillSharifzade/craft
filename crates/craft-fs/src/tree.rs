//! The file tree. Folders are read only when they are opened.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(u32);

/// One name inside a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: OsString,
    pub dir: bool,
    pub link: bool,
}

/// Reads one folder, sorted for display: folders first, then by name.
///
/// # Errors
/// Fails when the folder cannot be read or `cancel` was set.
pub fn list(path: &Path, cancel: &AtomicBool) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for (n, entry) in fs::read_dir(path)?.enumerate() {
        if n % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let entry = entry?;
        let kind = entry.file_type()?;
        let link = kind.is_symlink();
        entries.push(Entry {
            name: entry.file_name(),
            // Only links cost an extra look at the disk.
            dir: kind.is_dir() || link && fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()),
            link,
        });
    }
    entries.sort_by_cached_key(|e| {
        let folded = e.name.to_string_lossy().to_lowercase();
        (!e.dir, folded, e.name.clone())
    });
    Ok(entries)
}

#[derive(Debug)]
pub struct Node {
    pub name: OsString,
    pub dir: bool,
    pub link: bool,
    pub depth: u16,
    parent: Option<NodeId>,
    /// `None` until the folder has been read.
    children: Option<Vec<NodeId>>,
}

/// The tree and which part of it is visible.
#[derive(Debug)]
pub struct FileTree {
    nodes: Vec<Node>,
    free: Vec<NodeId>,
    root: NodeId,
    root_path: PathBuf,
    expanded: HashSet<NodeId>,
    selected: Option<NodeId>,
    show_hidden: bool,
    /// Visible nodes from top to bottom, without the root.
    rows: Vec<NodeId>,
}

impl FileTree {
    #[must_use]
    pub fn new(root_path: PathBuf, show_hidden: bool) -> Self {
        let root = Node {
            name: root_path
                .file_name()
                .unwrap_or(root_path.as_os_str())
                .to_owned(),
            dir: true,
            link: false,
            depth: 0,
            parent: None,
            children: None,
        };
        Self {
            nodes: vec![root],
            free: Vec::new(),
            root: NodeId(0),
            root_path,
            expanded: HashSet::from([NodeId(0)]),
            selected: None,
            show_hidden,
            rows: Vec::new(),
        }
    }

    #[must_use]
    pub const fn root(&self) -> NodeId {
        self.root
    }

    #[must_use]
    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    #[must_use]
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id.0 as usize]
    }

    #[must_use]
    pub fn rows(&self) -> &[NodeId] {
        &self.rows
    }

    #[must_use]
    pub fn row_of(&self, id: NodeId) -> Option<usize> {
        self.rows.iter().position(|row| *row == id)
    }

    #[must_use]
    pub const fn selected(&self) -> Option<NodeId> {
        self.selected
    }

    #[must_use]
    pub fn selected_row(&self) -> Option<usize> {
        self.selected.and_then(|id| self.row_of(id))
    }

    pub fn select(&mut self, id: Option<NodeId>) {
        self.selected = id;
    }

    #[must_use]
    pub fn is_expanded(&self, id: NodeId) -> bool {
        self.expanded.contains(&id)
    }

    #[must_use]
    pub fn is_loaded(&self, id: NodeId) -> bool {
        self.node(id).children.is_some()
    }

    #[must_use]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).parent
    }

    #[must_use]
    pub const fn shows_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn set_show_hidden(&mut self, show: bool) {
        self.show_hidden = show;
        self.rebuild();
    }

    /// The full path of a node.
    #[must_use]
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut names = Vec::new();
        let mut at = id;
        while let Some(parent) = self.node(at).parent {
            names.push(&self.node(at).name);
            at = parent;
        }
        let mut path = self.root_path.clone();
        path.extend(names.into_iter().rev());
        path
    }

    /// Finds the node of a path as far as folders have been read.
    #[must_use]
    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let (id, rest) = self.find_deepest(path)?;
        rest.as_os_str().is_empty().then_some(id)
    }

    /// The deepest known node on the way to `path`, and what is left.
    #[must_use]
    pub fn find_deepest(&self, path: &Path) -> Option<(NodeId, PathBuf)> {
        let mut rest = path.strip_prefix(&self.root_path).ok()?.components();
        let mut at = self.root;
        loop {
            let left = rest.as_path().to_path_buf();
            let Some(part) = rest.next() else {
                return Some((at, left));
            };
            let children = self.node(at).children.as_deref().unwrap_or_default();
            let next = children
                .iter()
                .find(|id| self.node(**id).name == part.as_os_str());
            match next {
                Some(id) => at = *id,
                None => return Some((at, left)),
            }
        }
    }

    /// Folders that are open on screen, the root included, in no order.
    #[must_use]
    pub fn open_folders(&self) -> Vec<NodeId> {
        let on_screen = |id: &NodeId| {
            let above = std::iter::successors(self.parent(*id), |up| self.parent(*up));
            above.into_iter().all(|up| self.is_expanded(up))
        };
        self.expanded.iter().copied().filter(on_screen).collect()
    }

    pub fn expand(&mut self, id: NodeId) {
        if self.node(id).dir && self.expanded.insert(id) && self.is_loaded(id) {
            self.rebuild();
        }
    }

    pub fn collapse(&mut self, id: NodeId) {
        if id == self.root || !self.expanded.remove(&id) {
            return;
        }
        // The cursor does not stay inside a closed folder.
        let mut at = self.selected;
        while let Some(node) = at {
            if node == id {
                self.selected = Some(id);
            }
            at = self.node(node).parent;
        }
        self.rebuild();
    }

    fn alloc(&mut self, node: Node) -> NodeId {
        if let Some(id) = self.free.pop() {
            self.nodes[id.0 as usize] = node;
            return id;
        }
        self.nodes.push(node);
        NodeId(u32::try_from(self.nodes.len() - 1).unwrap_or(u32::MAX))
    }

    fn release(&mut self, id: NodeId) {
        let mut stack = vec![id];
        while let Some(id) = stack.pop() {
            stack.extend(self.node_mut(id).children.take().unwrap_or_default());
            self.expanded.remove(&id);
            self.node_mut(id).name = OsString::new();
            self.free.push(id);
        }
    }

    /// Stores a fresh listing. Nodes that are still there keep their state.
    /// Returns whether anything is different.
    pub fn set_children(&mut self, dir: NodeId, entries: Vec<Entry>) -> bool {
        let old = self.node_mut(dir).children.take();
        let was_loaded = old.is_some();
        let old = old.unwrap_or_default();
        let same = |id: &NodeId, e: &Entry| {
            let node = self.node(*id);
            node.dir == e.dir && node.name == e.name
        };
        // Both lists have the same order, so usually all but a few entries
        // match from either end. Only the rest has to be looked up by name.
        let front = old.iter().zip(&entries).take_while(|(id, e)| same(id, e));
        let front = front.count();
        let (old_rest, new_rest) = (&old[front..], &entries[front..]);
        let back = old_rest.iter().rev().zip(new_rest.iter().rev());
        let back = back.take_while(|(id, e)| same(id, e)).count();
        let changed = front..old.len() - back;
        if was_loaded
            && old.len() == front
            && entries.len() == front
            && old
                .iter()
                .zip(&entries)
                .all(|(id, e)| self.node(*id).link == e.link)
        {
            self.node_mut(dir).children = Some(old);
            return false;
        }
        // Remember the cursor by place, in case its file is gone.
        let row = self.selected_row();
        let mut known: HashMap<OsString, NodeId> = old[changed]
            .iter()
            .map(|id| (self.node(*id).name.clone(), *id))
            .collect();
        let depth = self.node(dir).depth + u16::from(dir != self.root);
        let mut children = Vec::with_capacity(entries.len());
        let tail = entries.len() - back;
        for (n, entry) in entries.into_iter().enumerate() {
            let kept = if n < front {
                Some(old[n])
            } else if n >= tail {
                Some(old[old.len() - back + (n - tail)])
            } else {
                let found = known.get(&entry.name).copied();
                let found = found.filter(|id| self.node(*id).dir == entry.dir);
                if found.is_some() {
                    known.remove(&entry.name);
                }
                found
            };
            let id = if let Some(id) = kept {
                self.node_mut(id).link = entry.link;
                id
            } else {
                self.alloc(Node {
                    name: entry.name,
                    dir: entry.dir,
                    link: entry.link,
                    depth,
                    parent: Some(dir),
                    children: None,
                })
            };
            children.push(id);
        }
        self.node_mut(dir).children = Some(children);
        let mut cursor_lost = false;
        for id in known.into_values() {
            let mut at = self.selected;
            while let Some(node) = at {
                cursor_lost |= node == id;
                at = self.node(node).parent;
            }
            self.release(id);
        }
        if cursor_lost {
            self.selected = None;
        }
        self.rebuild();
        if cursor_lost && let Some(row) = row {
            let row = row.min(self.rows.len().saturating_sub(1));
            self.selected = self.rows.get(row).copied();
        }
        true
    }

    /// Whether a name counts as hidden.
    #[must_use]
    pub fn is_hidden(name: &OsStr) -> bool {
        name.as_bytes().first() == Some(&b'.')
    }

    fn rebuild(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.clear();
        let mut stack = vec![self.root];
        while let Some(id) = stack.pop() {
            if id != self.root {
                rows.push(id);
            }
            if self.expanded.contains(&id)
                && let Some(children) = &self.node(id).children
            {
                let visible = children
                    .iter()
                    .rev()
                    .filter(|c| self.show_hidden || !Self::is_hidden(&self.node(**c).name));
                stack.extend(visible);
            }
        }
        self.rows = rows;
        // The cursor never sits on a row that is not there.
        if self.selected.is_some() && self.selected_row().is_none() {
            let mut at = self.selected;
            self.selected = loop {
                match at.and_then(|id| self.node(id).parent) {
                    Some(parent) if self.row_of(parent).is_some() => break Some(parent),
                    None => break None,
                    up => at = up,
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> Entry {
        Entry {
            name: name.trim_end_matches('/').into(),
            dir: name.ends_with('/'),
            link: false,
        }
    }

    fn entries(names: &str) -> Vec<Entry> {
        names.split_whitespace().map(entry).collect()
    }

    fn shown(tree: &FileTree) -> String {
        let line = |id: &NodeId| {
            let node = tree.node(*id);
            format!(
                "{}{}",
                "-".repeat(node.depth.into()),
                node.name.to_string_lossy()
            )
        };
        tree.rows().iter().map(line).collect::<Vec<_>>().join(" ")
    }

    fn sample() -> (FileTree, NodeId) {
        let mut tree = FileTree::new("/p".into(), false);
        tree.set_children(tree.root(), entries("src/ .git/ a.txt z.txt"));
        let src = tree.find(Path::new("/p/src")).unwrap_or(tree.root());
        tree.expand(src);
        tree.set_children(src, entries("deep/ lib.rs main.rs"));
        (tree, src)
    }

    #[test]
    fn shows_what_is_open() {
        let (mut tree, src) = sample();
        assert_eq!(shown(&tree), "src -deep -lib.rs -main.rs a.txt z.txt");
        tree.set_show_hidden(true);
        assert_eq!(shown(&tree), "src -deep -lib.rs -main.rs .git a.txt z.txt");
        tree.collapse(src);
        assert_eq!(shown(&tree), "src .git a.txt z.txt");
        tree.expand(src);
        let main = tree.find(Path::new("/p/src/main.rs"));
        assert_eq!(
            main.map(|id| tree.path(id)),
            Some(PathBuf::from("/p/src/main.rs"))
        );
        assert_eq!(tree.find(Path::new("/elsewhere")), None);
        let deepest = tree.find_deepest(Path::new("/p/src/deep/x/y"));
        assert_eq!(
            deepest.map(|(id, rest)| (tree.path(id), rest)),
            Some((PathBuf::from("/p/src/deep"), PathBuf::from("x/y")))
        );
    }

    #[test]
    fn a_new_listing_keeps_open_folders_and_the_cursor() {
        let (mut tree, src) = sample();
        let main = tree.find(Path::new("/p/src/main.rs"));
        tree.select(main);
        assert!(tree.set_children(tree.root(), entries("src/ b.txt z.txt")));
        assert_eq!(shown(&tree), "src -deep -lib.rs -main.rs b.txt z.txt");
        assert_eq!(tree.selected(), main);
        assert!(!tree.set_children(tree.root(), entries("src/ b.txt z.txt")));

        tree.set_children(src, entries("deep/ lib.rs"));
        assert_eq!(tree.selected_row(), Some(3), "the next file takes over");
        tree.set_children(tree.root(), entries("b.txt"));
        assert_eq!(shown(&tree), "b.txt");
        assert_eq!(tree.selected_row(), Some(0));
    }

    proptest::proptest! {
        /// Whatever changes, the tree shows the new listing, and an entry
        /// that stays is still the same node.
        #[test]
        fn any_listing_can_follow_any_other(
            lists in proptest::collection::vec(
                proptest::collection::btree_map(0..12u8, 0..3u8, 0..12), 1..6)
        ) {
            let mut tree = FileTree::new("/p".into(), false);
            let mut before: HashMap<(OsString, bool), NodeId> = HashMap::new();
            for list in lists {
                let new: Vec<Entry> = list
                    .iter()
                    .map(|(n, kind)| Entry {
                        name: format!("{n:02}").into(),
                        dir: *kind == 1,
                        link: *kind == 2,
                    })
                    .collect();
                let changed = tree.set_children(tree.root(), new.clone());
                let now: Vec<Entry> = tree
                    .rows()
                    .iter()
                    .map(|id| tree.node(*id))
                    .map(|n| Entry { name: n.name.clone(), dir: n.dir, link: n.link })
                    .collect();
                proptest::prop_assert_eq!(&now, &new);
                let after: HashMap<_, _> = tree
                    .rows()
                    .iter()
                    .map(|id| ((tree.node(*id).name.clone(), tree.node(*id).dir), *id))
                    .collect();
                for (key, id) in &after {
                    if let Some(old) = before.get(key) {
                        proptest::prop_assert_eq!(old, id);
                    }
                }
                proptest::prop_assert!(changed || after == before);
                before = after;
            }
        }
    }

    #[test]
    fn a_file_that_becomes_a_folder_is_a_new_node() {
        let (mut tree, _) = sample();
        tree.set_children(tree.root(), entries("src"));
        assert_eq!(shown(&tree), "src");
        let node = tree.find(Path::new("/p/src")).map(|id| tree.node(id).dir);
        assert_eq!(node, Some(false));
    }

    #[test]
    fn closing_a_folder_moves_the_cursor_out() {
        let (mut tree, src) = sample();
        tree.select(tree.find(Path::new("/p/src/lib.rs")));
        tree.collapse(src);
        assert_eq!(tree.selected(), Some(src));
    }

    #[test]
    fn lists_folders_first() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        for name in ["b", "A", "c"] {
            fs::write(dir.path().join(name), "")?;
        }
        fs::create_dir(dir.path().join("z"))?;
        std::os::unix::fs::symlink("z", dir.path().join("y"))?;
        std::os::unix::fs::symlink("nowhere", dir.path().join("x"))?;
        let names: Vec<String> = list(dir.path(), &AtomicBool::new(false))?
            .iter()
            .map(|e| e.name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["y", "z", "A", "b", "c", "x"]);
        assert!(list(dir.path(), &AtomicBool::new(true)).is_err());
        Ok(())
    }
}
