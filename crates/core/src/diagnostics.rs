//! On-demand diagnostics.
//!
//! Two sources, both only touched when the user explicitly asks for a check:
//! tree-sitter's syntax errors (always available) and parsed output from an
//! external tool (ruff, pyright, javac, cargo).

use crate::highlight::{language_of, Lang};
use serde::Deserialize;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Parser};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A problem at a 0-based line and character column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    pub message: String,
    pub severity: Severity,
    pub source: String,
}

impl Diagnostic {
    pub fn new(
        line: usize,
        column: usize,
        message: impl Into<String>,
        severity: Severity,
        source: impl Into<String>,
    ) -> Self {
        Self {
            line,
            column,
            message: message.into(),
            severity,
            source: source.into(),
        }
    }
}

/// Syntax errors from the bundled tree-sitter grammar. Works with no
/// external compiler installed; semantic errors are the tools' job.
pub fn syntax_diagnostics(lang: Lang, text: &str) -> Vec<Diagnostic> {
    let mut parser = Parser::new();
    if parser.set_language(&language_of(lang)).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect_errors(tree.root_node(), text, &mut out, 0);
    finalize(out)
}

fn collect_errors(node: Node<'_>, text: &str, out: &mut Vec<Diagnostic>, depth: usize) {
    if node.is_error() || node.is_missing() {
        out.push(node_diagnostic(node, text));
        // An error node often nests further errors; one report is enough.
        return;
    }
    if depth > 80 || out.len() >= 100 {
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_errors(child, text, out, depth + 1);
    }
}

fn node_diagnostic(node: Node<'_>, text: &str) -> Diagnostic {
    let start = node.start_byte().min(text.len());
    let before = text.get(..start).unwrap_or(text);
    let line = before.matches('\n').count();
    let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let column = text
        .get(line_start..start)
        .map(|slice| slice.chars().count())
        .unwrap_or(0);

    let message = if node.is_missing() {
        format!("missing `{}`", node.kind())
    } else {
        let snippet: String = text
            .get(start..)
            .unwrap_or("")
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(40)
            .collect();
        let snippet = snippet.trim();
        if snippet.is_empty() {
            "unexpected syntax".to_string()
        } else {
            format!("unexpected `{snippet}`")
        }
    };

    Diagnostic::new(line, column, message, Severity::Error, "syntax")
}

fn finalize(mut items: Vec<Diagnostic>) -> Vec<Diagnostic> {
    items.sort_by(|a, b| {
        (a.line, a.column, a.message.as_str()).cmp(&(b.line, b.column, b.message.as_str()))
    });
    items.dedup_by(|a, b| {
        a.line == b.line && a.column == b.column && a.message == b.message && a.source == b.source
    });
    items.truncate(100);
    items
}

/// Compare paths as the tools print them (absolute, relative, Windows
/// separators) with the file the editor checked.
pub fn same_path(a: &Path, b: &Path) -> bool {
    fn normalized(path: &Path) -> String {
        path.to_string_lossy()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/")
            .to_ascii_lowercase()
    }
    let a = normalized(a);
    let b = normalized(b);
    if a == b {
        return true;
    }
    let a_suffix = format!("/{b}");
    let b_suffix = format!("/{a}");
    a.ends_with(&a_suffix) || b.ends_with(&b_suffix)
}

// ---- external tool output ---------------------------------------------------

#[derive(Deserialize)]
struct RuffIssue {
    filename: String,
    message: String,
    #[serde(default)]
    code: String,
    location: RuffLocation,
}

#[derive(Deserialize)]
struct RuffLocation {
    row: usize,
    column: usize,
}

/// Locate a JSON payload inside noisy tool output.
fn json_slice(output: &str, open: char, close: char) -> Option<&str> {
    let start = output.find(open)?;
    let end = output.rfind(close)?;
    (start < end).then(|| &output[start..=end])
}

