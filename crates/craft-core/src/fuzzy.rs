//! Matching a few typed letters against file paths.

/// Rates how well `query` fits `path`; higher is better, `None` is no match.
///
/// Both must be lower case already. Words separated by spaces are matched
/// on their own, so `view edit` finds `editor_view.rs`.
#[must_use]
pub fn score(query: &str, path: &str) -> Option<i32> {
    let name_at = path.rfind('/').map_or(0, |slash| slash + 1);
    let mut total = 0;
    for word in query.split_whitespace() {
        total += score_word(word, path, name_at)?;
    }
    // Among equals, short paths come first.
    Some(total - i32::try_from(path.len()).unwrap_or(i32::MAX / 2))
}

fn score_word(word: &str, path: &str, name_at: usize) -> Option<i32> {
    let name = &path[name_at..];
    if let Some(at) = name.find(word) {
        let whole = name.len() == word.len() || name[word.len()..].starts_with('.');
        let boundary = at == 0 || is_boundary(name.as_bytes()[at - 1]);
        return Some(match (at, whole, boundary) {
            (0, true, _) => 10_000,
            (0, false, _) => 8_000,
            (_, _, true) => 7_000,
            _ => 6_000,
        });
    }
    if path.contains(word) {
        return Some(4_000);
    }
    let picked = subsequence(word, path)?;
    let mut score = 1_000;
    let mut previous = None;
    for at in picked {
        let after = at.checked_sub(1).map(|i| path.as_bytes()[i]);
        if after.is_none_or(is_boundary) {
            score += 40;
        }
        if previous.is_some_and(|p| p + 1 == at) {
            score += 30;
        }
        if at >= name_at {
            score += 20;
        }
        previous = Some(at);
    }
    Some(score)
}

const fn is_boundary(byte: u8) -> bool {
    matches!(byte, b'/' | b'_' | b'-' | b'.' | b' ')
}

/// Finds the letters of `word` in order, as close to the end as possible.
fn subsequence(word: &str, path: &str) -> Option<Vec<usize>> {
    let mut found = Vec::with_capacity(word.len());
    let mut rest = path;
    for c in word.chars().rev() {
        let at = rest.rfind(c)?;
        found.push(at);
        rest = &rest[..at];
    }
    found.reverse();
    Some(found)
}

/// Byte offsets of the matched characters, for display.
#[must_use]
pub fn positions(query: &str, path: &str) -> Vec<usize> {
    let name_at = path.rfind('/').map_or(0, |slash| slash + 1);
    let mut all = Vec::new();
    for word in query.split_whitespace() {
        let start = path[name_at..]
            .find(word)
            .map(|at| name_at + at)
            .or_else(|| path.find(word));
        match start {
            Some(at) => all.extend(word.char_indices().map(|(i, _)| at + i)),
            None => all.extend(subsequence(word, path).unwrap_or_default()),
        }
    }
    all.sort_unstable();
    all.dedup();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best<'a>(query: &str, paths: &[&'a str]) -> Option<&'a str> {
        let rated = paths
            .iter()
            .filter_map(|p| score(query, p).map(|s| (s, *p)));
        rated.max_by_key(|(s, _)| *s).map(|(_, p)| p)
    }

    #[test]
    fn prefers_what_people_mean() {
        let paths = [
            "src/main.rs",
            "src/domain/remains.txt",
            "crates/ui/src/editor_view.rs",
            "crates/ui/src/tree_view.rs",
            "docs/tree/readme.md",
        ];
        assert_eq!(best("main", &paths), Some("src/main.rs"));
        assert_eq!(best("tree", &paths), Some("crates/ui/src/tree_view.rs"));
        assert_eq!(best("evw", &paths), Some("crates/ui/src/editor_view.rs"));
        assert_eq!(
            best("view edit", &paths),
            Some("crates/ui/src/editor_view.rs")
        );
        assert_eq!(best("zzz", &paths), None);
        assert!(score("", "anything").is_some());
    }

    #[test]
    fn positions_point_at_the_letters() {
        assert_eq!(positions("mn", "src/main.rs"), [4, 7]);
        assert_eq!(positions("main", "src/main.rs"), [4, 5, 6, 7]);
        assert_eq!(positions("é", "a/é.txt"), [2]);
        assert!(positions("x", "abc").is_empty());
    }
}
