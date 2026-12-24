//! craft: a terminal file manager and code editor.

use std::io::{IsTerminal, Write};
use std::process::exit;

use craft::cli::{Cli, parse};

fn main() {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => fail(&format!("the current folder cannot be used: {e}")),
    };
    let target = match parse(std::env::args_os().skip(1), &cwd) {
        Ok(Cli::Run(target)) => target,
        Ok(Cli::Print(text)) => {
            // Not `print!`, which panics when the reader is gone.
            let _ = std::io::stdout().write_all(text.as_bytes());
            return;
        }
        Err(problem) => fail(&problem),
    };
    if !std::io::stdout().is_terminal() {
        fail("this needs a terminal");
    }
    match craft::run::run(&target) {
        // Ends at once; there is nothing left worth tidying up.
        Ok(code) => exit(code),
        Err(e) => fail(&craft_fs::describe(&e)),
    }
}

fn fail(problem: &str) -> ! {
    let _ = writeln!(std::io::stderr(), "craft: {problem}");
    exit(1)
}