/// `ruff check --output-format=json`
pub fn parse_ruff_json(output: &str, checked: &Path) -> Option<Vec<Diagnostic>> {
    let issues: Vec<RuffIssue> = match serde_json::from_str(output) {
        Ok(issues) => issues,
        Err(_) => serde_json::from_str(json_slice(output, '[', ']')?).ok()?,
    };
    let out = issues
        .into_iter()
        .filter(|issue| same_path(Path::new(&issue.filename), checked))
        .map(|issue| {
            let message = if issue.code.is_empty() {
                issue.message
            } else {
                format!("{} ({})", issue.message, issue.code)
            };
            Diagnostic::new(
                issue.location.row.saturating_sub(1),
                issue.location.column.saturating_sub(1),
                message,
                Severity::Error,
                "ruff",
            )
        })
        .collect();
    Some(finalize(out))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PyrightReport {
    #[serde(default)]
    general_diagnostics: Vec<PyrightDiagnostic>,
}

#[derive(Deserialize)]
struct PyrightDiagnostic {
    file: String,
    #[serde(default)]
    severity: String,
    message: String,
    range: PyrightRange,
}

#[derive(Deserialize)]
struct PyrightRange {
    start: PyrightPosition,
}

#[derive(Deserialize)]
struct PyrightPosition {
    line: usize,
    character: usize,
}

/// `pyright --outputjson`
pub fn parse_pyright_json(output: &str, checked: &Path) -> Option<Vec<Diagnostic>> {
    let report: PyrightReport = match serde_json::from_str(output) {
        Ok(report) => report,
        Err(_) => serde_json::from_str(json_slice(output, '{', '}')?).ok()?,
    };
    let out = report
        .general_diagnostics
        .into_iter()
        .filter(|diagnostic| same_path(Path::new(&diagnostic.file), checked))
        .filter_map(|diagnostic| {
            let severity = match diagnostic.severity.as_str() {
                "error" => Severity::Error,
                "warning" => Severity::Warning,
                _ => return None,
            };
            Some(Diagnostic::new(
                diagnostic.range.start.line,
                diagnostic.range.start.character,
                diagnostic.message,
                severity,
                "pyright",
            ))
        })
        .collect();
    Some(finalize(out))
}

#[derive(Deserialize)]
struct CargoLine {
    #[serde(default)]
    reason: String,
    #[serde(default)]
    message: Option<CargoMessage>,
}

#[derive(Deserialize)]
struct CargoMessage {
    #[serde(default)]
    level: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    spans: Vec<CargoSpan>,
}

#[derive(Deserialize)]
struct CargoSpan {
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    line_start: usize,
    #[serde(default)]
    column_start: usize,
    #[serde(default)]
    is_primary: bool,
}

/// `cargo check --message-format=json`, filtered to the checked file.
pub fn parse_cargo_json(output: &str, cwd: &Path, checked: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Ok(parsed) = serde_json::from_str::<CargoLine>(line) else {
            continue;
        };
        if parsed.reason != "compiler-message" {
            continue;
        }
        let Some(message) = parsed.message else {
            continue;
        };
        let severity = match message.level.as_str() {
            "error" => Severity::Error,
            "warning" => Severity::Warning,
            _ => continue,
        };
        let Some(span) = message
            .spans
            .iter()
            .find(|span| span.is_primary)
            .or_else(|| message.spans.first())
        else {
            continue;
        };
        let mut path = PathBuf::from(&span.file_name);
        if path.is_relative() {
            path = cwd.join(path);
        }
        if !same_path(&path, checked) {
            continue;
        }
        out.push(Diagnostic::new(
            span.line_start.saturating_sub(1),
            span.column_start.saturating_sub(1),
            message.message,
            severity,
            "cargo",
        ));
    }
    finalize(out)
}

/// Compiler-style lines: `path:line:col: error: message` (javac, python
/// compile, gcc, ...). The path may contain `C:`.
pub fn parse_generic(output: &str, checked: &Path) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for line in output.lines() {
        let Some((path, diagnostic)) = parse_generic_line(line) else {
            continue;
        };
        if same_path(&path, checked) {
            out.push(diagnostic);
        }
    }
    finalize(out)
}

