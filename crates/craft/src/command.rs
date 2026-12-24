//! Everything a user can ask for. Keys, mouse and menus all end up here.

use std::path::PathBuf;

use craft_core::{DocId, EditOp, Motion, Selection};

/// Which part of the window receives keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    Editor,
    Tree,
    Find,
}

/// What to do when a target name is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clash {
    Ask,
    /// The old one goes to the trash first.
    Replace,
    KeepBoth,
}

/// Work on files and folders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileOp {
    CreateFile(PathBuf),
    CreateDir(PathBuf),
    Move {
        from: PathBuf,
        to: PathBuf,
        clash: Clash,
    },
    Copy {
        from: PathBuf,
        to: PathBuf,
        clash: Clash,
    },
    Trash(PathBuf),
    Delete(PathBuf),
}

/// A question answered by typing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    /// In this folder.
    NewFile(PathBuf),
    NewFolder(PathBuf),
    Rename(PathBuf),
    Move(PathBuf),
    SaveAs(DocId),
    GoToLine,
}

/// Movement in the file tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeStep {
    Rows(isize),
    Pages(isize),
    First,
    Last,
    /// Opens a folder, or goes to its first entry.
    In,
    /// Closes a folder, or goes to its parent.
    Out,
}

#[derive(Clone, Debug)]
pub enum Command {
    // Documents
    Open {
        path: PathBuf,
        line: Option<usize>,
    },
    Save,
    SaveAs,
    /// Saves over whatever is on disk now; the user has agreed to it.
    Overwrite(DocId, Option<PathBuf>),
    SaveAsUtf8(DocId),
    Reload(DocId),
    KeepMine(DocId),
    CloseActive,
    Close(DocId),
    SaveAndClose(DocId),
    DiscardAndClose(DocId),
    Activate(DocId),
    Tab(usize),
    StepTab(isize),
    ScrollTabs(isize),

    // Editing
    Edit(EditOp),
    Undo,
    Redo,
    Move {
        motion: Motion,
        extend: bool,
    },
    Select(Selection),
    SelectAll,
    Scroll {
        rows: isize,
        cols: isize,
    },
    Copy,
    Cut,
    Paste,
    ToggleComment,
    ToggleWrap,

    // Searching
    Find,
    Replace,
    FindNext,
    FindPrevious,
    ReplaceOne,
    ReplaceAll,
    CloseFind,
    GoToLine,
    QuickOpen,

    // Files and folders
    NewFile,
    NewFolder,
    Rename,
    MoveTo,
    Duplicate,
    CutFile,
    CopyFile,
    PasteFile,
    Trash,
    DeleteForever,
    Files(FileOp),
    CopyPath,
    CopyRelativePath,
    OpenFolder,
    Reveal,
    ToggleHidden,

    // The tree
    Tree(TreeStep),
    /// Opens the selected file, or opens and closes the selected folder.
    TreeOpen,

    // The window
    ToggleSidebar,
    SidebarWidth(u16),
    StepSidebar(i32),
    Focus(Focus),
    SwitchFocus,
    Menu,

    // Dialogs
    Submit(Prompt),
    /// Closes the menu or dialog, or stops what is going on.
    Cancel,
    Restore,
    DiscardJournals,

    // Leaving
    Quit,
    SaveAllAndQuit,
    DiscardAndQuit,
    StopAndQuit,
}
