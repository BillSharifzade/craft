//! The program from the user's point of view, by keyboard and by mouse.

mod support;

use std::fs;
use std::time::Duration;

use craft::command::Focus;
use craft::config::{Config, Side, ThemeName};
use craft::workers::Signal;
use crossterm::event::MouseButton;
use insta::assert_snapshot;
use support::{Craft, Outcome};

const RUST: &str = "use std::io;\n\nfn main() {\n    let total = add(1, 2);\n    println!(\"{total}\");\n}\n\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n";

fn sample(file: &str) -> Result<Craft, Box<dyn std::error::Error>> {
    Craft::new(
        &[
            ("src/main.rs", RUST),
            ("src/deep/inner.txt", "inner\n"),
            ("notes.txt", "first line\nsecond line\nthird line\n"),
            ("README.md", "# Demo\n"),
            (".hidden", ""),
        ],
        file,
    )
}

// How it looks

#[test]
fn shows_the_folder_at_the_start() -> Outcome {
    assert_snapshot!(sample("")?.screen());
    Ok(())
}

#[test]
fn shows_a_file_beside_its_tree() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    assert_snapshot!(craft.screen());
    craft.keys("ctrl+b");
    assert_snapshot!("without_sidebar", craft.screen());
    Ok(())
}

#[test]
fn shows_menus_and_dialogs() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    craft.right_click((5, 4));
    assert_snapshot!("editor_menu", craft.screen());
    craft.keys("esc");
    craft.resize(80, 24);
    craft.right_click(craft.at("notes.txt"));
    assert_snapshot!("tree_menu", craft.screen());
    craft.keys("esc f2");
    assert_snapshot!("rename_prompt", craft.screen());
    craft.keys("esc delete");
    assert_snapshot!("trash_question", craft.screen());
    craft.keys("esc ctrl+p").typed("in");
    assert_snapshot!("quick_open", craft.screen());
    craft.keys("esc ctrl+e ctrl+r").typed("add").keys("enter");
    assert_snapshot!("replace_bar", craft.screen());
    Ok(())
}

#[test]
fn the_sidebar_can_be_on_the_left_and_the_theme_light() -> Outcome {
    let config = Config {
        sidebar: Side::Left,
        theme: ThemeName::Light,
        ..Config::default()
    };
    let craft = Craft::with(&[("a.txt", "text\n")], "a.txt", config)?;
    assert_snapshot!(craft.screen());
    Ok(())
}

#[test]
fn no_size_is_too_small() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    for overlay in ["", "ctrl+f", "ctrl+r", "ctrl+p", "ctrl+g", "alt+m", "alt+s"] {
        if !overlay.is_empty() {
            craft.keys(overlay);
        }
        for width in (0..12).chain([15, 20, 27, 40, 61]) {
            for height in (0..8).chain([12]) {
                craft.resize_only(width, height);
                // Clicking must be safe everywhere, whatever is drawn.
                if overlay.is_empty() {
                    craft.press(MouseButton::Left, (width / 2, height / 2));
                    craft.press(MouseButton::Left, (width.saturating_sub(1), 0));
                }
            }
        }
        craft.resize(80, 20);
        craft.keys("esc esc");
    }
    Ok(())
}

// The mouse

#[test]
fn clicks_open_files_and_fold_folders() -> Outcome {
    let mut craft = sample("")?;
    craft.click(craft.at("src"));
    assert!(craft.screen().contains("main.rs"));
    craft.click(craft.at("main.rs"));
    assert_eq!(craft.titles(), ["main.rs"]);
    assert_eq!(craft.app.focus, Focus::Editor);
    craft.click(craft.at("▾ src"));
    assert!(!craft.screen().contains("▸ deep"));
    craft.click(craft.at("notes.txt"));
    assert_eq!(craft.titles(), ["main.rs", "notes.txt"]);
    // The same file is not opened twice.
    let (x, y) = craft.at("│   notes.txt");
    craft.click((x + 4, y));
    assert_eq!(craft.titles().len(), 2);
    Ok(())
}

