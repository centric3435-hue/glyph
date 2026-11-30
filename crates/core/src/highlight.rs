//! Syntax highlighting via tree-sitter, using each grammar crate's
//! official upstream highlight query. Grammar-accurate, full-document,
//! char-offset spans. The app runs this on a background thread.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lang {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    Json,
    Html,
    Css,
    Java,
    C,
    Cpp,
}

pub const ALL_LANGS: [Lang; 11] = [
    Lang::Rust,
    Lang::Python,
    Lang::JavaScript,
    Lang::TypeScript,
    Lang::Tsx,
    Lang::Json,
    Lang::Html,
    Lang::Css,
    Lang::Java,
    Lang::C,
    Lang::Cpp,
];

/// The styles glyph colors. Everything else renders as normal text —
/// variable identifiers stay the base color, which keeps the page calm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Normal,
    Keyword,
    Str,
    Comment,
    Number,
    Function,
    Type,
    Constant,
    Property,
}

/// A colored range, in char offsets over the whole document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: Style,
}

pub fn lang_for_path(path: &Path) -> Option<Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "rs" => Some(Lang::Rust),
        "py" | "pyi" => Some(Lang::Python),
        "js" | "mjs" | "cjs" | "jsx" => Some(Lang::JavaScript),
        "ts" | "mts" | "cts" => Some(Lang::TypeScript),
        "tsx" => Some(Lang::Tsx),
        "json" | "jsonc" => Some(Lang::Json),
        "html" | "htm" => Some(Lang::Html),
        "css" => Some(Lang::Css),
        "java" => Some(Lang::Java),
        "c" => Some(Lang::C),
        // C++ is a practical superset for headers and keeps class/template
        // headers colored correctly.
        "h" | "hh" | "hpp" | "hxx" | "cc" | "cpp" | "cxx" | "ino" => Some(Lang::Cpp),
        _ => None,
    }
}

pub(crate) fn language_of(lang: Lang) -> tree_sitter::Language {
    match lang {
        Lang::Rust => tree_sitter_rust::LANGUAGE.into(),
        Lang::Python => tree_sitter_python::LANGUAGE.into(),
        Lang::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        Lang::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Lang::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Lang::Json => tree_sitter_json::LANGUAGE.into(),
        Lang::Html => tree_sitter_html::LANGUAGE.into(),
        Lang::Css => tree_sitter_css::LANGUAGE.into(),
        Lang::Java => tree_sitter_java::LANGUAGE.into(),
        Lang::C => tree_sitter_c::LANGUAGE.into(),
        Lang::Cpp => tree_sitter_cpp::LANGUAGE.into(),
    }
}

/// The official upstream highlight queries shipped with each grammar.
fn query_of(lang: Lang) -> Cow<'static, str> {
    match lang {
        Lang::Rust => Cow::Borrowed(tree_sitter_rust::HIGHLIGHTS_QUERY),
        Lang::Python => Cow::Borrowed(tree_sitter_python::HIGHLIGHTS_QUERY),
        Lang::JavaScript => Cow::Borrowed(tree_sitter_javascript::HIGHLIGHT_QUERY),
        Lang::TypeScript | Lang::Tsx => Cow::Borrowed(tree_sitter_typescript::HIGHLIGHTS_QUERY),
        Lang::Json => Cow::Borrowed(tree_sitter_json::HIGHLIGHTS_QUERY),
        Lang::Html => Cow::Borrowed(tree_sitter_html::HIGHLIGHTS_QUERY),
        Lang::Css => Cow::Borrowed(tree_sitter_css::HIGHLIGHTS_QUERY),
        Lang::Java => Cow::Borrowed(tree_sitter_java::HIGHLIGHTS_QUERY),
        Lang::C => Cow::Borrowed(tree_sitter_c::HIGHLIGHT_QUERY),
        // The C++ query only adds C++-specific constructs; the C query gives
        // it the shared keywords, strings, numbers and comments.
        Lang::Cpp => Cow::Owned(format!(
            "{}\n{}",
            tree_sitter_c::HIGHLIGHT_QUERY,
            tree_sitter_cpp::HIGHLIGHT_QUERY
        )),
    }
}

