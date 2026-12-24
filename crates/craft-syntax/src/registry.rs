//! The languages craft knows.
//!
//! To add one: add its grammar crate, a `queries/<name>/highlights.scm`
//! file and one line in [`LANGUAGES`].

use std::path::Path;

/// How a language writes comments.
#[derive(Clone, Copy, Debug)]
pub enum Comment {
    None,
    Line(&'static str),
    Block(&'static str, &'static str),
}

pub struct Language {
    /// Name shown in the status line.
    pub name: &'static str,
    /// Name used in queries and Markdown code blocks.
    pub id: &'static str,
    pub grammar: fn() -> tree_sitter::Language,
    pub highlights: &'static str,
    /// Finds other languages inside this one; may be empty.
    pub injections: &'static str,
    pub comment: Comment,
    /// Space separated: `.rs` is an extension, `Dockerfile` a file name and
    /// `#!sh` an interpreter.
    pub files: &'static str,
}

/// Index into [`LANGUAGES`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LangId(usize);

impl LangId {
    #[must_use]
    pub fn get(self) -> &'static Language {
        &LANGUAGES[self.0]
    }
}

macro_rules! lang {
    ($name:literal, $id:literal, $grammar:expr, $comment:expr, $files:literal) => {
        lang!($name, $id, $grammar, $comment, $files, "")
    };
    ($name:literal, $id:literal, $grammar:expr, $comment:expr, $files:literal, $inject:expr) => {
        Language {
            name: $name,
            id: $id,
            grammar: || $grammar.into(),
            highlights: include_str!(concat!("queries/", $id, "/highlights.scm")),
            injections: $inject,
            comment: $comment,
            files: $files,
        }
    };
}
macro_rules! injections {
    ($id:literal) => {
        include_str!(concat!("queries/", $id, "/injections.scm"))
    };
}

use Comment::{Block, Line, None as NoComment};
const XML: Comment = Block("<!--", "-->");

#[rustfmt::skip]
pub static LANGUAGES: &[Language] = &[
    lang!("Rust", "rust", tree_sitter_rust::LANGUAGE, Line("//"), ".rs"),
    lang!("TOML", "toml", tree_sitter_toml_ng::LANGUAGE, Line("#"), ".toml Cargo.lock poetry.lock"),
    lang!("JSON", "json", tree_sitter_json::LANGUAGE, NoComment, ".json .jsonc .geojson .webmanifest .prettierrc .eslintrc"),
    lang!("YAML", "yaml", tree_sitter_yaml::LANGUAGE, Line("#"), ".yaml .yml .clang-format"),
    lang!("Markdown", "markdown", tree_sitter_md::LANGUAGE, XML, ".md .markdown .mkd", injections!("markdown")),
    lang!("Markdown", "markdown_inline", tree_sitter_md::INLINE_LANGUAGE, XML, ""),
    lang!("HTML", "html", tree_sitter_html::LANGUAGE, XML, ".html .htm .xhtml", injections!("html")),
    lang!("CSS", "css", tree_sitter_css::LANGUAGE, Block("/*", "*/"), ".css"),
    lang!("JavaScript", "javascript", tree_sitter_javascript::LANGUAGE, Line("//"), ".js .mjs .cjs .jsx #!node"),
    lang!("TypeScript", "typescript", tree_sitter_typescript::LANGUAGE_TYPESCRIPT, Line("//"), ".ts .mts .cts #!deno #!bun"),
    lang!("TSX", "tsx", tree_sitter_typescript::LANGUAGE_TSX, Line("//"), ".tsx"),
    lang!("Python", "python", tree_sitter_python::LANGUAGE, Line("#"), ".py .pyi .pyw #!python #!python3"),
    lang!("Go", "go", tree_sitter_go::LANGUAGE, Line("//"), ".go"),
    lang!("C", "c", tree_sitter_c::LANGUAGE, Line("//"), ".c .h"),
    lang!("C++", "cpp", tree_sitter_cpp::LANGUAGE, Line("//"), ".cpp .cc .cxx .hpp .hh .hxx .ipp .ino"),
    lang!("Java", "java", tree_sitter_java::LANGUAGE, Line("//"), ".java"),
    lang!("Kotlin", "kotlin", tree_sitter_kotlin_ng::LANGUAGE, Line("//"), ".kt .kts"),
    lang!("Swift", "swift", tree_sitter_swift::LANGUAGE, Line("//"), ".swift"),
    lang!("PHP", "php", tree_sitter_php::LANGUAGE_PHP, Line("//"), ".php .phtml #!php", injections!("php")),
    lang!("SQL", "sql", tree_sitter_sequel::LANGUAGE, Line("--"), ".sql"),
    lang!("Bash", "bash", tree_sitter_bash::LANGUAGE, Line("#"), ".sh .bash .zsh .bashrc .bash_profile .zshrc .zprofile .profile .ebuild PKGBUILD #!sh #!bash #!zsh #!dash"),
    lang!("Dockerfile", "dockerfile", tree_sitter_containerfile::LANGUAGE, Line("#"), ".dockerfile Dockerfile Containerfile"),
    lang!("Nix", "nix", tree_sitter_nix::LANGUAGE, Line("#"), ".nix"),
    lang!("Lua", "lua", tree_sitter_lua::LANGUAGE, Line("--"), ".lua #!lua #!luajit"),
    lang!("XML", "xml", tree_sitter_xml::LANGUAGE_XML, XML, ".xml .svg .xsd .xsl .xslt .plist .rss .ui"),
];