#[test]
fn clicks_place_the_cursor_and_drags_select() -> Outcome {
    let mut craft = sample("notes.txt")?;
    let (x, y) = craft.at("second line");
    craft.click((x + 7, y));
    craft.typed("X");
    assert_eq!(craft.text(), "first line\nsecond Xline\nthird line\n");
    craft.drag(&[(x + 2, y - 1), (x + 5, y), (x + 5, y + 1)]);
    craft.release();
    assert_eq!(craft.selected(), "rst line\nsecond Xline\nthird");
    // Released: moving on changes nothing.
    craft.click((x, y));
    assert_eq!(craft.selected(), "");

    craft.wait(Duration::from_secs(1));
    craft.press(MouseButton::Left, (x + 1, y));
    craft.press(MouseButton::Left, (x + 1, y));
    assert_eq!(craft.selected(), "second");
    craft.press(MouseButton::Left, (x + 1, y));
    assert_eq!(craft.selected(), "second Xline\n");
    // Beyond the end of a line and of the text.
    craft.click((x + 40, y));
    assert_eq!(craft.app.active().map(|o| o.doc.selection.head), Some(23));
    craft.click((x + 40, y + 9));
    let end = craft.text().len();
    assert_eq!(craft.app.active().map(|o| o.doc.selection.head), Some(end));
    Ok(())
}

#[test]
fn dragging_words_selects_whole_words() -> Outcome {
    let mut craft = sample("notes.txt")?;
    let (x, y) = craft.at("second line");
    craft.wait(Duration::from_secs(1));
    craft.press(MouseButton::Left, (x + 8, y));
    // The second click is held and dragged back and forth.
    let hold = |craft: &mut Craft, to| {
        craft.wait(Duration::ZERO);
        craft.drag_on(&[(x + 8, y), to]);
    };
    hold(&mut craft, (x + 2, y));
    assert_eq!(craft.selected(), "second line");
    craft.release();
    Ok(())
}

#[test]
fn a_selection_can_be_dragged_past_the_edge() -> Outcome {
    let lines: String = (1..=200).map(|n| format!("line {n}\n")).collect();
    let mut craft = Craft::new(&[("long.txt", &lines)], "long.txt")?;
    let (x, y) = craft.at("line 3");
    craft.drag(&[(x, y), (x, 25)]);
    // Holding still beyond the edge goes on scrolling.
    for _ in 0..30 {
        craft.tick(Duration::from_millis(50));
    }
    let selected = craft.selected().lines().count();
    assert!(selected > 60, "only {selected} lines");
    craft.release();
    assert_eq!(craft.app.deadline(), None, "nothing may be left ticking");
    Ok(())
}

#[test]
fn tabs_switch_close_and_ask() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.click(craft.at("README.md"));
    assert_eq!(craft.titles(), ["notes.txt", "README.md"]);
    craft.click((3, 0));
    let active = |craft: &Craft| craft.app.active().map(|open| open.doc.title());
    assert_eq!(active(&craft).as_deref(), Some("notes.txt"));
    // Middle click closes; so does the cross.
    let (x, _) = craft.at("README.md ×");
    craft.press(MouseButton::Middle, (x, 0));
    assert_eq!(craft.titles(), ["notes.txt"]);
    craft.click((5, 3));
    craft.typed("!");
    let (x, _) = craft.at("● ×");
    craft.click((x + 2, 0));
    assert!(craft.screen().contains("Save the changes to “notes.txt”?"));
    craft.click(craft.at("Cancel"));
    assert_eq!(craft.titles(), ["notes.txt"]);
    craft.click((x + 2, 0));
    craft.click(craft.at("Don't save"));
    assert!(craft.titles().is_empty());
    assert_eq!(
        craft.read("notes.txt"),
        "first line\nsecond line\nthird line\n"
    );
    Ok(())
}

