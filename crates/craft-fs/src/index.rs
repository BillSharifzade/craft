//! The list of files that quick open searches.

use std::fs;
use std::path::{Path, PathBuf};

use craft_core::fuzzy;

/// Enough for very large projects while memory stays bounded.
const MAX_FILES: usize = 400_000;

/// Paths relative to the root, packed into one string.
#[derive(Debug, Default)]
pub struct Index {
    paths: String,
    /// Lower case copy with the same offsets where possible.
    lower: String,
    /// End of each path in `paths` and in `lower`.
    ends: Vec<(u32, u32)>,
}

/// A path that fits the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    pub path: String,
    pub matched: Vec<usize>,
}

impl Index {
    #[must_use]
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }

    fn push(&mut self, path: &str) {
        self.paths.push_str(path);
        self.lower.push_str(&path.to_lowercase());
        let end = |s: &str| u32::try_from(s.len()).unwrap_or(u32::MAX);
        self.ends.push((end(&self.paths), end(&self.lower)));
    }

    fn get(&self, at: usize) -> (&str, &str) {
        let start = at.checked_sub(1).map_or((0, 0), |i| self.ends[i]);
        let end = self.ends[at];
        (
            &self.paths[start.0 as usize..end.0 as usize],
            &self.lower[start.1 as usize..end.1 as usize],
        )
    }

    /// The best matches, best first.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<Match> {
        let query = query.to_lowercase();
        let mut rated: Vec<(i32, usize)> = (0..self.len())
            .filter_map(|i| fuzzy::score(&query, self.get(i).1).map(|s| (s, i)))
            .collect();
        let order = |a: &(i32, usize), b: &(i32, usize)| {
            b.0.cmp(&a.0)
                .then_with(|| self.get(a.1).0.cmp(self.get(b.1).0))
        };
        if rated.len() > limit {
            rated.select_nth_unstable_by(limit, order);
            rated.truncate(limit);
        }
        rated.sort_unstable_by(order);
        let found = rated.into_iter().map(|(_, i)| {
            let (path, lower) = self.get(i);
            Match {
                // Letters whose lower case is longer would shift offsets.
                matched: if path.len() == lower.len() {
                    fuzzy::positions(&query, lower)
                } else {
                    Vec::new()
                },
                path: path.to_owned(),
            }
        });
        found.collect()
    }
}

/// What to leave out of the list.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub hidden: bool,
    /// Folder names that are never entered.
    pub skip: Vec<String>,
}

/// Collects the files under a folder one folder at a time, so the caller
/// can stop or answer questions in between.
#[derive(Debug)]
pub struct Walk {
    root: PathBuf,
    todo: Vec<PathBuf>,
    filter: Filter,
}

impl Walk {
    #[must_use]
    pub fn new(root: &Path, filter: Filter) -> Self {
        Self {
            root: root.to_path_buf(),
            todo: vec![root.to_path_buf()],
            filter,
        }
    }

    /// Reads one more folder. Returns `false` when everything is read.
    pub fn step(&mut self, index: &mut Index) -> bool {
        let Some(folder) = self.todo.pop() else {
            return false;
        };
        // Folders that cannot be read are left out.
        let Ok(entries) = fs::read_dir(&folder) else {
            return true;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !self.filter.hidden && name.starts_with('.') {
                continue;
            }
            if kind.is_dir() {
                if !self.filter.skip.iter().any(|s| *s == name) {
                    self.todo.push(entry.path());
                }
            } else if index.len() < MAX_FILES
                // Links to folders are not followed; they may form a loop.
                && (kind.is_file() || entry.path().is_file())
                && let Ok(path) = entry.path().strip_prefix(&self.root)
                && let Some(path) = path.to_str()
            {
                index.push(path);
            }
        }
        index.len() < MAX_FILES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_and_finds_files() -> std::io::Result<()> {
        let dir = tempfile::tempdir()?;
        for path in ["src/ui/View.rs", "target/view.o", ".git/view", "notes.txt"] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap_or(dir.path()))?;
            fs::write(path, "")?;
        }
        std::os::unix::fs::symlink(".", dir.path().join("loop"))?;
        let mut index = Index::default();
        let filter = Filter {
            hidden: false,
            skip: vec!["target".into()],
        };
        let mut walk = Walk::new(dir.path(), filter);
        while walk.step(&mut index) {}
        assert_eq!(index.len(), 2);
        let found = index.search("VIEW", 10);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "src/ui/View.rs");
        assert_eq!(found[0].matched, [7, 8, 9, 10]);
        assert_eq!(index.search("", 1).len(), 1);
        Ok(())
    }
}