/// Names the highlighter may emit; anything unrecognized is ignored.
const RECOGNIZED: &[&str] = &[
    "keyword",
    "string",
    "comment",
    "number",
    "function",
    "type",
    "constant",
    "property",
    "escape",
    "builtin",
    "constructor",
    "attribute",
    "tag",
    "operator",
    "punctuation",
    "variable",
    "label",
    "include",
    "annotation",
    "delimiter",
    "function.special",
    "variable.builtin",
];

fn style_of_capture(name: &str) -> Style {
    let base = name.split('.').next().unwrap_or(name);
    match base {
        "keyword" => Style::Keyword,
        "string" | "escape" => Style::Str,
        "comment" => Style::Comment,
        "number" => Style::Number,
        "function" => Style::Function,
        "type" | "constructor" => Style::Type,
        "tag" => Style::Function,
        "constant" | "builtin" => Style::Constant,
        "property" | "attribute" => Style::Property,
        _ => Style::Normal,
    }
}

/// One per thread; holds the highlighter and lazily built language configs.
pub struct HighlightEngine {
    highlighter: Highlighter,
    configs: HashMap<Lang, Option<std::sync::Arc<HighlightConfiguration>>>,
}

impl Default for HighlightEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl HighlightEngine {
    pub fn new() -> Self {
        Self {
            highlighter: Highlighter::new(),
            configs: HashMap::new(),
        }
    }

    fn config_for(&mut self, lang: Lang) -> Option<std::sync::Arc<HighlightConfiguration>> {
        if !self.configs.contains_key(&lang) {
            let query = query_of(lang);
            let config = HighlightConfiguration::new(
                language_of(lang),
                format!("{lang:?}"),
                &query,
                "", // no injections: script/style blocks in HTML stay plain
                "", // no locals
            )
            .map(|mut c| {
                c.configure(RECOGNIZED);
                c
            });
            self.configs.insert(
                lang,
                config
                    .inspect_err(|e| eprintln!("glyph: {lang:?} query error: {e}"))
                    .ok()
                    .map(std::sync::Arc::new),
            );
        }
        self.configs.get(&lang).and_then(|c| c.clone())
    }

    /// Highlight a whole document. Returns None for unsupported languages
    /// or broken queries; callers render plain text in that case.
    pub fn highlight(&mut self, lang: Lang, text: &str) -> Option<Vec<Span>> {
        let config = self.config_for(lang)?;
        let events = self
            .highlighter
            .highlight(&config, text.as_bytes(), None, None, |_| None)
            .ok()?;

        let mut spans: Vec<Span> = Vec::new();
        let mut stack: Vec<Style> = Vec::new();
        let mut byte_pos = 0usize;
        let mut char_pos = 0usize;

        for event in events.flatten() {
            match event {
                HighlightEvent::HighlightStart(h) => {
                    // Highlight indices refer to the `configure`d name list.
                    let name = RECOGNIZED.get(h.0).copied().unwrap_or("");
                    stack.push(style_of_capture(name));
                }
                HighlightEvent::HighlightEnd => {
                    stack.pop();
                }
                HighlightEvent::Source { start, end } => {
                    advance(text, &mut byte_pos, &mut char_pos, start);
                    let s = char_pos;
                    advance(text, &mut byte_pos, &mut char_pos, end);
                    if let Some(style) = stack.last().copied() {
                        if style != Style::Normal && end > start {
                            spans.push(Span {
                                start: s,
                                end: char_pos,
                                style,
                            });
                        }
                    }
                }
            }
        }

        // Sort and drop overlaps so the renderer can slice sequentially.
        spans.sort_by_key(|s| (s.start, s.end));
        let mut out: Vec<Span> = Vec::with_capacity(spans.len());
        let mut cursor = 0usize;
        for s in spans {
            if s.end > cursor {
                out.push(Span {
                    start: s.start.max(cursor),
                    end: s.end,
                    style: s.style,
                });
                cursor = s.end;
            }
        }
        Some(out)
    }
}