#[test]
fn borders_and_scrollbars_can_be_dragged() -> Outcome {
    let lines: String = (1..=500).map(|n| format!("line {n}\n")).collect();
    let many: Vec<(String, &str)> = (0..100).map(|n| (format!("f{n:03}"), "")).collect();
    let mut files: Vec<(&str, &str)> = many.iter().map(|(n, t)| (n.as_str(), *t)).collect();
    files.push(("a.txt", &lines));
    let mut craft = Craft::new(&files, "a.txt")?;
    assert_eq!(craft.at("│ project").0, 50);
    craft.drag(&[(50, 5), (40, 5), (35, 5)]);
    craft.release();
    assert_eq!(craft.at("│ project").0, 35);
    // The bar of the editor is just left of the border.
    craft.drag(&[(34, 1), (34, 30)]);
    craft.release();
    assert!(craft.screen().contains("line 500"));
    craft.drag(&[(34, 18), (34, 0)]);
    craft.release();
    assert!(craft.screen().contains("line 1\n") || craft.screen().contains("line 1 "));
    craft.drag(&[(79, 1), (79, 40)]);
    craft.release();
    assert!(craft.screen().contains("f099"));
    // The wheel scrolls what is under the mouse.
    craft.wheel((60, 5), false);
    assert!(!craft.screen().contains("f099"));
    craft.wheel((10, 5), true);
    assert!(!craft.screen().contains("line 3 "));
    assert_eq!(craft.app.active().map(|o| o.doc.selection.head), Some(0));
    Ok(())
}

#[test]
fn every_menu_entry_can_be_clicked() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.resize(80, 26);
    craft.keys("ctrl+a");
    craft.right_click((8, 2));
    craft.click(craft.at("Copy  "));
    craft.keys("ctrl+end");
    craft.right_click((8, 4));
    craft.click(craft.at("Paste"));
    assert_eq!(craft.text().matches("second").count(), 2);
    // A click beside the menu only closes it.
    craft.right_click((8, 4));
    craft.click((40, 1));
    assert!(!craft.screen().contains("Select all"));
    // The tree has its menu below the files as well.
    craft.right_click((60, 15));
    craft.click(craft.at("Show hidden files"));
    assert!(craft.screen().contains(".hidden"));
    Ok(())
}

#[test]
fn the_status_line_and_find_bar_react_to_clicks() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.click(craft.at("Ln 1, Col 1"));
    craft.typed("3").keys("enter");
    assert!(craft.screen().contains("Ln 3, Col 1"));
    craft.keys("ctrl+f").typed("line");
    // The search starts at the cursor.
    assert!(craft.screen().contains("3 of 3"));
    craft.click(craft.at("›"));
    assert!(craft.screen().contains("1 of 3"));
    craft.click(craft.at("‹"));
    assert!(craft.screen().contains("3 of 3"));
    let (x, y) = craft.at("›");
    craft.click((x + 4, y));
    assert!(!craft.screen().contains("of 3"));
    Ok(())
}

// Editing and saving

#[test]
fn edits_undo_and_save() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    craft.keys("down down end enter").typed("let x = 1;");
    assert!(craft.text().contains("fn main() {\n    let x = 1;\n"));
    assert!(craft.screen().contains("main.rs ●"));
    assert_eq!(craft.read("src/main.rs"), RUST);
    craft.keys("ctrl+s");
    assert_eq!(craft.message(), "Saved src/main.rs");
    assert!(craft.read("src/main.rs").contains("let x = 1;"));
    assert!(!craft.screen().contains('●'));
    for _ in 0..5 {
        craft.keys("ctrl+z");
    }
    assert_eq!(craft.text(), RUST);
    assert!(
        craft.screen().contains('●'),
        "undone is not what is on disk"
    );
    craft.keys("ctrl+y ctrl+y ctrl+y ctrl+y ctrl+y");
    assert!(!craft.screen().contains('●'), "back at what is on disk");
    Ok(())
}

#[test]
fn a_file_keeps_its_line_endings_and_bom() -> Outcome {
    let mut craft = Craft::new(&[("dos.txt", "\u{feff}one\r\ntwo\r\n")], "dos.txt")?;
    assert!(craft.screen().contains("UTF-8 BOM  CRLF"));
    craft.keys("end enter").typed("x").keys("ctrl+s");
    assert_eq!(craft.read("dos.txt"), "\u{feff}one\r\nx\r\ntwo\r\n");
    Ok(())
}

#[test]
fn cut_copy_and_paste_keep_their_order() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.keys("shift+end ctrl+x");
    assert_eq!(craft.text(), "\nsecond line\nthird line\n");
    // Typed at once: the paste has to answer before the letters count.
    craft.burst("ctrl+v a b enter ctrl+v c");
    craft.settle();
    assert_eq!(
        craft.text(),
        "first lineab\nfirst linec\nsecond line\nthird line\n"
    );
    craft.pasted("from\nterminal");
    assert!(craft.text().contains("first linecfrom\nterminal\n"));
    Ok(())
}