fn position(matches: impl Fn(&Language) -> bool) -> Option<LangId> {
    LANGUAGES.iter().position(matches).map(LangId)
}

/// Recognises a file by its name, then by its first line.
#[must_use]
pub fn detect(path: &Path, first_line: &str) -> Option<LangId> {
    let name = path.file_name()?.to_string_lossy();
    // `Dockerfile.dev` is still a Dockerfile.
    let stem = name.split('.').next().unwrap_or_default();
    let extension = name
        .rfind('.')
        .map(|dot| name[dot..].to_ascii_lowercase())
        .unwrap_or_default();
    let known = |lang: &Language, wanted: &str| {
        !wanted.is_empty() && lang.files.split(' ').any(|f| f == wanted)
    };
    position(|l| known(l, &name))
        .or_else(|| position(|l| known(l, &extension)))
        .or_else(|| position(|l| known(l, stem)))
        .or_else(|| {
            if first_line.starts_with("<?xml") {
                return by_name("xml");
            }
            let command = first_line.strip_prefix("#!")?;
            let mut words = command.split_whitespace();
            let program = words.next()?.rsplit('/').next()?;
            let program = if program == "env" {
                words.find(|w| !w.starts_with('-') && !w.contains('='))?
            } else {
                program
            };
            let wanted = format!("#!{program}");
            position(|l| known(l, &wanted))
        })
}

/// Finds a language by its id, name or a file extension without the dot.
#[must_use]
pub fn by_name(name: &str) -> Option<LangId> {
    let name = name.to_ascii_lowercase();
    if name.is_empty() {
        return None;
    }
    position(|l| l.id == name || l.name.eq_ignore_ascii_case(&name)).or_else(|| {
        let extension = format!(".{name}");
        position(|l| l.files.split(' ').any(|f| f == extension))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detected(name: &str, first_line: &str) -> &'static str {
        detect(Path::new(name), first_line).map_or("-", |l| l.get().name)
    }

    #[test]
    fn recognises_files() {
        for (name, first_line, expected) in [
            ("/a/main.rs", "", "Rust"),
            ("Cargo.lock", "", "TOML"),
            ("INDEX.HTML", "", "HTML"),
            (".bashrc", "", "Bash"),
            ("PKGBUILD", "", "Bash"),
            ("Dockerfile", "", "Dockerfile"),
            ("Dockerfile.dev", "", "Dockerfile"),
            ("component.tsx", "", "TSX"),
            ("run", "#!/bin/sh", "Bash"),
            ("run", "#!/usr/bin/env -S python3 -u", "Python"),
            ("data", "<?xml version=\"1.0\"?>", "XML"),
            ("notes.txt", "", "-"),
            ("LICENSE", "", "-"),
            ("", "", "-"),
        ] {
            assert_eq!(detected(name, first_line), expected, "{name}");
        }
    }

    #[test]
    fn finds_languages_by_name() {
        let id = |name| by_name(name).map_or("-", |l| l.get().id);
        assert_eq!(id("rs"), "rust");
        assert_eq!(id("Rust"), "rust");
        assert_eq!(id("sh"), "bash");
        assert_eq!(id("markdown_inline"), "markdown_inline");
        assert_eq!(id("cobol"), "-");
        assert_eq!(id(""), "-");
    }
}
