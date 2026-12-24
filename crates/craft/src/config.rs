//! Settings from `~/.config/craft/config.toml`. craft never writes this file.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use craft_syntax::Theme;
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ThemeName {
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Left,
    #[default]
    Right,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub theme: ThemeName,
    pub sidebar: Side,
    pub sidebar_visible: bool,
    pub sidebar_width: u16,
    pub show_hidden: bool,
    pub soft_wrap: bool,
    pub tab_width: usize,
    /// Folder names that quick open does not look into.
    pub quick_open_skip: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: ThemeName::Dark,
            sidebar: Side::Right,
            sidebar_visible: true,
            sidebar_width: 30,
            show_hidden: false,
            soft_wrap: false,
            tab_width: 4,
            quick_open_skip: [".git", "node_modules", "target"]
                .map(str::to_owned)
                .to_vec(),
        }
    }
}

impl Config {
    #[must_use]
    pub const fn theme(&self) -> Theme {
        match self.theme {
            ThemeName::Dark => Theme::DARK,
            ThemeName::Light => Theme::LIGHT,
        }
    }

    /// Reads the settings. Anything wrong gives the defaults and a warning.
    #[must_use]
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => return (Self::default(), Some(warning(&craft_fs::describe(&e)))),
        };
        match toml::from_str::<Self>(&text) {
            Ok(config) if !(1..=16).contains(&config.tab_width) => (
                Self::default(),
                Some(warning("tab_width must be from 1 to 16")),
            ),
            Ok(config) => (config, None),
            Err(e) => {
                let line = e.span().map(|span| {
                    let before = text.get(..span.start).unwrap_or_default();
                    format!("line {}: ", before.matches('\n').count() + 1)
                });
                let problem = e.message().lines().next().unwrap_or("not valid");
                let problem = format!("{}{problem}", line.unwrap_or_default());
                (Self::default(), Some(warning(&problem)))
            }
        }
    }
}

fn warning(problem: &str) -> String {
    format!("config.toml ignored, using the defaults: {problem}")
}

/// Where craft keeps things, following the XDG rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places {
    pub config: Option<PathBuf>,
    pub state: Option<PathBuf>,
}

impl Places {
    #[must_use]
    pub fn from_env() -> Self {
        let folder = |name: &str, fallback: &str| {
            // Relative paths are invalid here and have to be ignored.
            let set = std::env::var_os(name).map(PathBuf::from);
            set.filter(|p| p.is_absolute())
                .or_else(|| std::env::home_dir().map(|home| home.join(fallback)))
                .map(|base| base.join("craft"))
        };
        Self {
            config: folder("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("config.toml")),
            state: folder("XDG_STATE_HOME", ".local/state"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> io::Result<(Config, Option<String>)> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        fs::write(&path, text)?;
        Ok(Config::load(&path))
    }

    #[test]
    fn reads_settings() -> io::Result<()> {
        let (config, warning) = load("theme = \"light\"\nsidebar = \"left\"\ntab_width = 2\n")?;
        assert_eq!(warning, None);
        let expected = Config {
            theme: ThemeName::Light,
            sidebar: Side::Left,
            tab_width: 2,
            ..Config::default()
        };
        assert_eq!(config, expected);
        Ok(())
    }

    #[test]
    fn a_broken_file_gives_defaults_and_a_warning() -> io::Result<()> {
        for text in [
            "theme = \"pink\"",
            "colour = 1",
            "tab_width = 0",
            "= =",
            "sidebar_width = -5",
        ] {
            let (config, warning) = load(text)?;
            assert_eq!(config, Config::default(), "{text}");
            assert!(warning.is_some_and(|w| w.contains("config.toml")), "{text}");
        }
        let (_, warning) = load("wrap = true")?;
        assert!(warning.is_some_and(|w| w.contains("line 1: unknown field `wrap`")));
        assert_eq!(Config::load(Path::new("/nowhere/at/all")).1, None);
        Ok(())
    }
}