#[test]
fn comments_indents_and_wraps() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    craft.keys("ctrl+a ctrl+/");
    assert!(craft.text().starts_with("// use std::io;\n"));
    craft.keys("ctrl+a ctrl+7");
    assert_eq!(craft.text(), RUST);
    craft.keys("ctrl+home shift+down tab");
    assert!(craft.text().starts_with("    use std::io;\n"));
    craft.keys("shift+tab");
    assert_eq!(craft.text(), RUST);
    craft.resize(50, 20);
    let rows = |c: &Craft| c.screen().lines().filter(|l| l.contains("i32")).count();
    let before = rows(&craft);
    craft.keys("alt+z");
    assert!(rows(&craft) > before, "{}", craft.screen());
    Ok(())
}

#[test]
fn a_new_name_starts_a_new_file() -> Outcome {
    let mut craft = sample("fresh.py")?;
    assert!(craft.screen().contains("Python"));
    assert_eq!(
        craft.read("fresh.py"),
        "<No such file or directory (os error 2)>"
    );
    craft.typed("x = 1").keys("ctrl+s");
    assert_eq!(craft.read("fresh.py"), "x = 1");
    craft.wait_for("  fresh.py");
    Ok(())
}

#[test]
fn save_as_asks_before_replacing() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.keys("alt+s ctrl+a").typed("README.md").keys("enter");
    assert!(craft.screen().contains("“README.md” already exists"));
    craft.wait(Duration::from_secs(1));
    craft.keys("enter");
    assert_eq!(craft.read("README.md"), "# Demo\n", "enter means cancel");
    craft.keys("alt+s ctrl+a").typed("copy.md").keys("enter");
    assert_eq!(craft.read("copy.md"), craft.read("notes.txt"));
    assert_eq!(craft.titles(), ["copy.md"]);
    assert!(craft.screen().contains("Markdown"));
    craft.keys("alt+s ctrl+a").typed("no/such/x").keys("enter");
    assert!(craft.screen().contains("There is no such folder"));
    Ok(())
}

#[test]
fn binary_files_are_not_opened() -> Outcome {
    let mut craft = sample("notes.txt")?;
    fs::write(craft.root.join("a.bin"), b"ELF\0\x01\x02")?;
    craft.wait_for("  a.bin");
    craft.click(craft.at("  a.bin"));
    assert_eq!(craft.message(), "a.bin: binary file, not opened as text");
    assert_eq!(craft.titles(), ["notes.txt"]);
    Ok(())
}

#[test]
fn what_an_encoding_lacks_is_asked_about() -> Outcome {
    let mut craft = sample("")?;
    fs::write(craft.root.join("old.txt"), b"caf\xe9\n")?;
    craft.wait_for("old.txt");
    craft.click(craft.at("old.txt"));
    assert_eq!(craft.text(), "café\n");
    craft.keys("end").typed("ş").keys("ctrl+s");
    assert!(craft.screen().contains("which has no “ş”"));
    assert_eq!(fs::read(craft.root.join("old.txt"))?, b"caf\xe9\n");
    craft.wait(Duration::from_secs(1));
    craft.keys("tab enter");
    assert_eq!(craft.read("old.txt"), "caféş\n");
    Ok(())
}

// Other programs

#[test]
fn a_changed_file_is_reloaded_when_there_are_no_edits() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.keys("down down");
    fs::write(
        craft.root.join("notes.txt"),
        "zero\nfirst line\nsecond line\nthird line\n",
    )?;
    craft.wait_for("zero");
    // The cursor stays with its line.
    assert!(craft.screen().contains("Ln 4, Col 1"));
    assert!(!craft.screen().contains('●'));
    craft.keys("ctrl+z");
    assert!(craft.text().starts_with("first line"));
    Ok(())
}

