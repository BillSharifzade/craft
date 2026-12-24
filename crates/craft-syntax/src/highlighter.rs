//! Incremental parsing and highlighting of the visible part of a document.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::rc::Rc;

use craft_core::{BytePoint, DocId, EditSpan};
use ropey::Rope;
use thiserror::Error;
use tree_sitter::{
    InputEdit, Node, ParseOptions, Parser, Point, Query, QueryCursor, StreamingIterator, Tree,
};

use crate::registry::{LangId, by_name};
use crate::theme::Token;

/// Embedded code above this size is left plain, as it is parsed whole.
const MAX_EMBEDDED: usize = 256 * 1024;
const MAX_NESTING: usize = 3;

/// A preview reads this much more than is visible, so that being cut off
/// does not show.
const PREVIEW_MARGIN: usize = 16 * 1024;
const PREVIEW_LIMIT: usize = 128 * 1024;

/// A run of text with one token kind, in byte offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub token: Token,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum HighlightError {
    #[error("cancelled")]
    Cancelled,
    #[error("the {0} grammar cannot be used: {1}")]
    Grammar(&'static str, String),
}

/// A grammar with its queries, compiled on first use and then kept.
struct Compiled {
    language: tree_sitter::Language,
    highlights: Query,
    /// Token of each capture in `highlights`.
    tokens: Vec<Option<Token>>,
    injections: Option<Injections>,
}

struct Injections {
    query: Query,
    content: u32,
    language: Option<u32>,
}

impl Compiled {
    fn new(id: LangId) -> Result<Self, HighlightError> {
        let info = id.get();
        let failed = |e: tree_sitter::QueryError| HighlightError::Grammar(info.name, e.to_string());
        let language = (info.grammar)();
        let highlights = Query::new(&language, info.highlights).map_err(failed)?;
        let tokens = highlights
            .capture_names()
            .iter()
            .map(|name| Token::from_capture(name))
            .collect();
        let injections = if info.injections.is_empty() {
            None
        } else {
            let query = Query::new(&language, info.injections).map_err(failed)?;
            query
                .capture_index_for_name("injection.content")
                .map(|content| Injections {
                    content,
                    language: query.capture_index_for_name("injection.language"),
                    query,
                })
        };
        Ok(Self {
            language,
            highlights,
            tokens,
            injections,
        })
    }
}

struct Parsed {
    lang: LangId,
    tree: Option<Tree>,
}

/// Keeps a syntax tree per document and turns it into coloured spans.
#[derive(Default)]
pub struct Highlighter {
    compiled: HashMap<LangId, Rc<Compiled>>,
    parsed: HashMap<DocId, Parsed>,
    parser: Parser,
    cursor: QueryCursor,
}

const fn point(p: BytePoint) -> Point {
    Point::new(p.row, p.column)
}

const fn input_edit(edit: &EditSpan) -> InputEdit {
    InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: point(edit.start),
        old_end_position: point(edit.old_end),
        new_end_position: point(edit.new_end),
    }
}

