//! Menus, questions, prompts and the quick open list while they are open.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use craft_core::DocId;
use craft_fs::save::Expect;
use craft_ui::{Dialog, Input, Menu, Picker};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::{App, Leaving, name};
use crate::command::{Clash, Command, FileOp, Prompt};
use crate::keymap::edit_field;

/// A question that pops up while someone is typing must not be answered by
/// that typing.
const GUARD: Duration = Duration::from_millis(500);

/// What is on top of the window. Every entry or button has its command.
#[derive(Debug)]
pub enum Overlay {
    Menu(Menu, Vec<Option<Command>>),
    Dialog(Question),
    Picker(Picker),
}

#[derive(Debug)]
pub struct Question {
    pub dialog: Dialog,
    pub commands: Vec<Command>,
    /// Runs on Esc and on a click beside the dialog.
    escape: Command,
    /// Keys are ignored until then.
    ready: Option<Instant>,
}

impl App {
    /// Shows a question, or keeps it for later when another one is open.
    /// The first button is the safe one and is selected. Esc means cancel
    /// or, where that is not offered, the safe button.
    pub(super) fn ask(
        &mut self,
        title: &str,
        body: Vec<String>,
        buttons: Vec<(&'static str, Command)>,
    ) {
        let cancels = |b: &&(&str, Command)| matches!(b.1, Command::Cancel);
        let escape = buttons.iter().find(cancels).or(buttons.first());
        let escape = escape.map_or(Command::Cancel, |b| b.1.clone());
        let (labels, commands) = buttons.into_iter().unzip();
        let question = Question {
            dialog: Dialog {
                title: title.to_owned(),
                body,
                buttons: labels,
                ..Dialog::default()
            },
            commands,
            escape,
            ready: Some(self.now + GUARD),
        };
        self.show_question(question);
    }

    /// Like `ask`, for a question the user has just caused: the first
    /// button is what they asked for, and Esc cancels.
    fn confirm(
        &mut self,
        title: &str,
        body: Vec<String>,
        buttons: Vec<(&'static str, Command)>,
        selected: usize,
    ) {
        let (labels, commands) = buttons.into_iter().unzip();
        self.show_question(Question {
            dialog: Dialog {
                title: title.to_owned(),
                body,
                buttons: labels,
                selected,
                ..Dialog::default()
            },
            commands,
            escape: Command::Cancel,
            ready: None,
        });
    }

    fn prompt(
        &mut self,
        title: &str,
        body: String,
        input: Input,
        button: &'static str,
        to: Prompt,
    ) {
        self.show_question(Question {
            dialog: Dialog {
                title: title.to_owned(),
                body: vec![body],
                input: Some(input),
                buttons: vec![button, "Cancel"],
                ..Dialog::default()
            },
            commands: vec![Command::Submit(to), Command::Cancel],
            escape: Command::Cancel,
            ready: None,
        });
    }

    fn show_question(&mut self, question: Question) {
        self.dirty = true;
        if self.overlay.is_some() {
            self.questions.push_back(question);
        } else {
            self.overlay = Some(Overlay::Dialog(question));
        }
    }

    /// Closes what is on top and shows what waited behind it.
    pub(super) fn close_overlay(&mut self) {
        if matches!(self.overlay.take(), Some(Overlay::Picker(_))) {
            self.picker_closed();
        }
        self.dirty = true;
    }

    /// Runs a choice, then lets waiting questions come up.
    pub(crate) fn choose(&mut self, command: Command) {
        // A prompt stays open until its answer is accepted.
        if !matches!(command, Command::Submit(_)) {
            self.close_overlay();
        }
        // In a dialog, cancel only means closing it.
        if matches!(command, Command::Cancel) {
            self.leaving = Leaving::No;
        } else {
            self.run(command);
        }
        if self.overlay.is_none() {
            if let Some(mut question) = self.questions.pop_front() {
                question.ready = question.ready.map(|_| self.now + GUARD);
                self.overlay = Some(Overlay::Dialog(question));
            } else {
                self.ask_about_conflict();
            }
        }
    }

    pub(super) fn overlay_key(&mut self, key: &KeyEvent) {
        self.dirty = true;
        let back = key.code == KeyCode::BackTab;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && self.field_clipboard(key) {
            return;
        }
        let chosen = match &mut self.overlay {
            None => return,
            Some(Overlay::Menu(menu, commands)) => match key.code {
                KeyCode::Down | KeyCode::Tab => return menu.step(true),
                KeyCode::Up | KeyCode::BackTab => return menu.step(false),
                KeyCode::Enter | KeyCode::Char(' ') => {
                    let chosen = menu.selected.and_then(|at| commands.get(at));
                    let Some(Some(command)) = chosen else { return };
                    command.clone()
                }
                KeyCode::Esc | KeyCode::Left => Command::Cancel,
                _ => return,
            },
            Some(Overlay::Dialog(question)) => {
                if question.ready.is_some_and(|ready| self.now < ready) {
                    return;
                }
                let dialog = &mut question.dialog;
                match key.code {
                    KeyCode::Esc => question.escape.clone(),
                    KeyCode::Enter => question.commands[dialog.selected].clone(),
                    KeyCode::Tab | KeyCode::BackTab => return dialog.step(!back),
                    _ => {
                        if let Some(input) = &mut dialog.input {
                            if edit_field(input, key) {
                                dialog.problem.clear();
                                // Enter means the answer again.
                                dialog.selected = 0;
                            }
                            return;
                        }
                        match key.code {
                            KeyCode::Right | KeyCode::Down => return dialog.step(true),
                            KeyCode::Left | KeyCode::Up => return dialog.step(false),
                            KeyCode::Char(' ') => question.commands[dialog.selected].clone(),
                            _ => return,
                        }
                    }
                }
            }
            Some(Overlay::Picker(picker)) => match key.code {
                KeyCode::Esc => Command::Cancel,
                KeyCode::Down | KeyCode::Tab => return picker.step(true),
                KeyCode::Up | KeyCode::BackTab => return picker.step(false),
                KeyCode::Char('p') if ctrl => return picker.step(true),
                KeyCode::Enter => {
                    let at = picker.selected;
                    return self.pick(at);
                }
                _ => {
                    if edit_field(&mut picker.input, key) {
                        self.ask_index();
                    }
                    return;
                }
            },
        };
        self.choose(chosen);
    }

    fn overlay_input(&mut self) -> Option<&mut Input> {
        match &mut self.overlay {
            Some(Overlay::Dialog(question)) => question.dialog.input.as_mut(),
            Some(Overlay::Picker(picker)) => Some(&mut picker.input),
            _ => None,
        }
    }

    /// Copy, cut and paste inside a text field.
    fn field_clipboard(&mut self, key: &KeyEvent) -> bool {
        let Some(input) = self.overlay_input() else {
            return false;
        };
        let chosen = input.selection().to_owned();
        match key.code {
            KeyCode::Char('v') => self.paste(),
            KeyCode::Char('c' | 'x') if chosen.is_empty() => {}
            KeyCode::Char('c') => self.copy(chosen),
            KeyCode::Char('x') => {
                input.insert("");
                self.copy(chosen);
            }
            _ => return false,
        }
        true
    }

    /// Pasted text goes to the text field, if there is one.
    pub(super) fn overlay_insert(&mut self, text: &str) {
        if let Some(input) = self.overlay_input() {
            input.insert(text);
            if matches!(self.overlay, Some(Overlay::Picker(_))) {
                self.ask_index();
            }
        }
    }

    // Prompts

    pub(super) fn ask_new_file(&mut self) {
        let folder = self.target_folder();
        let body = format!("In {}", self.show(&folder));
        self.prompt(
            "New file",
            body,
            Input::default(),
            "Create",
            Prompt::NewFile(folder),
        );
    }

    pub(super) fn ask_new_folder(&mut self) {
        let folder = self.target_folder();
        let body = format!("In {}", self.show(&folder));
        self.prompt(
            "New folder",
            body,
            Input::default(),
            "Create",
            Prompt::NewFolder(folder),
        );
    }

    pub(super) fn ask_rename(&mut self) {
        let Some(path) = self.subject_file() else {
            return;
        };
        let old = name(&path);
        // The extension usually stays, so only the rest is selected.
        let stem = match old.rfind('.') {
            Some(dot) if dot > 0 && !path.is_dir() => dot,
            _ => old.len(),
        };
        let body = format!("New name for “{old}”");
        self.prompt(
            "Rename",
            body,
            Input::select_first(old, stem),
            "Rename",
            Prompt::Rename(path),
        );
    }

    pub(super) fn ask_move(&mut self) {
        let Some(path) = self.subject_file() else {
            return;
        };
        let body = format!("Move “{}” to this folder or new path", name(&path));
        let folder = path.parent().map(|dir| {
            let mut shown = self.show(dir);
            shown.push('/');
            shown
        });
        self.prompt(
            "Move",
            body,
            Input::selected(folder.unwrap_or_default()),
            "Move",
            Prompt::Move(path),
        );
    }

    pub(super) fn ask_save_as(&mut self) {
        let Some(open) = self.active() else { return };
        let id = open.doc.id;
        let path = open.doc.path.as_deref();
        let input = Input::selected(path.map(|path| self.show(path)).unwrap_or_default());
        self.prompt(
            "Save as",
            format!("Path, relative to {}", name(self.tree.root_path())),
            input,
            "Save",
            Prompt::SaveAs(id),
        );
    }

    pub(super) fn ask_line(&mut self) {
        let Some(open) = self.active() else { return };
        let last = craft_core::position::last_line(&open.doc.text) + 1;
        self.prompt(
            "Go to line",
            format!("Line, from 1 to {last}"),
            Input::default(),
            "Go",
            Prompt::GoToLine,
        );
    }

    /// Uses the answer of a prompt, or says what is wrong with it.
    pub(super) fn submit(&mut self, prompt: Prompt) {
        let Some(input) = self.overlay_input() else {
            return;
        };
        let typed = input.text().to_owned();
        match self.answer(prompt, &typed) {
            Ok(()) => self.close_overlay(),
            Err(problem) => {
                if let Some(Overlay::Dialog(question)) = &mut self.overlay {
                    question.dialog.problem = problem;
                }
            }
        }
    }

    fn answer(&mut self, prompt: Prompt, typed: &str) -> Result<(), String> {
        let root = self.tree.root_path().to_path_buf();
        match prompt {
            Prompt::NewFile(folder) => {
                let path = self.free_path(&folder, typed)?;
                self.start(FileOp::CreateFile(path));
            }
            Prompt::NewFolder(folder) => {
                let path = self.free_path(&folder, typed)?;
                self.start(FileOp::CreateDir(path));
            }
            Prompt::Rename(from) => {
                if typed.contains('/') {
                    return Err("A name cannot contain “/”; use Move instead".to_owned());
                }
                let folder = from.parent().unwrap_or(&root);
                if typed.trim() == name(&from) {
                    return Ok(());
                }
                let to = self.free_path(folder, typed)?;
                self.start(FileOp::Move {
                    from,
                    to,
                    clash: Clash::Ask,
                });
            }
            Prompt::Move(from) => {
                let to = self.typed_path(&root, typed)?;
                let to = match from.file_name() {
                    Some(file) if typed.ends_with('/') || to.is_dir() => to.join(file),
                    _ => to,
                };
                if to != from {
                    self.start(FileOp::Move {
                        from,
                        to,
                        clash: Clash::Ask,
                    });
                }
            }
            Prompt::SaveAs(id) => {
                let path = self.typed_path(&root, typed)?;
                self.save_as(id, path)?;
            }
            Prompt::GoToLine => {
                let line = typed.trim().parse::<usize>();
                self.go_to_line(line.map_err(|_| "Type a number".to_owned())?);
            }
        }
        Ok(())
    }

    fn save_as(&mut self, id: DocId, path: PathBuf) -> Result<(), String> {
        if path.is_dir() {
            return Err(format!("“{}” is a folder", name(&path)));
        }
        if self.doc_at(&path).is_some_and(|other| other != id) {
            return Err(format!("“{}” is open in another tab", name(&path)));
        }
        if !path.parent().is_some_and(Path::is_dir) {
            return Err("There is no such folder".to_owned());
        }
        let own = self.doc(id).and_then(|open| open.doc.path.as_ref());
        if own == Some(&path) {
            self.save(id);
        } else {
            self.save_to(id, path, Expect::Missing);
        }
        Ok(())
    }

    // Confirmations

    pub(super) fn ask_trash(&mut self) {
        let Some(path) = self.subject_file() else {
            return;
        };
        let body = format!("Move “{}” to the trash?", name(&path));
        self.confirm(
            "Delete",
            vec![body],
            vec![
                ("Move to trash", Command::Files(FileOp::Trash(path))),
                ("Cancel", Command::Cancel),
            ],
            0,
        );
    }

    pub(super) fn ask_delete(&mut self) {
        let Some(path) = self.subject_file() else {
            return;
        };
        let what = if path.is_dir() && !path.is_symlink() {
            "Delete the folder “{}” and everything in it for good?"
        } else {
            "Delete “{}” for good?"
        };
        let body = vec![
            what.replace("{}", &name(&path)),
            "This cannot be undone.".to_owned(),
        ];
        // The button that destroys something is never the selected one.
        self.confirm(
            "Delete permanently",
            body,
            vec![
                ("Delete for good", Command::Files(FileOp::Delete(path))),
                ("Cancel", Command::Cancel),
            ],
            1,
        );
    }

    pub(super) fn ask_close(&mut self, id: DocId) {
        let title = self.doc(id).map(|open| open.doc.title());
        self.confirm(
            "Unsaved changes",
            vec![format!(
                "Save the changes to “{}”?",
                title.unwrap_or_default()
            )],
            vec![
                ("Save", Command::SaveAndClose(id)),
                ("Don't save", Command::DiscardAndClose(id)),
                ("Cancel", Command::Cancel),
            ],
            0,
        );
    }

    pub(super) fn ask_unsaved(&mut self, unsaved: &[DocId]) {
        let titles = unsaved.iter().filter_map(|id| self.doc(*id));
        let mut body: Vec<String> = titles
            .take(8)
            .map(|open| {
                let path = open.doc.path.as_deref().unwrap_or(Path::new(""));
                format!("  {}", self.show(path))
            })
            .collect();
        if unsaved.len() > body.len() {
            body.push(format!("  and {} more", unsaved.len() - body.len()));
        }
        body.insert(0, "These files have unsaved changes:".to_owned());
        self.confirm(
            "Quit",
            body,
            vec![
                ("Save all and quit", Command::SaveAllAndQuit),
                ("Quit without saving", Command::DiscardAndQuit),
                ("Cancel", Command::Cancel),
            ],
            0,
        );
    }

    pub(super) fn ask_stop_work(&mut self) {
        let what = self.working_on().unwrap_or_default();
        self.ask(
            "Still working",
            vec![what, "It is not finished yet.".to_owned()],
            vec![
                ("Keep working", Command::Cancel),
                ("Stop it and quit", Command::StopAndQuit),
            ],
        );
    }

    pub(super) fn ask_restore(&mut self) {
        let mut body = vec!["craft ended unexpectedly. These files have unsaved edits:".to_owned()];
        for old in self.recovered.iter().rev().take(6) {
            let path = old.meta.path.as_deref();
            let path = path.map_or_else(|| "untitled".to_owned(), |p| p.display().to_string());
            let age = old.written.elapsed().unwrap_or_default();
            body.push(format!("  {path} ({})", ago(age)));
        }
        let count = self.recovered.len();
        if count > 6 {
            body.push(format!("  and {} more", count - 6));
        }
        self.ask(
            "Unsaved edits found",
            body,
            vec![
                ("Restore", Command::Restore),
                ("Ask again next time", Command::Cancel),
                ("Throw away", Command::DiscardJournals),
            ],
        );
    }
}

fn ago(age: Duration) -> String {
    let minutes = age.as_secs() / 60;
    let (count, unit) = match minutes {
        0 => return "just now".to_owned(),
        1..60 => (minutes, "minute"),
        60..1440 => (minutes / 60, "hour"),
        _ => (minutes / 1440, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_are_readable() {
        assert_eq!(ago(Duration::from_secs(20)), "just now");
        assert_eq!(ago(Duration::from_secs(60)), "1 minute ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 hours ago");
        assert_eq!(ago(Duration::from_secs(90_000)), "1 day ago");
    }
}
