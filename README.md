# craft

A terminal file manager and code editor, and nothing else. It starts in a few
milliseconds, works fully with the mouse and never loses your data.

```text
craft              open the current folder
craft <folder>     open that folder
craft <file>       open the file, with its folder as the root
craft <file>:<n>   open the file at line n
```

## Keys

Every action is also in the context menus: right click, or `Alt+M`.

| Everywhere | |
| --- | --- |
| `Ctrl+P` | open a file by name |
| `Ctrl+E` | switch between files and editor |
| `Ctrl+B` | show or hide the sidebar |
| `Ctrl+S` / `Alt+S` | save / save as (also `F12`) |
| `Ctrl+N` / `F7` | new file / new folder |
| `Ctrl+W` | close the tab |
| `Ctrl+PageUp`, `Ctrl+PageDown`, `Alt+1`…`Alt+9` | switch tabs |
| `Alt+R` | reveal the open file in the tree |
| `Alt+O` | open the containing folder in the file manager |
| `Alt+C` / `Alt+Shift+C` | copy the full / relative path |
| `Alt+M`, `Shift+F10`, `Menu` | context menu |
| `Esc` | close, cancel, or go back to the editor |
| `Ctrl+Q` | quit |

| Editor | |
| --- | --- |
| `Ctrl+Z` / `Ctrl+Y` | undo / redo (also `Ctrl+Shift+Z`, where the terminal sends it) |
| `Ctrl+X`, `Ctrl+C`, `Ctrl+V`, `Ctrl+A` | cut, copy, paste, select all |
| `Ctrl+F` / `Ctrl+R` | find / replace; `F3` and `Shift+F3` go to the next and previous match |
| `Ctrl+G` | go to line |
| `Ctrl+/` | comment (also `Ctrl+7`, which many terminals send instead) |
| `Tab` / `Shift+Tab` | indent / unindent |
| `Alt+Z` | soft wrap |
| `Ctrl+Left`, `Ctrl+Right`, `Ctrl+Home`, `Ctrl+End` | by word, start and end of the file |
| `Ctrl+Up`, `Ctrl+Down` | scroll without moving the cursor |
| `Ctrl+Backspace`, `Ctrl+Delete` | delete a word |

In the replace bar, `Tab` changes the field, `Enter` replaces one match and
`Alt+A` all of them.

| Files | |
| --- | --- |
| Arrows, `Enter` | move, open, fold and unfold |
| `F2` / `F6` | rename / move |
| `Ctrl+X`, `Ctrl+C`, `Ctrl+V`, `Ctrl+D` | cut, copy, paste, duplicate |
| `Delete` / `Shift+Delete` | move to the trash / delete permanently |
| `.` | show or hide hidden files |
| `Shift+Left`, `Shift+Right` | move the border of the sidebar |

Some keys never reach craft. Konsole opens its own menu with `Shift+F10` and
sends `Ctrl+Shift+Z` as `Ctrl+Z`; use `Alt+M` and `Ctrl+Y`. zellij uses several
`Ctrl` keys itself; its locked mode (`Ctrl+G`) passes them on.

## Settings

craft reads `~/.config/craft/config.toml` at the start and never writes it.
Everything is optional; these are the defaults:

```toml
theme = "dark"          # or "light"
sidebar = "right"       # or "left"
sidebar_visible = true
sidebar_width = 30
show_hidden = false
soft_wrap = false
tab_width = 4           # also the indentation of new files
quick_open_skip = [".git", "node_modules", "target"]
```

## Your data

- Saving writes a new file, flushes it and renames it over the old one. At
  every moment one complete version is on disk.
- Unsaved edits are kept in `~/.local/state/craft/`, readable only by you. If
  craft or the computer dies, they are offered at the next start.
- When another program changes an open file, craft reloads it if you have no
  edits, and asks if you do. `Ctrl+Z` undoes a reload.
- Encoding, byte order mark, line endings and the final newline stay as they
  are. Binary files are not opened.

Files above 2 MB or with very long lines are shown without colours, and the
status line says so. Files above 1 GB are not opened.

## Building

```sh
cargo build --release              # target/release/craft
cargo test                         # includes tests in a real pseudo-terminal
cargo bench --bench budgets        # measures every performance budget
```

Results of the last measurement are in [benches/RESULTS.md](benches/RESULTS.md).
Adding a language takes a grammar crate, a query file in
`crates/craft-syntax/src/queries/` and one line in `registry.rs`.

## License

[MIT](LICENSE). The highlight queries are adapted from the grammar projects listed
in [their own license file](crates/craft-syntax/src/queries/LICENSE).
