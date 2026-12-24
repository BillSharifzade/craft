//! Literal text search over a rope.

use std::ops::{ControlFlow, Range};

use ropey::Rope;

use crate::edit::{Change, merge};

/// Chars looked at in one step; also how often a search checks for cancel.
const WINDOW: usize = 64 * 1024;

/// What to look for. Case only matters when the query has a capital letter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    needle: String,
    folded: Vec<char>,
    fold: bool,
}

fn fold_char(c: char) -> char {
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    let mut lower = c.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(single), None) => single,
        // Letters that grow when lowered stay as they are, so char
        // positions keep lining up.
        _ => c,
    }
}

impl Query {
    #[must_use]
    pub fn new(needle: &str) -> Option<Self> {
        (!needle.is_empty()).then(|| Self {
            needle: needle.to_owned(),
            folded: needle.chars().map(fold_char).collect(),
            fold: !needle.chars().any(char::is_uppercase),
        })
    }

    #[must_use]
    pub fn len_chars(&self) -> usize {
        self.folded.len()
    }

    /// Reports the char offset of every separate match in `hay`.
    fn each_match(&self, hay: &str, mut found: impl FnMut(usize) -> ControlFlow<()>) {
        if !self.fold || (hay.is_ascii() && self.needle.is_ascii()) {
            let lowered;
            let hay = if self.fold {
                lowered = hay.to_ascii_lowercase();
                &lowered
            } else {
                hay
            };
            let ascii = hay.is_ascii();
            let (mut chars, mut counted) = (0, 0);
            for (byte, _) in hay.match_indices(&self.needle) {
                chars += if ascii {
                    byte - counted
                } else {
                    hay[counted..byte].chars().count()
                };
                counted = byte;
                if found(chars).is_break() {
                    return;
                }
            }
            return;
        }
        let hay: Vec<char> = hay.chars().map(fold_char).collect();
        let len = self.folded.len();
        let mut at = 0;
        while at + len <= hay.len() {
            if hay[at] == self.folded[0] && hay[at..at + len] == self.folded[..] {
                if found(at).is_break() {
                    return;
                }
                at += len;
            } else {
                at += 1;
            }
        }
    }
}

fn read(text: &Rope, range: Range<usize>, out: &mut String) {
    out.clear();
    text.slice(range).chunks().for_each(|c| out.push_str(c));
}

/// Finds the first match that starts in `range`.
#[must_use]
pub fn first_in(
    text: &Rope,
    query: &Query,
    range: Range<usize>,
    cancelled: &dyn Fn() -> bool,
) -> Option<usize> {
    let mut hay = String::new();
    let mut start = range.start;
    while start < range.end && !cancelled() {
        let stop = (start + WINDOW).min(range.end);
        read(
            text,
            start..(stop + query.len_chars() - 1).min(text.len_chars()),
            &mut hay,
        );
        let mut hit = None;
        query.each_match(&hay, |at| {
            hit = Some(start + at);
            ControlFlow::Break(())
        });
        if hit.is_some() {
            return hit;
        }
        start = stop;
    }
    None
}

/// Finds the last match that starts in `range`.
#[must_use]
pub fn last_in(
    text: &Rope,
    query: &Query,
    range: Range<usize>,
    cancelled: &dyn Fn() -> bool,
) -> Option<usize> {
    let mut hay = String::new();
    let mut stop = range.end;
    while stop > range.start && !cancelled() {
        let start = stop.saturating_sub(WINDOW).max(range.start);
        read(
            text,
            start..(stop + query.len_chars() - 1).min(text.len_chars()),
            &mut hay,
        );
        let mut hit = None;
        query.each_match(&hay, |at| {
            if start + at < stop {
                hit = Some(start + at);
            }
            ControlFlow::Continue(())
        });
        if hit.is_some() {
            return hit;
        }
        stop = start;
    }
    None
}

/// Finds the next match from `from` on, wrapping around the end.
#[must_use]
pub fn next(
    text: &Rope,
    query: &Query,
    from: usize,
    cancelled: &dyn Fn() -> bool,
) -> Option<usize> {
    let len = text.len_chars();
    let from = from.min(len);
    first_in(text, query, from..len, cancelled)
        .or_else(|| first_in(text, query, 0..from, cancelled))
}