#[test]
fn a_changed_file_with_edits_is_a_question() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.typed("mine ");
    fs::write(craft.root.join("notes.txt"), "theirs\n")?;
    craft.wait_for("you have unsaved edits");
    // Keys that were meant for the text do not answer it.
    craft.burst("enter space");
    assert!(craft.screen().contains("you have unsaved edits"));
    craft.wait(Duration::from_secs(1));
    craft.keys("enter");
    assert!(craft.text().starts_with("mine first"));
    assert_eq!(craft.read("notes.txt"), "theirs\n");
    craft.keys("ctrl+s");
    assert!(craft.read("notes.txt").starts_with("mine first"));

    craft.typed("more ");
    fs::write(craft.root.join("notes.txt"), "theirs again\n")?;
    craft.wait_for("you have unsaved edits");
    craft.click(craft.at("Reload the file"));
    assert_eq!(craft.text(), "theirs again\n");
    assert!(!craft.screen().contains('●'));
    craft.keys("ctrl+z");
    assert!(craft.text().starts_with("mine more first"));
    Ok(())
}

#[test]
fn a_deleted_file_keeps_its_text() -> Outcome {
    let mut craft = sample("notes.txt")?;
    fs::remove_file(craft.root.join("notes.txt"))?;
    craft.wait_for("its text is kept here");
    assert!(craft.screen().contains('●'));
    craft.keys("ctrl+s");
    assert_eq!(
        craft.read("notes.txt"),
        "first line\nsecond line\nthird line\n"
    );
    // Deleted and written again, as some programs save.
    fs::remove_file(craft.root.join("notes.txt"))?;
    craft.wait_for("its text is kept here");
    fs::write(craft.root.join("notes.txt"), "again\n")?;
    craft.wait_until("the new text", |craft| craft.text() == "again\n");
    assert!(!craft.screen().contains('●'));
    Ok(())
}

#[test]
fn the_tree_follows_the_disk() -> Outcome {
    let mut craft = sample("")?;
    craft.keys("right");
    fs::write(craft.root.join("src/new.txt"), "")?;
    craft.wait_for("new.txt");
    fs::rename(craft.root.join("src/new.txt"), craft.root.join("moved.txt"))?;
    craft.wait_for("moved.txt");
    assert!(!craft.screen().contains("new.txt"));
    fs::remove_dir_all(craft.root.join("src"))?;
    craft.wait_until("src to be gone", |craft| !craft.screen().contains("src"));
    Ok(())
}

// Files and folders

#[test]
fn creates_renames_and_moves() -> Outcome {
    let mut craft = sample("")?;
    craft
        .keys("end ctrl+n")
        .typed("made/by/hand.txt")
        .keys("enter");
    assert_eq!(craft.titles(), ["hand.txt"]);
    craft.typed("text").keys("ctrl+s ctrl+e f2");
    // Only the name without its extension is selected.
    craft.typed("foot").keys("enter");
    assert_eq!(craft.read("made/by/foot.txt"), "text");
    assert_eq!(craft.titles(), ["foot.txt"], "the open file follows");
    craft.keys("f2").typed("a/b").keys("enter");
    assert!(craft.screen().contains("A name cannot contain"));
    craft.keys("esc f6 ctrl+a").typed("src").keys("enter");
    assert_eq!(craft.read("src/foot.txt"), "text");
    craft.keys("ctrl+e").typed("more ").keys("ctrl+s");
    assert_eq!(craft.read("src/foot.txt"), "textmore ");
    craft.keys("ctrl+e f7").typed("folder").keys("enter");
    assert!(craft.root.join("src/folder").is_dir());
    Ok(())
}

#[test]
fn copies_and_moves_through_the_clipboard() -> Outcome {
    let mut craft = sample("")?;
    craft.click(craft.at("notes.txt"));
    craft.keys("ctrl+e ctrl+d");
    assert!(craft.root.join("notes copy.txt").is_file());
    craft.keys("home down down ctrl+c home ctrl+v");
    assert!(
        craft.root.join("src/notes.txt").is_file(),
        "{}",
        craft.screen()
    );
    // The name is taken now, and nothing is replaced without asking.
    fs::write(craft.root.join("src/notes.txt"), "other")?;
    craft.keys("home ctrl+v");
    assert!(craft.screen().contains("“notes.txt” already exists there."));
    craft.click(craft.at("Keep both"));
    assert_eq!(craft.read("src/notes.txt"), "other");
    assert!(craft.root.join("src/notes copy.txt").is_file());
    // Cutting moves, and an open file goes along.
    let id = craft.app.tree.find(&craft.root.join("README.md"));
    craft.app.tree.select(id);
    craft.keys("ctrl+x home ctrl+v");
    assert!(!craft.root.join("README.md").exists());
    assert_eq!(craft.read("src/README.md"), "# Demo\n");
    Ok(())
}

