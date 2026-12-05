//! Finding text in a buffer: plain or regex queries, case-sensitive or
//! not, and the replacements for what was found. Free of GPUI.
//!
//! Every query, plain ones included, runs through the `regex` crate: it
//! folds case Unicode-aware and only ever reports byte offsets on char
//! boundaries, so matches can go straight into the buffer.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

/// What the user typed into the find bar, with its options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub case_sensitive: bool,
    /// `text` is a regular expression; replacements may use `$1`, `${name}`.
    pub regex: bool,
}

impl Query {
    /// The query ready to run; `Ok(None)` if there is nothing to look for.
    pub fn compile(&self) -> Result<Option<Matcher>, regex::Error> {
        if self.text.is_empty() {
            return Ok(None);
        }
        let pattern = if self.regex {
            self.text.clone()
        } else {
            regex::escape(&self.text)
        };
        let regex = RegexBuilder::new(&pattern)
            .case_insensitive(!self.case_sensitive)
            // `^` and `$` match at line starts and ends, as in other editors.
            .multi_line(true)
            .build()?;
        Ok(Some(Matcher {
            regex,
            expand: self.regex,
        }))
    }
}

/// A compiled [`Query`].
///
/// Empty matches (`^`, `x*`) are skipped everywhere: there is nothing to
/// highlight, and replacing them would insert text at every position.
#[derive(Clone, Debug)]
pub struct Matcher {
    regex: Regex,
    /// Replacements expand `$` references to capture groups.
    expand: bool,
}

impl Matcher {
    /// All matches in `text`, in order, never overlapping.
    pub fn find_all(&self, text: &str) -> Vec<Range<usize>> {
        self.regex
            .find_iter(text)
            .map(|m| m.range())
            .filter(|range| !range.is_empty())
            .collect()
    }

    /// The text that replaces the match at `range`, or `None` if `range`
    /// is not (any more) a match in `text`.
    pub fn replacement_for(
        &self,
        text: &str,
        range: &Range<usize>,
        replacement: &str,
    ) -> Option<String> {
        let captures = self.regex.captures_at(text, range.start)?;
        (captures.get_match().range() == *range).then(|| self.expand(&captures, replacement))
    }

    /// Every match in `text` with the text that replaces it.
    pub fn replace_all(&self, text: &str, replacement: &str) -> Vec<(Range<usize>, String)> {
        self.regex
            .captures_iter(text)
            .map(|captures| {
                let range = captures.get_match().range();
                (range, self.expand(&captures, replacement))
            })
            .filter(|(range, _)| !range.is_empty())
            .collect()
    }

    fn expand(&self, captures: &regex::Captures<'_>, replacement: &str) -> String {
        if self.expand {
            let mut expanded = String::new();
            captures.expand(replacement, &mut expanded);
            expanded
        } else {
            replacement.to_string()
        }
    }
}

/// The match at or after `offset`, wrapping around to the first one.
pub fn nearest(matches: &[Range<usize>], offset: usize) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let ix = matches.partition_point(|m| m.start < offset);
    Some(if ix == matches.len() { 0 } else { ix })
}

/// The match to go to from `selection`: the one after it if it is a match
/// itself, else the first one at or after it. Wraps around.
pub fn next(matches: &[Range<usize>], selection: &Range<usize>) -> Option<usize> {
    match position(matches, selection) {
        Some(ix) => Some((ix + 1) % matches.len()),
        None => nearest(matches, selection.start),
    }
}

/// Like [`next`], backwards: the match before `selection`.
pub fn previous(matches: &[Range<usize>], selection: &Range<usize>) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    let ix = match position(matches, selection) {
        Some(ix) => ix,
        None => matches.partition_point(|m| m.start < selection.start),
    };
    Some(ix.checked_sub(1).unwrap_or(matches.len() - 1))
}