/// Finds the match before `before`, wrapping around the start.
#[must_use]
pub fn previous(
    text: &Rope,
    query: &Query,
    before: usize,
    cancelled: &dyn Fn() -> bool,
) -> Option<usize> {
    let len = text.len_chars();
    let before = before.min(len);
    last_in(text, query, 0..before, cancelled)
        .or_else(|| last_in(text, query, before..len, cancelled))
}

/// Appends the start of every separate match in `range` to `out`.
pub fn all_in(
    text: &Rope,
    query: &Query,
    range: Range<usize>,
    cancelled: &dyn Fn() -> bool,
    out: &mut Vec<usize>,
) {
    let mut hay = String::new();
    let mut start = range.start;
    while start < range.end && !cancelled() {
        let stop = (start + WINDOW).min(range.end);
        read(
            text,
            start..(stop + query.len_chars() - 1).min(text.len_chars()),
            &mut hay,
        );
        let mut resume = stop;
        query.each_match(&hay, |at| {
            let at = start + at;
            if at >= stop {
                return ControlFlow::Break(());
            }
            out.push(at);
            resume = resume.max(at + query.len_chars());
            ControlFlow::Continue(())
        });
        start = resume;
    }
}

/// Prepares replacing every match; returns the change and the match count.
#[must_use]
pub fn replace_all(
    text: &Rope,
    query: &Query,
    with: &str,
    cancelled: &dyn Fn() -> bool,
) -> Option<(Change, usize)> {
    let mut found = Vec::new();
    all_in(text, query, 0..text.len_chars(), cancelled, &mut found);
    if found.is_empty() || cancelled() {
        return None;
    }
    let edits: Vec<_> = found
        .iter()
        .map(|at| (*at, query.len_chars(), with.to_owned()))
        .collect();
    Some((merge(text, &edits), found.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const GO: &dyn Fn() -> bool = &|| false;

    fn query(s: &str) -> Query {
        Query::new(s).unwrap_or_else(|| unreachable!("tests never use an empty query"))
    }

    #[test]
    fn case_follows_the_query() {
        let text = Rope::from_str("Foo foo ƏLİ əli");
        assert_eq!(next(&text, &query("foo"), 0, GO), Some(0));
        assert_eq!(next(&text, &query("Foo"), 1, GO), Some(0));
        assert_eq!(next(&text, &query("əl"), 0, GO), Some(8));
        assert_eq!(next(&text, &query("zzz"), 0, GO), None);
    }

    #[test]
    fn wraps_both_ways() {
        let text = Rope::from_str("x a x a x");
        assert_eq!(next(&text, &query("x"), 1, GO), Some(4));
        assert_eq!(next(&text, &query("a"), 7, GO), Some(2));
        assert_eq!(previous(&text, &query("x"), 4, GO), Some(0));
        assert_eq!(previous(&text, &query("x"), 0, GO), Some(8));
    }

    #[test]
    fn finds_matches_across_windows() {
        let mut source = "é".repeat(WINDOW - 2);
        source.push_str("needle");
        source.push_str(&"-".repeat(WINDOW));
        let text = Rope::from_str(&source);
        assert_eq!(next(&text, &query("needle"), 0, GO), Some(WINDOW - 2));
        assert_eq!(
            previous(&text, &query("needle"), text.len_chars(), GO),
            Some(WINDOW - 2)
        );
    }

    #[test]
    fn replaces_everything_in_one_change() {
        let mut text = Rope::from_str("aXbXc");
        let Some((change, count)) = replace_all(&text, &query("X"), "--", GO) else {
            unreachable!("there are matches");
        };
        change.apply(&mut text);
        assert_eq!((text.to_string().as_str(), count), ("a--b--c", 2));
        assert!(replace_all(&text, &query("X"), "", GO).is_none());
    }

    proptest! {
        #[test]
        fn agrees_with_std(hay in "[abAB é\\n]{0,80}", needle in "[abé]{1,3}", from in 0usize..80) {
            let text = Rope::from_str(&hay);
            let lower = hay.to_lowercase();
            let expected: Vec<usize> = lower
                .match_indices(&needle)
                .map(|(b, _)| lower[..b].chars().count())
                .collect();
            let mut found = Vec::new();
            all_in(&text, &query(&needle), 0..text.len_chars(), GO, &mut found);
            prop_assert_eq!(&found, &expected);
            let hit = next(&text, &query(&needle), from, GO);
            prop_assert_eq!(hit.is_some(), !expected.is_empty());
        }
    }
}
