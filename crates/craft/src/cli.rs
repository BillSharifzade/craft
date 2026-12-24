//! The command line: `craft [folder | file | file:line]`.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

const HELP: &str = "\
craft, a terminal file manager and code editor

Usage: craft [folder | file | file:line]

  craft              open the current folder
  craft <folder>     open that folder
  craft <file>       open the file, with its folder as the root
  craft <file>:<n>   open the file at line n

Options:
  -h, --help       show this text
  -V, --version    show the version

Settings are read from ~/.config/craft/config.toml.
";

/// What to open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub root: PathBuf,
    pub file: Option<PathBuf>,
    /// Counted from one.
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cli {
    Run(Target),
    /// Print this and exit.
    Print(String),
}

/// Reads the arguments that follow the program name.
///
/// # Errors
/// Returns a message for the user when they make no sense.
pub fn parse(args: impl IntoIterator<Item = OsString>, cwd: &Path) -> Result<Cli, String> {
    let mut target = None;
    let mut options = true;
    for arg in args {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("-h" | "--help") if options => return Ok(Cli::Print(HELP.to_owned())),
            Some("-V" | "--version") if options => {
                let version = env!("CARGO_PKG_VERSION");
                return Ok(Cli::Print(format!("craft {version}\n")));
            }
            Some(text) if options && text.len() > 1 && text.starts_with('-') => {
                return Err(format!("unknown option {text}; see craft --help"));
            }
            _ if target.is_some() => {
                return Err("only one file or folder can be given; see craft --help".to_owned());
            }
            _ => target = Some(arg),
        }
    }
    resolve(target.as_deref().unwrap_or(OsStr::new(".")), cwd).map(Cli::Run)
}

fn resolve(arg: &OsStr, cwd: &Path) -> Result<Target, String> {
    let path = cwd.join(arg);
    let failed = |e: &io::Error| format!("{}: {}", path.display(), craft_fs::describe(e));
    match fs::metadata(&path) {
        Ok(meta) if meta.is_dir() => Ok(Target {
            root: fs::canonicalize(&path).map_err(|e| failed(&e))?,
            ..Target::default()
        }),
        Ok(_) => file(&path, None).map_err(|e| failed(&e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some((name, line)) = split_line(arg)
                && cwd.join(name).is_file()
            {
                return file(&cwd.join(name), Some(line)).map_err(|e| failed(&e));
            }
            // A name that does not exist yet starts a new file.
            file(&path, None).map_err(|e| failed(&e))
        }
        Err(e) => Err(failed(&e)),
    }
}

fn file(path: &Path, line: Option<usize>) -> io::Result<Target> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let root = fs::canonicalize(path.parent().unwrap_or(Path::new("/")))?;
    Ok(Target {
        file: Some(root.join(name)),
        root,
        line,
    })
}

/// Splits `name:12` into its parts.
fn split_line(arg: &OsStr) -> Option<(&OsStr, usize)> {
    let bytes = arg.as_bytes();
    let colon = bytes.iter().rposition(|b| *b == b':')?;
    let line = std::str::from_utf8(&bytes[colon + 1..]).ok()?;
    Some((OsStr::from_bytes(&bytes[..colon]), line.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str], cwd: &Path) -> Result<Target, String> {
        match parse(args.iter().map(OsString::from), cwd)? {
            Cli::Run(target) => Ok(target),
            Cli::Print(text) => Err(text),
        }
    }

    #[test]
    fn understands_every_form() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = fs::canonicalize(dir.path())?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join("src/a.rs"), "")?;
        fs::write(root.join("odd:7"), "")?;
        let opened = |root: &Path, name: &str, line| Target {
            root: root.to_path_buf(),
            file: Some(root.join(name)),
            line,
        };
        let folder = |root: PathBuf| Target {
            root,
            ..Target::default()
        };
        let src = root.join("src");
        assert_eq!(run(&[], &root)?, folder(root.clone()));
        assert_eq!(run(&["."], &root)?, folder(root.clone()));
        assert_eq!(run(&["src"], &root)?, folder(src.clone()));
        assert_eq!(run(&["src/a.rs"], &root)?, opened(&src, "a.rs", None));
        assert_eq!(
            run(&["src/a.rs:12"], &root)?,
            opened(&src, "a.rs", Some(12))
        );
        // A file whose name really ends like that wins.
        assert_eq!(run(&["odd:7"], &root)?, opened(&root, "odd:7", None));
        assert_eq!(run(&["new.txt"], &root)?, opened(&root, "new.txt", None));
        assert_eq!(run(&["--", "-x"], &root)?, opened(&root, "-x", None));
        assert!(run(&["missing/new.txt"], &root).is_err());
        assert!(run(&["a", "b"], &root).is_err());
        assert!(run(&["--what"], &root).is_err());
        assert!(run(&["--help"], &root).is_err_and(|text| text == HELP));
        Ok(())
    }
}
