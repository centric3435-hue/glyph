//! Plain-text search: enumerate and replace matches. Char-offset based,
//! matches never span newlines (multi-line queries are out of scope for
//! the MVP and simply produce no matches).

use crate::buffer::is_word_char;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            whole_word: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match {
    /// 0-based line of the match start.
    pub line: usize,
    /// 0-based column in chars within that line.
    pub col: usize,
    /// Char offset of the match in the whole text.
    pub start: usize,
    /// Length in chars (always within a single line).
    pub len: usize,
}

/// Find every non-overlapping occurrence of `query` in `text`.
/// Case-insensitivity is ASCII-folding, which keeps positions stable.
pub fn find_all(text: &str, query: &str, opts: SearchOptions) -> Vec<Match> {
    let mut out = Vec::new();
    if query.is_empty() || query.contains('\n') {
        return out;
    }
    let q: Vec<char> = query.chars().collect();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let qlen = q.len();

    let mut line = 0usize;
    let mut line_start = 0usize;
    let mut i = 0usize;
    while i + qlen <= n {
        let old_i = i;
        let mut ok = true;
        for (k, &qc) in q.iter().enumerate() {
            let c = chars[i + k].1;
            let hit = if opts.case_sensitive {
                c == qc
            } else {
                c.eq_ignore_ascii_case(&qc)
            };
            if !hit {
                ok = false;
                break;
            }
        }

        if ok && (!opts.whole_word || word_bounded(&chars, i, qlen)) {
            out.push(Match {
                line,
                col: i - line_start,
                start: i,
                len: qlen,
            });
            i += qlen;
        } else {
            i += 1;
        }

        // Advance the line bookkeeping across everything we skipped past.
        for p in old_i..i {
            if chars[p].1 == '\n' {
                line += 1;
                line_start = p + 1;
            }
        }
    }
    out
}

fn word_bounded(chars: &[(usize, char)], start: usize, len: usize) -> bool {
    let before = start
        .checked_sub(1)
        .and_then(|i| chars.get(i))
        .map(|&(_, c)| c);
    let after = chars.get(start + len).map(|&(_, c)| c);
    !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
}

/// Replace every occurrence. Returns the new text and the number of
/// replacements made. An empty query replaces nothing.
pub fn replace_all(
    text: &str,
    query: &str,
    replacement: &str,
    opts: SearchOptions,
) -> (String, usize) {
    let matches = find_all(text, query, opts);
    if matches.is_empty() {
        return (text.to_string(), 0);
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = String::with_capacity(text.len() + replacement.len() * matches.len());
    let mut cursor = 0usize; // char index of the copied prefix
    for m in &matches {
        for &(_, c) in &chars[cursor..m.start] {
            out.push(c);
        }
        out.push_str(replacement);
        cursor = m.start + m.len;
    }
    for &(_, c) in &chars[cursor..] {
        out.push(c);
    }
    (out, matches.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches_of(text: &str, query: &str, opts: SearchOptions) -> Vec<(usize, usize)> {
        find_all(text, query, opts)
            .into_iter()
            .map(|m| (m.start, m.len))
            .collect()
    }

    #[test]
    fn finds_basic_matches_with_line_and_col() {
        let text = "alpha beta\n\nbeta gamma\n";
        let opts = SearchOptions::default();
        let m = find_all(text, "beta", opts);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].line, m[0].col, m[0].start, m[0].len), (0, 6, 6, 4));
        assert_eq!((m[1].line, m[1].col, m[1].start, m[1].len), (2, 0, 12, 4));
    }

    #[test]
    fn case_insensitive_by_default() {
        assert_eq!(
            matches_of("Foo foo FOO", "foo", SearchOptions::default()).len(),
            3
        );
        assert_eq!(
            matches_of(
                "Foo foo FOO",
                "foo",
                SearchOptions {
                    case_sensitive: true,
                    whole_word: false,
                },
            )
            .len(),
            1
        );
    }

    #[test]
    fn whole_word_respects_boundaries() {
        let opts = SearchOptions {
            case_sensitive: false,
            whole_word: true,
        };
        assert_eq!(matches_of("bar barber bar", "bar", opts).len(), 2);
        assert_eq!(matches_of("buffer", "buf", opts).len(), 0);
        assert_eq!(matches_of("a_b c", "b", opts).len(), 0); // _ counts as word char
    }

    #[test]
    fn empty_and_multiline_queries_match_nothing() {
        assert!(matches_of("abc", "", SearchOptions::default()).is_empty());
        assert!(matches_of("abc", "a\nb", SearchOptions::default()).is_empty());
    }

    #[test]
    fn matches_are_non_overlapping_and_sorted() {
        let m = matches_of("aaaa", "aa", SearchOptions::default());
        assert_eq!(m, [(0, 2), (2, 2)]);
    }

    #[test]
    fn replace_all_rewrites_every_occurrence() {
        let (text, count) = replace_all("aXbXc", "X", "-", SearchOptions::default());
        assert_eq!(text, "a-b-c");
        assert_eq!(count, 2);

        let (text, count) = replace_all("no matches here", "zz", "y", SearchOptions::default());
        assert_eq!(text, "no matches here");
        assert_eq!(count, 0);

        let (text, count) = replace_all("one two one", "one", "", SearchOptions::default());
        assert_eq!(text, " two ");
        assert_eq!(count, 2); // empty replacement deletes
    }

    #[test]
    fn replace_respects_options() {
        let opts = SearchOptions {
            case_sensitive: true,
            whole_word: false,
        };
        let (text, count) = replace_all("Bar bar BAR", "bar", "x", opts);
        assert_eq!(text, "Bar x BAR");
        assert_eq!(count, 1);

        let opts = SearchOptions {
            case_sensitive: false,
            whole_word: true,
        };
        let (text, count) = replace_all("cat category", "cat", "dog", opts);
        assert_eq!(text, "dog category");
        assert_eq!(count, 1);
    }
}
