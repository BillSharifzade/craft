//! Any text in any language gets spans that are in order, apart from each
//! other and on character boundaries, also after an edit.
#![no_main]

use craft_core::{DocId, Document, EditOp, Metrics, Motion, Rope};
use craft_syntax::registry::{LANGUAGES, by_name};
use craft_syntax::{Highlighter, Span, shift_spans};
use libfuzzer_sys::fuzz_target;

thread_local! {
    // Grammars are slow to prepare, so they are kept, as in the program.
    static HIGHLIGHTER: std::cell::RefCell<Highlighter> = std::cell::RefCell::default();
}

fn check(spans: &[Span], text: &Rope) {
    let mut at = 0;
    for span in spans {
        assert!(at <= span.start && span.start < span.end, "{spans:?}");
        assert!(span.end <= text.len_bytes(), "{spans:?}");
        for byte in [span.start, span.end] {
            assert_eq!(text.char_to_byte(text.byte_to_char(byte)), byte);
        }
        at = span.end;
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((&[lang, place, view, op], rest)) = data.split_first_chunk() else {
        return;
    };
    let Ok(source) = std::str::from_utf8(rest) else {
        return;
    };
    let lang = &LANGUAGES[usize::from(lang) % LANGUAGES.len()];
    let Some(lang) = by_name(lang.id) else {
        unreachable!("every language has a name");
    };
    HIGHLIGHTER.with_borrow_mut(|highlighter| {
        let id = DocId(1);
        highlighter.close(id);
        let mut doc = Document::new(id, None, Rope::from_str(source));
        let from = usize::from(view) * doc.text.len_bytes() / 255;
        let visible = from..from + 2000;
        let Ok(mut spans) =
            highlighter.update(id, lang, &doc.text, &[], visible.clone(), &|| false)
        else {
            unreachable!("nothing cancels it");
        };
        check(&spans, &doc.text);

        let metrics = Metrics {
            tab: 4,
            wrap: None,
            page: 10,
        };
        let at = usize::from(place) * doc.text.len_chars() / 255;
        doc.move_cursor(Motion::To(at), false, &metrics);
        doc.move_cursor(Motion::WordRight, op & 1 == 0, &metrics);
        let insert = ["\"", "/*", "{\n", "é", "", "<script>", "```rust\n", "'"];
        doc.edit(&EditOp::Paste(
            insert[usize::from(op >> 1) % insert.len()].into(),
        ));
        let edits = std::mem::take(&mut doc.unparsed);
        // What is on screen until the new colours are there.
        edits.iter().for_each(|edit| shift_spans(&mut spans, edit));
        check(&spans, &doc.text);
        let Ok(spans) = highlighter.update(id, lang, &doc.text, &edits, visible, &|| false) else {
            unreachable!("nothing cancels it");
        };
        check(&spans, &doc.text);
    });
});