impl Highlighter {
    /// Parses what changed and returns the spans inside `visible`.
    ///
    /// `edits` lead from the text of the previous call to `text`. After an
    /// error the document is parsed from scratch next time.
    ///
    /// # Errors
    /// Fails when `cancelled` says so or the grammar is unusable.
    pub fn update(
        &mut self,
        doc: DocId,
        lang: LangId,
        text: &Rope,
        edits: &[EditSpan],
        visible: Range<usize>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<Span>, HighlightError> {
        let compiled = self.compile(lang)?;
        // Taken out while working, so a failure cannot leave a stale tree.
        let known = self.parsed.remove(&doc).filter(|p| p.lang == lang);
        let mut tree = known.and_then(|p| p.tree);
        if tree.is_none() || !edits.is_empty() {
            if let Some(tree) = &mut tree {
                edits.iter().for_each(|e| tree.edit(&input_edit(e)));
            }
            tree = Some(self.parse(&compiled, text, tree.as_ref(), &[], cancelled)?);
        }
        let visible = visible.start.min(text.len_bytes())..visible.end.min(text.len_bytes());
        let mut found = Vec::new();
        if let Some(tree) = &tree {
            self.collect(&compiled, tree, text, &visible, 0, cancelled, &mut found)?;
        }
        self.parsed.insert(doc, Parsed { lang, tree });
        Ok(flatten(found, &visible))
    }

    /// Whether a document has been parsed before.
    #[must_use]
    pub fn knows(&self, doc: DocId) -> bool {
        self.parsed.contains_key(&doc)
    }

    /// Colours the beginning of a large text without parsing all of it.
    ///
    /// Only a stopgap until `update` is done: what is visible can depend on
    /// what comes later. Returns `None` where it would not save time.
    ///
    /// # Errors
    /// Fails when `cancelled` says so or the grammar is unusable.
    pub fn preview(
        &mut self,
        lang: LangId,
        text: &Rope,
        visible: Range<usize>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Vec<Span>>, HighlightError> {
        let end = visible.end + PREVIEW_MARGIN;
        if end > PREVIEW_LIMIT || end * 4 > text.len_bytes() {
            return Ok(None);
        }
        let end = text.line_to_byte(text.byte_to_line(end));
        let start = Rope::from(text.byte_slice(..end));
        let compiled = self.compile(lang)?;
        let tree = self.parse(&compiled, &start, None, &[], cancelled)?;
        let visible = visible.start.min(end)..visible.end.min(end);
        let mut found = Vec::new();
        self.collect(&compiled, &tree, &start, &visible, 0, cancelled, &mut found)?;
        Ok(Some(flatten(found, &visible)))
    }

    /// Forgets a closed document.
    pub fn close(&mut self, doc: DocId) {
        self.parsed.remove(&doc);
    }

    fn compile(&mut self, lang: LangId) -> Result<Rc<Compiled>, HighlightError> {
        if let Some(known) = self.compiled.get(&lang) {
            return Ok(Rc::clone(known));
        }
        let compiled = Rc::new(Compiled::new(lang)?);
        self.compiled.insert(lang, Rc::clone(&compiled));
        Ok(compiled)
    }

    fn parse(
        &mut self,
        compiled: &Compiled,
        text: &Rope,
        old: Option<&Tree>,
        ranges: &[tree_sitter::Range],
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Tree, HighlightError> {
        self.parser
            .set_language(&compiled.language)
            .map_err(|e| HighlightError::Grammar("chosen", e.to_string()))?;
        // An empty list means the whole text.
        self.parser
            .set_included_ranges(ranges)
            .map_err(|_| HighlightError::Cancelled)?;
        let len = text.len_bytes();
        let mut read = |byte: usize, _: Point| -> &[u8] {
            if byte >= len {
                return &[];
            }
            let (chunk, start, ..) = text.chunk_at_byte(byte);
            &chunk.as_bytes()[byte - start..]
        };
        let mut progress = |_: &tree_sitter::ParseState| {
            if cancelled() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        let options = ParseOptions::new().progress_callback(&mut progress);
        let tree = self
            .parser
            .parse_with_options(&mut read, old, Some(options));
        // A cancelled parse would otherwise be resumed with the next text.
        self.parser.reset();
        tree.ok_or(HighlightError::Cancelled)
    }

    #[allow(clippy::too_many_arguments)]
    fn collect(
        &mut self,
        compiled: &Compiled,
        tree: &Tree,
        text: &Rope,
        visible: &Range<usize>,
        depth: usize,
        cancelled: &dyn Fn() -> bool,
        found: &mut Vec<Span>,
    ) -> Result<(), HighlightError> {
        let read = |node: Node<'_>| {
            text.byte_slice(node.byte_range())
                .chunks()
                .map(str::as_bytes)
        };
        self.cursor.set_byte_range(visible.clone());
        let mut captures = self
            .cursor
            .captures(&compiled.highlights, tree.root_node(), read);
        while let Some((matched, index)) = captures.next() {
            let capture = matched.captures()[*index];
            if let Some(token) = compiled.tokens[capture.index as usize] {
                let range = capture.node.byte_range();
                found.push(Span {
                    start: range.start,
                    end: range.end,
                    token,
                });
            }
        }
        drop(captures);
        if cancelled() {
            return Err(HighlightError::Cancelled);
        }

        let Some(injections) = compiled.injections.as_ref().filter(|_| depth < MAX_NESTING) else {
            return Ok(());
        };
        let mut embedded: Vec<(LangId, Vec<tree_sitter::Range>)> = Vec::new();
        self.cursor.set_byte_range(visible.clone());
        let mut matches = self
            .cursor
            .matches(&injections.query, tree.root_node(), read);
        while let Some(matched) = matches.next() {
            let named = matched
                .captures()
                .iter()
                .find(|c| Some(c.index) == injections.language)
                .map(|c| text.byte_slice(c.node.byte_range()).to_string());
            let fixed = || {
                injections
                    .query
                    .property_settings(matched.pattern_index)
                    .iter()
                    .find(|p| &*p.key == "injection.language")
                    .and_then(|p| p.value.as_deref().map(str::to_owned))
            };
            let Some(lang) = named.or_else(fixed).as_deref().and_then(by_name) else {
                continue;
            };
            for capture in matched.captures() {
                if capture.index == injections.content
                    && capture.node.byte_range().len() <= MAX_EMBEDDED
                {
                    embedded.push((lang, ranges_without_children(capture.node)));
                }
            }
        }
        drop(matches);
        for (lang, ranges) in embedded {
            // A broken embedded grammar leaves that block plain.
            let Ok(inner) = self.compile(lang) else {
                continue;
            };
            if ranges.is_empty() {
                continue;
            }
            let tree = self.parse(&inner, text, None, &ranges, cancelled)?;
            self.collect(&inner, &tree, text, visible, depth + 1, cancelled, found)?;
        }
        Ok(())
    }
}

/// The parts of a node that are not covered by its named children, such as
/// the text of a quoted paragraph without the `>` marks.
fn ranges_without_children(node: Node<'_>) -> Vec<tree_sitter::Range> {
    let whole = node.range();
    let mut ranges = Vec::new();
    let mut at = (whole.start_byte, whole.start_point);
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let child = child.range();
        if child.start_byte > at.0 {
            ranges.push(tree_sitter::Range {
                start_byte: at.0,
                start_point: at.1,
                end_byte: child.start_byte,
                end_point: child.start_point,
            });
        }
        at = (child.end_byte, child.end_point);
    }
    if whole.end_byte > at.0 {
        ranges.push(tree_sitter::Range {
            start_byte: at.0,
            start_point: at.1,
            end_byte: whole.end_byte,
            end_point: whole.end_point,
        });
    }
    ranges
}

/// Turns nested spans into separate ones; inner and later spans win.
fn flatten(mut found: Vec<Span>, visible: &Range<usize>) -> Vec<Span> {
    found.retain(|s| s.start < visible.end && s.end > visible.start && s.start < s.end);
    // The sort is stable: for one node, captures stay in pattern order.
    found.sort_by_key(|s| (s.start, Reverse(s.end)));
    let mut out: Vec<Span> = Vec::with_capacity(found.len());
    let mut emit = |start: usize, end: usize, token: Token| {
        if start >= end || token == Token::Plain {
            return;
        }
        match out.last_mut() {
            Some(last) if last.end == start && last.token == token => last.end = end,
            _ => out.push(Span { start, end, token }),
        }
    };
    let mut open: Vec<Span> = Vec::new();
    let mut at = 0;
    for span in found {
        while let Some(top) = open.last().copied().filter(|top| top.end <= span.start) {
            emit(at, top.end, top.token);
            at = at.max(top.end);
            open.pop();
        }
        if let Some(top) = open.last() {
            emit(at, span.start, top.token);
        }
        at = at.max(span.start);
        // Embedded code may reach past its host; keep the nesting proper.
        let end = open.last().map_or(span.end, |top| span.end.min(top.end));
        open.push(Span { end, ..span });
    }
    while let Some(top) = open.pop() {
        emit(at, top.end, top.token);
        at = at.max(top.end);
    }
    out
}

/// Moves spans along with an edit, so colours stay in place until the new
/// ones arrive.
pub fn shift_spans(spans: &mut Vec<Span>, edit: &EditSpan) {
    let shift = |at: usize| at - edit.old_end_byte + edit.new_end_byte;
    let mut free_from = 0;
    for span in spans.iter_mut() {
        if span.end <= edit.start_byte && !(span.end == edit.start_byte && edit.is_insertion()) {
            continue;
        }
        if span.start >= edit.old_end_byte && span.start > edit.start_byte {
            span.start = shift(span.start);
            span.end = shift(span.end);
        } else {
            // The edit is inside, or touches an end: typed text takes the
            // colour of the word it extends.
            span.start = span.start.min(edit.start_byte);
            span.end = if span.end >= edit.old_end_byte {
                shift(span.end)
            } else {
                edit.start_byte
            };
        }
        // Between two words, the first one gets what is typed.
        span.start = span.start.max(free_from);
        free_from = span.end;
    }
    spans.retain(|s| s.start < s.end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{LANGUAGES, detect};
    use craft_core::{Change, Document, EditOp, Selection};
    use proptest::prelude::*;
    use std::path::Path;

    const GO: &dyn Fn() -> bool = &|| false;
    const ID: DocId = DocId(1);

    fn spans(lang: &str, source: &str) -> Vec<Span> {
        let lang = by_name(lang).unwrap_or_else(|| unreachable!("unknown language {lang}"));
        let text = Rope::from_str(source);
        Highlighter::default()
            .update(ID, lang, &text, &[], 0..source.len(), GO)
            .unwrap_or_else(|e| unreachable!("{e}"))
    }

    fn token_of(lang: &str, source: &str, word: &str) -> Token {
        let at = source.find(word).unwrap_or(usize::MAX);
        spans(lang, source)
            .iter()
            .find(|s| s.start <= at && at < s.end)
            .map_or(Token::Plain, |s| s.token)
    }

    #[test]
    fn every_language_compiles() {
        for id in LANGUAGES {
            let lang = by_name(id.id).map(Compiled::new);
            if let Some(Err(e)) = lang {
                unreachable!("{}: {e}", id.name);
            }
        }
    }

    /// One line per language: source, a word in it and its expected token.
    #[test]
    fn every_language_highlights() {
        use Token::*;
        type Case = (&'static str, &'static str, &'static [(&'static str, Token)]);
        let cases: &[Case] = &[
            (
                "rust",
                "// note\nconst MAX: u32 = 1;\nfn main() { let s = Some(\"hi\\n\"); s.go(); }",
                &[
                    ("note", Comment),
                    ("fn", Keyword),
                    ("main", Function),
                    ("MAX", Constant),
                    ("u32", Type),
                    ("hi", String),
                    ("\\n", Escape),
                    ("go", Function),
                ],
            ),
            (
                "toml",
                "# c\n[table]\nname = \"x\"\nn = 1",
                &[
                    ("c", Comment),
                    ("name", Property),
                    ("\"x\"", String),
                    ("1", Number),
                ],
            ),
            (
                "json",
                "{\"key\": \"value\", \"n\": 1, \"b\": true}",
                &[
                    ("\"key\"", Property),
                    ("\"value\"", String),
                    ("1", Number),
                    ("true", Constant),
                ],
            ),
            (
                "yaml",
                "# c\nkey: value\nn: 1\nb: true",
                &[
                    ("c", Comment),
                    ("key", Property),
                    ("value", String),
                    ("1", Number),
                    ("true", Number),
                ],
            ),
            (
                "markdown",
                "# Title\n\nSome *soft* and **loud** [link](http://x.y).\n\n```rust\nfn f() {}\n```\n",
                &[
                    ("Title", Heading),
                    ("Some", Plain),
                    ("soft", Emphasis),
                    ("loud", Strong),
                    ("http", Link),
                    ("fn", Keyword),
                ],
            ),
            (
                "html",
                "<!-- c --><p class=\"x\">t</p><style>a { color: red }</style><script>let y = 1</script>",
                &[
                    ("c -->", Comment),
                    ("p class", Tag),
                    ("class", Attribute),
                    ("x\"", String),
                    ("color", Property),
                    ("let", Keyword),
                ],
            ),
            (
                "css",
                "/* c */ .box { color: #fff; width: 10px }",
                &[
                    ("c */", Comment),
                    ("box", Property),
                    ("color", Property),
                    ("10", Number),
                ],
            ),
            (
                "javascript",
                "// c\nconst f = (a) => `x${a}y`; class A {}\nf(1);",
                &[
                    ("c", Comment),
                    ("const", Keyword),
                    ("f =", Function),
                    ("x$", String),
                    ("a}", Plain),
                    ("A {", Type),
                    ("1", Number),
                ],
            ),
            (
                "typescript",
                "interface Foo { a: string }\nconst MAX_N: number = 1;",
                &[
                    ("interface", Keyword),
                    ("Foo", Type),
                    ("string", Type),
                    ("MAX_N", Constant),
                ],
            ),
            (
                "tsx",
                "const a = <div id=\"x\">t</div>;",
                &[("const", Keyword), ("div", Tag), ("id", Attribute)],
            ),
            (
                "python",
                "# c\ndef run(a):\n    return a.go(\"s\", None)\n",
                &[
                    ("c", Comment),
                    ("def", Keyword),
                    ("run", Function),
                    ("go", Function),
                    ("\"s\"", String),
                    ("None", Constant),
                ],
            ),
            (
                "go",
                "package main\n// c\nfunc main() { var x int = len(\"s\") }",
                &[
                    ("package", Keyword),
                    ("c\n", Comment),
                    ("main() ", Function),
                    ("int", Type),
                    ("len", Function),
                    ("\"s\"", String),
                ],
            ),
            (
                "c",
                "#include <a.h>\n/* c */\nint main(void) { return MAX + 1; }",
                &[
                    ("#include", Keyword),
                    ("c */", Comment),
                    ("int", Type),
                    ("main", Function),
                    ("return", Keyword),
                    ("MAX", Constant),
                ],
            ),
            (
                "cpp",
                "// c\nclass A { public: void f(); };\nint x = 1;",
                &[
                    ("c\n", Comment),
                    ("class", Keyword),
                    ("A", Type),
                    ("1", Number),
                ],
            ),
            (
                "java",
                "// c\nclass A { int f() { return g(\"s\"); } }",
                &[
                    ("c\n", Comment),
                    ("class", Keyword),
                    ("A", Type),
                    ("f()", Function),
                    ("\"s\"", String),
                ],
            ),
            (
                "kotlin",
                "// c\npackage a.b\nclass Foo(val x: Int) { fun go() = run(\"s\\n\", 1, true) }",
                &[
                    ("c\n", Comment),
                    ("class", Keyword),
                    ("Foo", Type),
                    ("val", Keyword),
                    ("Int", Type),
                    ("fun", Keyword),
                    ("go", Function),
                    ("run", Function),
                    ("\"s", String),
                    ("\\n", Escape),
                    ("1", Number),
                    ("true", Constant),
                ],
            ),
            (
                "swift",
                "// c\nfunc run(a: Int) -> String { return \"s\" }",
                &[
                    ("c\n", Comment),
                    ("func", Keyword),
                    ("run", Function),
                    ("Int", Type),
                    ("return", Keyword),
                    ("s\"", String),
                ],
            ),
            (
                "php",
                "<p>t</p><?php // c\nfunction run() { return \"s\"; }",
                &[
                    ("p>", Tag),
                    ("c\n", Comment),
                    ("function", Keyword),
                    ("run", Function),
                    ("\"s\"", String),
                ],
            ),
            (
                "sql",
                "-- c\nSELECT id FROM t WHERE n = 1 AND s = 'x';",
                &[
                    ("c\n", Comment),
                    ("SELECT", Keyword),
                    ("1", Number),
                    ("'x'", String),
                ],
            ),
            (
                "bash",
                "# c\nif true; then echo \"s\"; fi",
                &[
                    ("c\n", Comment),
                    ("if", Keyword),
                    ("echo", Function),
                    ("\"s\"", String),
                ],
            ),
            (
                "dockerfile",
                "# c\nFROM alpine:3\nRUN echo hi\n",
                &[("c\n", Comment), ("FROM", Keyword), ("RUN", Keyword)],
            ),
            (
                "nix",
                "# c\nlet x = 1; in \"s\"",
                &[
                    ("c\n", Comment),
                    ("let", Keyword),
                    ("1", Number),
                    ("\"s\"", String),
                ],
            ),
            (
                "lua",
                "-- c\nlocal function run() return \"s\" end",
                &[
                    ("c\n", Comment),
                    ("local", Keyword),
                    ("run", Function),
                    ("\"s\"", String),
                ],
            ),
            (
                "xml",
                "<?xml version=\"1.0\"?><!-- c --><a b=\"x\">t</a>",
                &[
                    ("c -->", Comment),
                    ("a b", Tag),
                    ("b=", Property),
                    ("x\"", String),
                ],
            ),
        ];
        let mut wrong = Vec::new();
        for (lang, source, words) in cases {
            for (word, expected) in *words {
                let got = token_of(lang, source, word);
                if got != *expected {
                    wrong.push(format!(
                        "{lang}: {word:?} is {got:?}, expected {expected:?}"
                    ));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
        // Every language that opens files is covered above.
        for lang in LANGUAGES.iter().filter(|l| !l.files.is_empty()) {
            assert!(cases.iter().any(|(id, ..)| *id == lang.id), "{}", lang.name);
        }
    }

    #[test]
    fn only_the_visible_part_is_queried() {
        let source = "fn f() {}\n".repeat(1000);
        let text = Rope::from_str(&source);
        let rust = by_name("rust").unwrap_or_else(|| unreachable!("rust is known"));
        let mut highlighter = Highlighter::default();
        let part = highlighter.update(ID, rust, &text, &[], 5000..5100, GO);
        let part = part.unwrap_or_default();
        assert!(!part.is_empty() && part.len() < 60);
        let stop = highlighter.update(DocId(2), rust, &text, &[], 0..10, &|| true);
        assert_eq!(stop, Err(HighlightError::Cancelled));
        assert!(
            highlighter
                .update(DocId(2), rust, &text, &[], 0..10, GO)
                .is_ok()
        );
    }

    #[test]
    fn colours_follow_edits_until_the_parser_catches_up() {
        let mut text = Rope::from_str("let abc = 1;");
        let mut spans = vec![
            Span {
                start: 0,
                end: 3,
                token: Token::Keyword,
            },
            Span {
                start: 10,
                end: 11,
                token: Token::Number,
            },
        ];
        let edit = Change::replace(&text, 4..7, "x".into()).apply(&mut text);
        shift_spans(&mut spans, &edit);
        assert_eq!((spans[0].start, spans[0].end), (0, 3));
        assert_eq!((spans[1].start, spans[1].end), (8, 9));
        let edit = Change::replace(&text, 9..9, "2".into()).apply(&mut text);
        shift_spans(&mut spans, &edit);
        assert_eq!((spans[1].start, spans[1].end), (8, 10));
        let edit = Change::replace(&text, 0..9, String::new()).apply(&mut text);
        shift_spans(&mut spans, &edit);
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start, spans[0].end), (0, 1));
    }

    #[test]
    fn typing_between_two_colours_does_not_mix_them() {
        let mut text = Rope::from_str("add(1)");
        let span = |start, end, token| Span { start, end, token };
        let mut spans = vec![span(0, 3, Token::Function), span(3, 4, Token::Punctuation)];
        let edit = Change::replace(&text, 3..3, "ed".into()).apply(&mut text);
        shift_spans(&mut spans, &edit);
        let expected = [span(0, 5, Token::Function), span(5, 6, Token::Punctuation)];
        assert_eq!(spans, expected);
    }

    #[test]
    fn a_preview_looks_like_the_real_thing() {
        let source = include_str!("highlighter.rs").repeat(10);
        let text = Rope::from_str(&source);
        let lang = by_name("rust").unwrap_or_else(|| unreachable!());
        let mut highlighter = Highlighter::default();
        let preview = highlighter.preview(lang, &text, 0..4000, GO);
        assert!(!highlighter.knows(ID));
        let real = highlighter.update(ID, lang, &text, &[], 0..4000, GO);
        assert!(highlighter.knows(ID));
        assert_eq!(preview.map(Option::unwrap_or_default), real);
        // Small texts and places far down are not worth it.
        let small = Rope::from_str("fn main() {}");
        assert_eq!(highlighter.preview(lang, &small, 0..12, GO), Ok(None));
        let far = 200_000..204_000;
        assert_eq!(highlighter.preview(lang, &text, far, GO), Ok(None));
    }

    #[test]
    fn incremental_parsing_matches_starting_over() {
        let source = "fn main() {\n    let x = \"text\";\n}\n".repeat(50);
        let rust = by_name("rust").unwrap_or_else(|| unreachable!("rust is known"));
        let mut doc = Document::new(ID, None, Rope::from_str(&source));
        let mut highlighter = Highlighter::default();
        let all = 0..usize::MAX;
        let _ = highlighter.update(ID, rust, &doc.text, &[], all.clone(), GO);
        for (line, insert) in [
            (10, "// note\n"),
            (40, "struct A(u8);\n"),
            (0, "/* a\nb */\n"),
        ] {
            doc.go_to_line(line * 3 + 1);
            doc.edit(&EditOp::Paste(insert.into()));
            let edits = std::mem::take(&mut doc.unparsed);
            let step = highlighter.update(ID, rust, &doc.text, &edits, all.clone(), GO);
            let fresh = Highlighter::default().update(ID, rust, &doc.text, &[], all.clone(), GO);
            assert!(step.is_ok());
            assert_eq!(step, fresh);
        }
    }

    #[test]
    fn detection_and_grammars_agree() {
        let id = detect(Path::new("x.kt"), "");
        assert_eq!(id.map(|l| l.get().id), Some("kotlin"));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(40))]
        /// Even broken code gives ordered spans inside the text.
        #[test]
        fn any_edits_give_well_formed_spans(
            edits in proptest::collection::vec(
                (any::<usize>(), 0usize..6, "[a-z(){}\" \\né/*]{0,5}"), 1..8),
        ) {
            let source = "// hi\nfn main() {\n    let x = \"text\";\n    call(x, 12);\n}\n".repeat(3);
            let rust = by_name("rust").unwrap_or_else(|| unreachable!("rust is known"));
            let mut doc = Document::new(ID, None, Rope::from_str(&source));
            let mut highlighter = Highlighter::default();
            let all = 0..usize::MAX;
            let _ = highlighter.update(ID, rust, &doc.text, &[], all.clone(), GO);
            for (at, len, with) in edits {
                let size = doc.text.len_chars();
                let at = at % (size + 1);
                doc.selection = Selection::new(at, (at + len).min(size));
                doc.edit(&EditOp::Paste(with));
                let spans = std::mem::take(&mut doc.unparsed);
                let step = highlighter.update(ID, rust, &doc.text, &spans, all.clone(), GO);
                let step = step.map_err(|e| TestCaseError::fail(e.to_string()))?;
                let mut end = 0;
                for span in &step {
                    prop_assert!(span.start >= end && span.end > span.start);
                    end = span.end;
                }
                prop_assert!(end <= doc.text.len_bytes());
            }
        }
    }
}