fn parse_generic_line(line: &str) -> Option<(PathBuf, Diagnostic)> {
    let mut best: Option<(PathBuf, Diagnostic)> = None;
    for (index, _) in line.match_indices(':') {
        let after = &line[index + 1..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            continue;
        }
        let Ok(line_no) = digits.parse::<usize>() else {
            continue;
        };
        let mut rest = &after[digits.len()..];
        let mut column = 0usize;
        if let Some(stripped) = rest.strip_prefix(':') {
            let col_digits: String = stripped
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !col_digits.is_empty() {
                column = col_digits.parse().unwrap_or(0);
                rest = &stripped[col_digits.len()..];
            }
        }
        if !rest.is_empty() && !rest.starts_with(':') && !rest.starts_with(' ') {
            continue;
        }
        let message = rest.trim_start_matches(':').trim();
        if message.is_empty() {
            continue;
        }
        let lower = message.to_ascii_lowercase();
        let severity = if lower.starts_with("warning") {
            Severity::Warning
        } else if lower.starts_with("note") || lower.starts_with("help") {
            continue;
        } else {
            Severity::Error
        };
        let mut message = message;
        for prefix in ["error:", "warning:", "note:", "help:", "error", "warning"] {
            if let Some(stripped) = message.strip_prefix(prefix) {
                message = stripped.trim();
                break;
            }
        }
        if message.is_empty() {
            continue;
        }
        let path = PathBuf::from(&line[..index]);
        if path.as_os_str().is_empty() {
            continue;
        }
        best = Some((
            path,
            Diagnostic::new(
                line_no.saturating_sub(1),
                column.saturating_sub(1),
                message.to_string(),
                severity,
                "compiler",
            ),
        ));
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    const PY_BAD: &str = "def greet(name:\n    return name\n";
    const PY_GOOD: &str = "def greet(name: str) -> str:\n    return name\n";

    #[test]
    fn tree_sitter_reports_syntax_errors_and_accepts_valid_code() {
        let bad = syntax_diagnostics(Lang::Python, PY_BAD);
        assert!(!bad.is_empty(), "broken Python should report an error");
        assert!(bad.iter().all(|d| d.severity == Severity::Error));
        assert_eq!(bad[0].source, "syntax");

        let good = syntax_diagnostics(Lang::Python, PY_GOOD);
        assert!(good.is_empty(), "valid Python is clean: {good:?}");
    }

    #[test]
    fn tree_sitter_reports_java_syntax_errors() {
        let broken = "class A {\n    void f( }\n}\n";
        let found = syntax_diagnostics(Lang::Java, broken);
        assert!(!found.is_empty(), "broken Java should report an error");
        assert_eq!(found[0].line, 1, "error points at the broken line");
    }

    #[test]
    fn parses_ruff_json() {
        let output = r#"[
            {"code":"F821","message":"Undefined name `total`","filename":"C:\\work\\app.py",
             "location":{"row":12,"column":8}}
        ]"#;
        let parsed = parse_ruff_json(output, Path::new(r"C:\work\app.py")).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].line, 11);
        assert_eq!(parsed[0].column, 7);
        assert_eq!(parsed[0].source, "ruff");
        assert!(parsed[0].message.contains("Undefined name"));
    }

    #[test]
    fn parses_pyright_json() {
        let output = r#"{
            "generalDiagnostics": [
                {"file":"C:\\work\\app.py","severity":"error","message":"Expected expression",
                 "range":{"start":{"line":4,"character":6}}}
            ]
        }"#;
        let parsed = parse_pyright_json(output, Path::new(r"C:\work\app.py")).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].line, 4);
        assert_eq!(parsed[0].column, 6);
        assert_eq!(parsed[0].severity, Severity::Error);
    }

    #[test]
    fn parses_cargo_json_filtered_to_the_file() {
        let output = r#"{"reason":"compiler-message","message":{"level":"error","message":"mismatched types","spans":[{"file_name":"src/main.rs","line_start":7,"column_start":9,"is_primary":true}]}}
{"reason":"compiler-message","message":{"level":"error","message":"elsewhere","spans":[{"file_name":"src/other.rs","line_start":1,"column_start":1,"is_primary":true}]}}"#;
        let parsed = parse_cargo_json(
            output,
            Path::new("C:\\work"),
            Path::new("C:\\work\\src\\main.rs"),
        );
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].line, 6);
        assert_eq!(parsed[0].column, 8);
        assert_eq!(parsed[0].source, "cargo");
    }

    #[test]
    fn parses_javac_style_lines_with_windows_paths() {
        let output = "C:\\work\\src\\Main.java:12: error: ';' expected\n1 error\n";
        let parsed = parse_generic(output, Path::new(r"C:\work\src\Main.java"));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].line, 11);
        assert_eq!(parsed[0].column, 0);
        assert!(parsed[0].message.contains("';' expected"));
    }

    #[test]
    fn path_matching_accepts_relative_and_verbatim_forms() {
        assert!(same_path(
            Path::new("src/main.rs"),
            Path::new(r"\\?\C:\work\src\main.rs")
        ));
        assert!(!same_path(
            Path::new("src/main.rs"),
            Path::new(r"\\?\C:\work\src\domain.rs")
        ));
    }
}