#[test]
fn deleting_for_good_needs_a_deliberate_answer() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.keys("ctrl+e shift+delete");
    assert!(craft.screen().contains("This cannot be undone."));
    craft.keys("enter");
    assert!(craft.root.join("notes.txt").exists(), "enter means cancel");
    craft.keys("shift+delete");
    craft.click(craft.at("Delete for good"));
    assert!(!craft.root.join("notes.txt").exists());
    assert!(craft.titles().is_empty(), "nothing in it was unsaved");
    Ok(())
}

#[test]
fn names_cannot_command_the_terminal() -> Outcome {
    let mut craft = sample("")?;
    let name = "evil\x1b]0;x\x07\n.txt";
    fs::write(craft.root.join(name), "\x1b[2J\x07 text\u{202e}\n")?;
    craft.wait_for("evil␛]0;x␇␊.txt");
    craft.click(craft.at("evil␛"));
    assert!(craft.screen().contains("␛[2J␇ text\u{FFFD}"));
    assert!(!craft.screen().contains('\x1b') && !craft.screen().contains('\x07'));
    Ok(())
}

// Finding things

#[test]
fn finds_and_replaces() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    craft.keys("ctrl+f").typed("add");
    assert!(craft.screen().contains("1 of 2"));
    assert_eq!(craft.selected(), "add");
    craft.keys("enter");
    assert!(craft.screen().contains("2 of 2"));
    craft.typed("x");
    assert!(craft.screen().contains("No results"));
    craft.keys("esc ctrl+home ctrl+r ctrl+a").typed("i32");
    craft.keys("tab").typed("u8").keys("enter");
    assert_eq!(craft.text().matches("u8").count(), 1);
    craft.click(craft.at(" All "));
    assert_eq!(craft.text().matches("u8").count(), 3);
    assert_eq!(craft.message(), "Replaced 2 results");
    craft.keys("esc ctrl+z");
    assert_eq!(craft.text().matches("u8").count(), 1);
    craft.keys("ctrl+home f3");
    assert_eq!(craft.selected(), "i32");
    Ok(())
}

#[test]
fn opens_files_by_name() -> Outcome {
    let mut craft = sample("")?;
    craft.keys("ctrl+p").typed("inn").keys("enter");
    assert_eq!(craft.titles(), ["inner.txt"]);
    craft.keys("ctrl+p").typed("s");
    craft.click(craft.at("src/main.rs"));
    assert_eq!(craft.titles(), ["inner.txt", "main.rs"]);
    craft.keys("alt+r");
    assert!(craft.screen().contains("▾ src"));
    craft.keys("alt+1");
    assert!(craft.screen().contains("src/deep/inner.txt"));
    craft.keys("ctrl+pagedown ctrl+pagedown ctrl+pageup");
    assert!(craft.screen().contains(" src/main.rs"));
    Ok(())
}

#[test]
fn copies_paths() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    craft.keys("alt+shift+c ctrl+end ctrl+v");
    assert!(craft.text().ends_with("src/main.rs"));
    craft.keys("alt+c ctrl+v");
    let full = craft.root.join("src/main.rs");
    assert!(craft.text().ends_with(&*full.to_string_lossy()));
    Ok(())
}

// Colours

#[test]
fn colours_follow_the_text() -> Outcome {
    let mut craft = sample("src/main.rs")?;
    let spans = |craft: &Craft| craft.app.active().map_or(0, |open| open.spans.len());
    let before = spans(&craft);
    assert!(before > 10);
    craft.keys("ctrl+a ctrl+x");
    assert_eq!(spans(&craft), 0);
    craft.keys("ctrl+v");
    assert_eq!(spans(&craft), before);
    Ok(())
}

