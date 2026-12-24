//! Quick open.

use craft_fs::index::{Filter, Match};
use craft_ui::{Picker, picker};

use super::App;
use super::dialogs::Overlay;
use crate::command::Command;
use crate::workers::Job;

impl App {
    pub(super) fn open_picker(&mut self) {
        self.overlay = Some(Overlay::Picker(Picker {
            note: "reading…".to_owned(),
            ..Picker::default()
        }));
        // Files are only looked for now, never at the start.
        self.jobs.push(Job::Index {
            root: self.tree.root_path().to_path_buf(),
            filter: Filter {
                hidden: self.tree.shows_hidden(),
                skip: self.config.quick_open_skip.clone(),
            },
        });
        self.ask_index();
    }

    /// Asks for files that fit what is typed now.
    pub(super) fn ask_index(&mut self) {
        let id = self.id();
        if let Some(Overlay::Picker(picker)) = &self.overlay {
            let query = picker.input.text().to_owned();
            self.picking = Some(id);
            self.jobs.push(Job::Pick { id, query });
        }
    }

    pub(super) fn picked(&mut self, id: u64, matches: Vec<Match>, total: usize, complete: bool) {
        // Only the newest question counts.
        if self.picking != Some(id) {
            return;
        }
        if let Some(Overlay::Picker(picker)) = &mut self.overlay {
            let chosen = picker.rows.get(picker.selected).map(|row| row.path.clone());
            let rows = matches.into_iter().map(|m| picker::Row {
                path: m.path,
                matched: m.matched,
            });
            picker.rows = rows.collect();
            // More files being found must not move the choice away.
            let kept = picker
                .rows
                .iter()
                .position(|r| Some(&r.path) == chosen.as_ref());
            picker.selected = if picker.selected == 0 {
                0
            } else {
                kept.unwrap_or(0)
            };
            let dots = if complete { "" } else { "…" };
            let files = if total == 1 { "file" } else { "files" };
            picker.note = format!("{total} {files}{dots}");
            self.dirty = true;
        }
    }

    pub(crate) fn pick(&mut self, at: usize) {
        if let Some(Overlay::Picker(picker)) = &self.overlay
            && let Some(row) = picker.rows.get(at)
        {
            let path = self.tree.root_path().join(&row.path);
            self.choose(Command::Open { path, line: None });
        }
    }

    pub(super) fn picker_closed(&mut self) {
        self.picking = None;
        self.jobs.push(Job::StopIndex);
    }
}
