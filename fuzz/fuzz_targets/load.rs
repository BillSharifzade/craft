//! Any bytes are either refused or come back unchanged, also after editing
//! and undoing. The first bytes choose what is done to the text.
#![no_main]

use std::sync::atomic::AtomicBool;

use craft_core::{DocId, Document, EditOp, Metrics, Motion};
use craft_fs::load::{decode, encode};
use libfuzzer_sys::fuzz_target;

static GO: AtomicBool = AtomicBool::new(false);

fuzz_target!(|data: &[u8]| {
    let Some((steps, bytes)) = data.split_at_checked(8) else {
        return;
    };
    let Ok(decoded) = decode(bytes, &GO) else {
        return;
    };
    let format = decoded.format;
    let same = |doc: &Document| {
        let mut out = Vec::new();
        assert!(encode(&doc.text, format, &mut out).is_ok());
        assert_eq!(out, bytes, "{format:?}");
    };
    let mut doc = Document::new(DocId(1), None, decoded.text);
    doc.format = format;
    same(&doc);

    let metrics = Metrics {
        tab: 4,
        wrap: (steps[0] % 2 == 0).then_some(usize::from(steps[0] % 40) + 1),
        page: 10,
    };
    let len = doc.text.len_chars();
    doc.move_cursor(
        Motion::To(usize::from(steps[1]) * len / 255),
        false,
        &metrics,
    );
    for step in &steps[2..] {
        let motion = match step % 13 {
            0 => Motion::Left,
            1 => Motion::Right,
            2 => Motion::WordLeft,
            3 => Motion::WordRight,
            4 => Motion::Up,
            5 => Motion::Down,
            6 => Motion::PageUp,
            7 => Motion::PageDown,
            8 => Motion::LineStart,
            9 => Motion::LineEnd,
            10 => Motion::TextStart,
            11 => Motion::TextEnd,
            _ => Motion::To(len / 2),
        };
        doc.move_cursor(motion, step & 0x80 != 0, &metrics);
        assert!(doc.selection.head <= doc.text.len_chars());
        match step >> 4 & 7 {
            0 => drop(doc.edit(&EditOp::Insert("(".into()))),
            1 => drop(doc.edit(&EditOp::Paste("a\r\nb\n".into()))),
            2 => drop(doc.edit(&EditOp::Newline)),
            3 => drop(doc.edit(&EditOp::DeleteLeft)),
            4 => drop(doc.edit(&EditOp::DeleteWordRight)),
            5 => drop(doc.edit(&EditOp::Indent)),
            6 => drop(doc.edit(&EditOp::Unindent)),
            _ => drop(doc.edit(&EditOp::ToggleComment {
                line: Some("//"),
                block: None,
            })),
        }
        let _ = doc.cursor_line_col(4);
    }
    let edited = doc.text.clone();
    while doc.undo() {}
    same(&doc);
    while doc.redo() {}
    assert_eq!(doc.text, edited);
});
