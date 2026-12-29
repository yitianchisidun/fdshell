//! Local substring filters. Callers normalize the query once per search.
/// Avoid allocating a lowercase copy of each ASCII identifier. Long needles
/// use str::contains, keeping the byte-window comparison bounded.
pub(crate) fn contains(text: &str, lower: &str) -> bool {
    if lower.is_empty() {
        return true;
    }
    if text.is_ascii() {
        if lower.len() > text.len() || !lower.is_ascii() {
            return false;
        }
        // Most identifiers already match the normalized spelling. Avoid
        // a per-window comparison when neither side needs case folding.
        if text.contains(lower) {
            return true;
        }
        if !text.as_bytes().iter().any(u8::is_ascii_uppercase) {
            return false;
        }
        if lower.len() > 24 {
            return text.to_ascii_lowercase().contains(lower);
        }

        return text
            .as_bytes()
            .windows(lower.len())
            .any(|window| window.eq_ignore_ascii_case(lower.as_bytes()));
    }
    text.to_lowercase().contains(lower)
}

/// Matches arrive in ascending order. Extend each context window only
/// past the last emitted line so that nearby hits cannot duplicate rows.
pub(crate) fn add_context(hits: &mut Vec<usize>, i: usize, len: usize, radius: usize) {
    let start = i
        .saturating_sub(radius)
        .max(hits.last().map_or(0, |n| n + 1));
    hits.extend(start..(i + radius + 1).min(len));
}

pub(crate) fn matching_rows<'a>(
    rows: &'a [Vec<String>],
    query: &str,
    field: Option<usize>,
) -> impl Iterator<Item = usize> + 'a {
    let term = query.trim().to_lowercase();
    rows.iter().enumerate().filter_map(move |(index, row)| {
        let matches = term.is_empty()
            || match field {
                Some(column) => row.get(column).is_some_and(|s| contains(s, &term)),
                None => row.iter().any(|s| contains(s, &term)),
            };
        matches.then_some(index)
    })
}

/// Belongs to one immutable result page. The owner resets it on replacement
/// or in-place edits, even if the new data has the same dimensions.
#[derive(Default)]
pub(crate) struct Rows<K = Option<usize>> {
    key: Option<(String, K)>,
    hits: Vec<usize>,
}
impl<K: PartialEq> Rows<K> {
    pub fn update(&mut self, term: &str, field: K, fill: impl FnOnce(&mut Vec<usize>)) -> bool {
        if self
            .key
            .as_ref()
            .is_some_and(|(q, col)| q == term && *col == field)
        {
            return false;
        }
        self.hits.clear();
        fill(&mut self.hits);
        self.key = Some((term.to_owned(), field));
        true
    }
    pub fn indices(&self) -> &[usize] {
        &self.hits
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_frames_do_not_rescan_a_page() {
        let mut rows = Rows::default();
        assert!(rows.update("", None, |v| v.extend([0, 1])));
        let mut calls = 0;
        for _ in 0..1000 {
            assert!(!rows.update("", None, |_| calls += 1));
        }
        assert_eq!(calls, 0);
        assert_eq!(rows.indices(), [0, 1]);
        assert!(rows.update("", Some(0), |v| v.push(1)));
        assert_eq!(rows.indices(), [1]);
        assert!(rows.update("x", Some(0), |_| {}));
        assert!(rows.indices().is_empty());
    }
    #[test]
    fn local_filters_preserve_case_and_column_semantics() {
        for value in [
            "Alpha.BETA",
            "Österreich",
            "İ",
            "目录_服务",
            "",
            "a very long key that goes through the fallback",
        ] {
            for term in [
                "",
                "beta",
                "目录",
                "ö",
                "i",
                "a very long key that goes through the fallback",
            ] {
                assert_eq!(contains(value, term), value.to_lowercase().contains(term));
            }
        }
        let rows = vec![vec!["aa".into(), "Bee".into()], vec!["bee".into()]];
        assert_eq!(
            matching_rows(&rows, " BEE ", None).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(
            matching_rows(&rows, "bee", Some(1)).collect::<Vec<_>>(),
            [0]
        );
        assert_eq!(matching_rows(&rows, "bee", Some(99)).count(), 0);
    }
}
