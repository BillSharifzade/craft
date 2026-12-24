//! The hot paths on their own, to find out where time goes.
//!
//! `cargo bench --bench micro` compares every result with the last run.

#[path = "../tests/support/mod.rs"]
#[allow(dead_code)] // The tests use the rest of it.
mod support;

use std::hint::black_box;
use std::sync::atomic::AtomicBool;

use craft_core::search::{Query, all_in};
use craft_core::{DocId, Document, EditOp, Rope};
use craft_fs::load::decode;
use craft_fs::tree::{FileTree, NodeId, list};
use craft_syntax::Highlighter;
use craft_syntax::registry::by_name;
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use support::Craft;

static GO: AtomicBool = AtomicBool::new(false);

/// About 1 MB of Rust.
fn source() -> String {
    let file = include_str!("../crates/craft/src/app/docs.rs");
    file.repeat((1 << 20) / file.len() + 1)
}

fn text(c: &mut Criterion) {
    let source = source();
    c.bench_function("decode 1 MB", |b| {
        b.iter(|| decode(black_box(source.as_bytes()), &GO).map(|d| d.longest_line));
    });
    let mut doc = Document::new(DocId(1), None, Rope::from_str(&source));
    doc.go_to_line(10_000);
    c.bench_function("type a letter in 1 MB", |b| {
        b.iter(|| {
            doc.edit(&EditOp::Insert("x".into()));
            doc.unparsed.clear();
        });
    });
    let rope = Rope::from_str(&source);
    let query = Query::new("self.").unwrap_or_else(|| unreachable!("it is not empty"));
    c.bench_function("find all matches in 1 MB", |b| {
        let mut hits = Vec::new();
        b.iter(|| {
            hits.clear();
            all_in(&rope, &query, 0..rope.len_chars(), &|| false, &mut hits);
            hits.len()
        });
    });
}

fn colours(c: &mut Criterion) {
    let rust = by_name("rust").unwrap_or_else(|| unreachable!("rust is known"));
    let mut doc = Document::new(DocId(1), None, Rope::from_str(&source()));
    doc.go_to_line(10_000);
    let at = doc.text.char_to_byte(doc.selection.head);
    let visible = at..at + 4000;
    let mut highlighter = Highlighter::default();
    let mut update = |doc: &mut Document| {
        let edits = std::mem::take(&mut doc.unparsed);
        highlighter
            .update(doc.id, rust, &doc.text, &edits, visible.clone(), &|| false)
            .map(|spans| spans.len())
    };
    let _ = update(&mut doc);
    c.bench_function("colours after a letter in 1 MB", |b| {
        b.iter(|| {
            doc.edit(&EditOp::Insert("x".into()));
            update(&mut doc)
        });
    });
}

fn frame(c: &mut Criterion) {
    let file = include_str!("../crates/craft/src/app/docs.rs");
    let mut craft = Craft::new(&[("docs.rs", file)], "docs.rs")
        .unwrap_or_else(|e| unreachable!("the project opens: {e}"));
    craft.resize(200, 50);
    let mut buffer = Buffer::empty(Rect::new(0, 0, 200, 50));
    c.bench_function("draw a frame of 200 by 50", |b| {
        b.iter(|| {
            craft.app.prepare();
            craft.app.draw(&mut buffer)
        });
    });
}

fn folder(c: &mut Criterion) {
    let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
    for n in 0..100_000 {
        let _ = std::fs::File::create(dir.path().join(format!("file-{n:06}")));
    }
    c.bench_function("list 100,000 entries", |b| {
        b.iter(|| list(dir.path(), &GO).map(|entries| entries.len()));
    });
    let entries = list(dir.path(), &GO).unwrap_or_default();
    let mut tree = FileTree::new(dir.path().to_path_buf(), false);
    let root: NodeId = tree.root();
    tree.set_children(root, entries.clone());
    let mut without = false;
    c.bench_function("show a change among 100,000 entries", |b| {
        b.iter_batched(
            || {
                without = !without;
                let mut entries = entries.clone();
                if without {
                    entries.remove(50_000);
                }
                entries
            },
            |entries| tree.set_children(root, entries),
            BatchSize::LargeInput,
        );
    });
}

criterion_group!(benches, text, colours, frame, folder);
criterion_main!(benches);
