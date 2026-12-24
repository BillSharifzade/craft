//! Keyboard shortcuts.

use craft_core::{EditOp, Motion};
use craft_ui::Input;
use craft_ui::input::Move;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::command::{Command, Focus, TreeStep};

const NONE: KeyModifiers = KeyModifiers::NONE;
const CTRL: KeyModifiers = KeyModifiers::CONTROL;
const ALT: KeyModifiers = KeyModifiers::ALT;
const SHIFT: KeyModifiers = KeyModifiers::SHIFT;

/// Finds the command of a key press.
#[must_use]
pub fn command(key: &KeyEvent, focus: Focus) -> Option<Command> {
    let shift = key.modifiers.contains(SHIFT);
    // Shift is part of the letter already and is looked at separately.
    let held = key.modifiers.intersection(CTRL | ALT);
    let own = match focus {
        Focus::Editor => editor(key.code, held, shift),
        Focus::Tree => tree(key.code, held, shift),
        Focus::Find => None,
    };
    own.or_else(|| global(key.code, held, shift))
}

fn global(code: KeyCode, held: KeyModifiers, shift: bool) -> Option<Command> {
    use KeyCode::{Char, F};
    Some(match (code, held) {
        (Char(c), CTRL) => match c.to_ascii_lowercase() {
            'q' => Command::Quit,
            's' => Command::Save,
            'w' => Command::CloseActive,
            'b' => Command::ToggleSidebar,
            'e' => Command::SwitchFocus,
            'p' => Command::QuickOpen,
            'f' => Command::Find,
            'r' => Command::Replace,
            'g' => Command::GoToLine,
            'n' => Command::NewFile,
            _ => return None,
        },
        (Char(c), ALT) => match c.to_ascii_lowercase() {
            digit @ '1'..='9' => Command::Tab(digit as usize - '1' as usize),
            's' => Command::SaveAs,
            'z' => Command::ToggleWrap,
            'r' => Command::Reveal,
            'o' => Command::OpenFolder,
            'c' if shift || c == 'C' => Command::CopyRelativePath,
            'c' => Command::CopyPath,
            'm' => Command::Menu,
            _ => return None,
        },
        (F(12), NONE) => Command::SaveAs,
        (F(3), NONE) if shift => Command::FindPrevious,
        (F(3), NONE) => Command::FindNext,
        (F(7), NONE) => Command::NewFolder,
        (F(10), NONE) if shift => Command::Menu,
        (KeyCode::Menu, _) => Command::Menu,
        (KeyCode::PageUp, CTRL) => Command::StepTab(-1),
        (KeyCode::PageDown, CTRL) => Command::StepTab(1),
        (KeyCode::Esc, NONE) => Command::Cancel,
        _ => return None,
    })
}

fn editor(code: KeyCode, held: KeyModifiers, shift: bool) -> Option<Command> {
    use KeyCode::{Backspace, Char, Delete, Down, End, Enter, Home, Left, Right, Up};
    let motion = match (code, held) {
        (Left, NONE) => Some(Motion::Left),
        (Right, NONE) => Some(Motion::Right),
        (Left, CTRL) => Some(Motion::WordLeft),
        (Right, CTRL) => Some(Motion::WordRight),
        (Up, NONE) => Some(Motion::Up),
        (Down, NONE) => Some(Motion::Down),
        (KeyCode::PageUp, NONE) => Some(Motion::PageUp),
        (KeyCode::PageDown, NONE) => Some(Motion::PageDown),
        (Home, NONE) => Some(Motion::LineStart),
        (End, NONE) => Some(Motion::LineEnd),
        (Home, CTRL) => Some(Motion::TextStart),
        (End, CTRL) => Some(Motion::TextEnd),
        _ => None,
    };
    if let Some(motion) = motion {
        return Some(Command::Move {
            motion,
            extend: shift,
        });
    }
    let edit = match (code, held) {
        (Char(c), NONE) => EditOp::Insert(c.to_string()),
        (Enter, NONE) => EditOp::Newline,
        (Backspace, NONE) => EditOp::DeleteLeft,
        // Many terminals send Ctrl+Backspace as Ctrl+H.
        (Backspace, CTRL | ALT) | (Char('h'), CTRL) => EditOp::DeleteWordLeft,
        (Delete, NONE) => EditOp::DeleteRight,
        (Delete, CTRL) => EditOp::DeleteWordRight,
        (KeyCode::Tab, NONE) => EditOp::Indent,
        (KeyCode::BackTab, NONE) => EditOp::Unindent,
        (Up, CTRL) => return Some(Command::Scroll { rows: -1, cols: 0 }),
        (Down, CTRL) => return Some(Command::Scroll { rows: 1, cols: 0 }),
        (Char(c), CTRL) => {
            return Some(match c.to_ascii_lowercase() {
                'z' if shift || c == 'Z' => Command::Redo,
                'z' => Command::Undo,
                'y' => Command::Redo,
                'a' => Command::SelectAll,
                'c' => Command::Copy,
                'x' => Command::Cut,
                'v' => Command::Paste,
                // What terminals make of Ctrl+/.
                '/' | '_' | '7' => Command::ToggleComment,
                _ => return None,
            });
        }
        _ => return None,
    };
    Some(Command::Edit(edit))
}