/// Index of the match that is exactly `range`.
pub fn position(matches: &[Range<usize>], range: &Range<usize>) -> Option<usize> {
    matches
        .binary_search_by_key(&range.start, |m| m.start)
        .ok()
        .filter(|&ix| matches[ix] == *range)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> Query {
        Query {
            text: text.to_string(),
            ..Query::default()
        }
    }

    fn find(query: &Query, text: &str) -> Vec<Range<usize>> {
        query.compile().unwrap().unwrap().find_all(text)
    }

    #[test]
    fn empty_query_finds_nothing() {
        assert!(query("").compile().unwrap().is_none());
    }

    #[test]
    fn plain_text_is_not_a_pattern() {
        assert_eq!(find(&query("a.c"), "abc a.c"), vec![4..7]);
        assert_eq!(find(&query("(x"), "(x"), vec![0..2]);
    }

    #[test]
    fn case_insensitive_by_default() {
        assert_eq!(find(&query("ab"), "ab AB aB"), vec![0..2, 3..5, 6..8]);
        let sensitive = Query {
            case_sensitive: true,
            ..query("ab")
        };
        assert_eq!(find(&sensitive, "ab AB aB"), vec![0..2]);
    }

    #[test]
    fn matches_lie_on_char_boundaries() {
        // Case folding across multi-byte characters: Ä/ä are 2 bytes each,
        // the emoji 4.
        let text = "Ärger 😀 ärger ÄRGER";
        let matches = find(&query("ärger"), text);
        assert_eq!(matches.len(), 3);
        for m in &matches {
            assert!(text.is_char_boundary(m.start) && text.is_char_boundary(m.end));
            assert!(text[m.clone()].to_lowercase() == "ärger");
        }
        assert_eq!(find(&query("😀"), text), vec![7..11]);
    }

    #[test]
    fn regex_queries_and_line_anchors() {
        let regex = Query {
            regex: true,
            ..query(r"^\w+")
        };
        assert_eq!(find(&regex, "one two\nthree"), vec![0..3, 8..13]);
    }

    #[test]
    fn invalid_regex_is_an_error() {
        let regex = Query {
            regex: true,
            ..query("(")
        };
        assert!(regex.compile().is_err());
    }

    #[test]
    fn empty_matches_are_skipped() {
        let regex = Query {
            regex: true,
            ..query("x*")
        };
        let matcher = regex.compile().unwrap().unwrap();
        assert_eq!(matcher.find_all("axxb"), vec![1..3]);
        assert_eq!(
            matcher.replace_all("axxb", "y"),
            vec![(1..3, "y".to_string())]
        );
    }

    #[test]
    fn regex_replacements_expand_captures() {
        let regex = Query {
            regex: true,
            ..query(r"(\w+)@(\w+)")
        };
        let matcher = regex.compile().unwrap().unwrap();
        let text = "a@b c@d";
        assert_eq!(
            matcher.replace_all(text, "$2@$1"),
            vec![(0..3, "b@a".to_string()), (4..7, "d@c".to_string())]
        );
        assert_eq!(
            matcher.replacement_for(text, &(4..7), "${2}!"),
            Some("d!".to_string())
        );
        assert_eq!(matcher.replacement_for(text, &(1..3), "x"), None);
    }

    /// Pinned on purpose: `$1a` names a group "1a", which doesn't exist
    /// and expands to nothing (the regex crate's rule; the find bar's
    /// tooltip points to `${1}a`). Changing this means writing our own
    /// expander.
    #[test]
    fn letters_after_a_group_number_need_braces() {
        let regex = Query {
            regex: true,
            ..query(r"(\d)")
        };
        let matcher = regex.compile().unwrap().unwrap();
        assert_eq!(
            matcher.replacement_for("7", &(0..1), "$1a"),
            Some(String::new())
        );
        assert_eq!(
            matcher.replacement_for("7", &(0..1), "${1}a"),
            Some("7a".to_string())
        );
        assert_eq!(
            matcher.replacement_for("7", &(0..1), "$1 a"),
            Some("7 a".to_string())
        );
    }

    #[test]
    fn plain_replacements_are_literal() {
        let matcher = query("a").compile().unwrap().unwrap();
        assert_eq!(
            matcher.replacement_for("a", &(0..1), "$1"),
            Some("$1".to_string())
        );
    }

    #[test]
    fn navigation_wraps_around() {
        let matches = [2..4, 6..8, 10..12];
        assert_eq!(nearest(&matches, 0), Some(0));
        assert_eq!(nearest(&matches, 5), Some(1));
        assert_eq!(nearest(&matches, 11), Some(0));
        assert_eq!(nearest(&[], 0), None);

        // From a selected match to its neighbours.
        assert_eq!(next(&matches, &(6..8)), Some(2));
        assert_eq!(next(&matches, &(10..12)), Some(0));
        assert_eq!(previous(&matches, &(6..8)), Some(0));
        assert_eq!(previous(&matches, &(2..4)), Some(2));

        // From a plain cursor to the closest match in that direction.
        assert_eq!(next(&matches, &(5..5)), Some(1));
        assert_eq!(previous(&matches, &(5..5)), Some(0));
        assert_eq!(previous(&matches, &(0..0)), Some(2));
        assert_eq!(next(&matches, &(6..6)), Some(1));
        assert_eq!(previous(&[], &(0..0)), None);
    }
}