/// Walk from `byte_pos` to `target`, both char-boundary positions.
fn advance(text: &str, byte_pos: &mut usize, char_pos: &mut usize, target: usize) {
    while *byte_pos < target {
        let Some(c) = text[*byte_pos..].chars().next() else {
            break;
        };
        *byte_pos += c.len_utf8();
        *char_pos += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_query_builds() {
        let mut e = HighlightEngine::new();
        for lang in ALL_LANGS {
            assert!(
                e.config_for(lang).is_some(),
                "query for {lang:?} failed to build"
            );
        }
    }

    #[test]
    fn python_sample() {
        let mut e = HighlightEngine::new();
        let spans = e
            .highlight(Lang::Python, "def foo(a):\n    # hi\n    return \"bar\"\n")
            .expect("python highlights");
        assert!(
            spans.iter().any(|s| s.style == Style::Keyword),
            "keyword colored"
        );
        assert!(spans.iter().any(|s| s.style == Style::Comment));
        assert!(spans.iter().any(|s| s.style == Style::Str));
        assert!(spans.iter().any(|s| s.style == Style::Function));
    }

    #[test]
    fn rust_sample() {
        let mut e = HighlightEngine::new();
        let spans = e
            .highlight(Lang::Rust, "fn main() {\n    let x = \"hi\"; // note\n}\n")
            .expect("rust highlights");
        assert!(spans.iter().any(|s| s.style == Style::Keyword));
        assert!(spans.iter().any(|s| s.style == Style::Comment));
        assert!(spans.iter().any(|s| s.style == Style::Str));
    }

    #[test]
    fn spans_are_char_offsets() {
        let mut e = HighlightEngine::new();
        let text = "x = 'héllo'\n"; // multibyte inside a string
        let spans = e.highlight(Lang::Python, text).expect("spans");
        let s = spans.iter().find(|s| s.style == Style::Str).unwrap();
        let chars: Vec<char> = text.chars().collect();
        let sliced: String = chars[s.start..s.end].iter().collect();
        assert_eq!(sliced, "'héllo'");
    }

    #[test]
    fn c_sample() {
        let mut e = HighlightEngine::new();
        let text = "#include <stdio.h>\n\nint main() {\n    // say hi\n    printf(\"hi\");\n    return 0;\n}\n";
        let spans = e.highlight(Lang::C, text).expect("c highlights");
        assert!(spans.iter().any(|span| span.style == Style::Keyword));
        assert!(spans.iter().any(|span| span.style == Style::Str));
        assert!(spans.iter().any(|span| span.style == Style::Comment));
        assert!(spans.iter().any(|span| span.style == Style::Number));
        assert!(spans.iter().any(|span| span.style == Style::Type));
        assert!(spans.iter().any(|span| span.style == Style::Function));
    }

    #[test]
    fn cpp_sample() {
        let mut e = HighlightEngine::new();
        let text = "#include <iostream>\nnamespace demo {\nclass Greeter {\npublic:\n    const char* name = \"hi\";\n    int run() { return 42; }\n};\n}\n";
        let spans = e.highlight(Lang::Cpp, text).expect("cpp highlights");
        assert!(spans.iter().any(|span| span.style == Style::Keyword));
        assert!(spans.iter().any(|span| span.style == Style::Str));
        assert!(spans.iter().any(|span| span.style == Style::Number));
        assert!(spans.iter().any(|span| span.style == Style::Type));
        assert!(spans.iter().any(|span| span.style == Style::Function));
    }

    #[test]
    fn html_tag_names_are_colored() {
        let mut e = HighlightEngine::new();
        let spans = e
            .highlight(Lang::Html, "<head></head>\n")
            .expect("html spans");
        assert!(
            spans
                .iter()
                .any(|span| span.style == Style::Function && span.start == 1 && span.end == 5),
            "tag name should get the type color: {spans:?}"
        );
    }

    #[test]
    fn unsupported_extension_is_none() {
        assert!(lang_for_path(Path::new("readme.md")).is_none());
        assert!(lang_for_path(Path::new("main.rs")).is_some());
        assert!(lang_for_path(Path::new("app.ts")).is_some());
        assert_eq!(lang_for_path(Path::new("main.c")), Some(Lang::C));
        assert_eq!(lang_for_path(Path::new("main.cpp")), Some(Lang::Cpp));
        assert_eq!(lang_for_path(Path::new("main.hpp")), Some(Lang::Cpp));
        assert_eq!(lang_for_path(Path::new("main.h")), Some(Lang::Cpp));
    }
}