fn tree(code: KeyCode, held: KeyModifiers, shift: bool) -> Option<Command> {
    use KeyCode::{Char, Delete, Down, End, Enter, F, Home, Left, Right, Up};
    Some(match (code, held) {
        (Left, NONE) if shift => Command::StepSidebar(-1),
        (Right, NONE) if shift => Command::StepSidebar(1),
        (Up, NONE) => Command::Tree(TreeStep::Rows(-1)),
        (Down, NONE) => Command::Tree(TreeStep::Rows(1)),
        (KeyCode::PageUp, NONE) => Command::Tree(TreeStep::Pages(-1)),
        (KeyCode::PageDown, NONE) => Command::Tree(TreeStep::Pages(1)),
        (Home, NONE) => Command::Tree(TreeStep::First),
        (End, NONE) => Command::Tree(TreeStep::Last),
        (Right, NONE) => Command::Tree(TreeStep::In),
        (Left, NONE) => Command::Tree(TreeStep::Out),
        (Enter, NONE) => Command::TreeOpen,
        (F(2), NONE) => Command::Rename,
        (F(6), NONE) => Command::MoveTo,
        (Delete, NONE) if shift => Command::DeleteForever,
        (Delete, NONE) => Command::Trash,
        (Char('.'), NONE) => Command::ToggleHidden,
        (Char(c), CTRL) => match c.to_ascii_lowercase() {
            'c' => Command::CopyFile,
            'x' => Command::CutFile,
            'v' => Command::PasteFile,
            'd' => Command::Duplicate,
            _ => return None,
        },
        _ => return None,
    })
}

/// Applies a key to a text field. Returns `false` when it means nothing
/// there.
pub fn edit_field(input: &mut Input, key: &KeyEvent) -> bool {
    let shift = key.modifiers.contains(SHIFT);
    let held = key.modifiers.intersection(CTRL | ALT);
    match (key.code, held) {
        (KeyCode::Char(c), NONE) => input.insert(c.encode_utf8(&mut [0; 4])),
        (KeyCode::Char('a'), CTRL) => input.select_all(),
        (KeyCode::Backspace, NONE) => input.delete(Move::Left),
        (KeyCode::Backspace, _) | (KeyCode::Char('h'), CTRL) => input.delete(Move::WordLeft),
        (KeyCode::Delete, NONE) => input.delete(Move::Right),
        (KeyCode::Delete, _) => input.delete(Move::WordRight),
        (KeyCode::Left, NONE) => input.move_by(Move::Left, shift),
        (KeyCode::Right, NONE) => input.move_by(Move::Right, shift),
        (KeyCode::Left, _) => input.move_by(Move::WordLeft, shift),
        (KeyCode::Right, _) => input.move_by(Move::WordRight, shift),
        (KeyCode::Home, _) => input.move_by(Move::Start, shift),
        (KeyCode::End, _) => input.move_by(Move::End, shift),
        _ => return false,
    }
    true
}