#[test]
fn large_files_and_long_lines_say_they_are_plain() -> Outcome {
    let large = "let x = 1;\n".repeat(200_000);
    let long = format!("let s = \"{}\";\n", "a".repeat(30_000));
    let mut craft = Craft::new(&[("large.rs", &large), ("long.rs", &long)], "large.rs")?;
    assert!(craft.app.active().is_some_and(|open| open.spans.is_empty()));
    craft.resize(140, 20);
    assert!(craft.screen().contains("highlighting off: over 2 MB"));
    craft.click(craft.at("  long.rs"));
    assert!(craft.screen().contains("highlighting off: very long lines"));
    // Small enough again: the colours come back and are right.
    craft.keys("alt+1 ctrl+a ctrl+x").typed("let y = 2;");
    assert!(!craft.screen().contains("highlighting off"));
    assert!(craft.app.active().is_some_and(|open| open.spans.len() >= 3));
    Ok(())
}

// Leaving, and coming back after a crash

#[test]
fn leaving_asks_about_unsaved_edits() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.typed("x").keys("ctrl+q");
    assert!(craft.screen().contains("These files have unsaved changes:"));
    craft.keys("esc");
    assert_eq!(craft.app.exit, None);
    craft.keys("ctrl+q enter");
    assert_eq!(craft.app.exit, Some(0));
    assert!(craft.read("notes.txt").starts_with("xfirst"));

    let mut craft = sample("notes.txt")?;
    craft.typed("x").keys("ctrl+q");
    craft.click(craft.at("Quit without saving"));
    assert_eq!(craft.app.exit, Some(0));
    assert!(craft.read("notes.txt").starts_with("first"));
    Ok(())
}

#[test]
fn leaving_stops_when_saving_fails() -> Outcome {
    let mut craft = sample("notes.txt")?;
    craft.typed("x");
    fs::remove_file(craft.root.join("notes.txt"))?;
    fs::create_dir(craft.root.join("notes.txt"))?;
    craft.keys("ctrl+q");
    craft.settle();
    if craft.screen().contains("Save all and quit") {
        craft.click(craft.at("Save all and quit"));
    }
    assert_eq!(craft.app.exit, None);
    assert!(craft.text().starts_with("xfirst"));
    Ok(())
}

#[test]
fn unsaved_edits_survive_the_end_of_the_process() -> Outcome {
    let mut craft = sample("notes.txt")?;
    let root = craft.root.clone();
    let state = root.with_file_name("state");
    craft.typed("saved by the journal ").keys("down home");
    craft.typed("typed last ");
    craft.signal(Signal::End(15));
    assert_eq!(craft.app.exit, Some(143));
    let _dirs = craft.finish();
    assert!(fs::read_to_string(root.join("notes.txt"))?.starts_with("first"));

    let mut again = Craft::start(&root, "", &state, Config::default());
    assert!(again.screen().contains("Unsaved edits found"));
    again.wait(Duration::from_secs(1));
    // Not now: they are offered again.
    again.keys("esc");
    again.finish();
    let mut again = Craft::start(&root, "", &state, Config::default());
    again.wait(Duration::from_secs(1));
    again.keys("enter");
    assert!(again.text().starts_with("saved by the journal first line"));
    assert!(again.text().contains("typed last second line"));
    assert!(again.screen().contains('●'));
    again.keys("ctrl+s");
    assert!(again.screen().contains("Saved notes.txt"));
    again.finish();
    assert_eq!(fs::read_dir(&state)?.count(), 0);
    Ok(())
}

#[test]
fn edits_reach_the_journal_in_time() -> Outcome {
    let mut craft = sample("notes.txt")?;
    let state = craft.root.with_file_name("state");
    let start = std::time::Instant::now();
    craft.burst("a b c");
    let due = craft.app.deadline().ok_or("nothing is due")?;
    assert!(due.saturating_duration_since(start) < Duration::from_millis(1500));
    craft.settle();
    assert_eq!(fs::read_dir(&state)?.count(), 1);
    // Undone completely: there is nothing left to protect.
    craft.keys("ctrl+z");
    assert_eq!(craft.text(), "first line\nsecond line\nthird line\n");
    craft.wait_until("an empty journal", |_| {
        fs::read_dir(&state).is_ok_and(|dir| dir.count() == 0)
    });
    Ok(())
}
