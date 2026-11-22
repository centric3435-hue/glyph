//! Ignore-aware workspace indexing and fast fuzzy file ranking.

use ignore::{DirEntry, WalkBuilder};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct IndexedFile {
    /// Absolute path used to open the file.
    pub path: PathBuf,
    /// Workspace-relative, slash-normalized path shown in the switcher.
    pub display: String,
    /// Precomputed lowercase of `display` — fuzzy scoring runs per
    /// keystroke over every file; lowering on the fly allocated per file.
    pub lower: Vec<char>,
}

#[derive(Clone, Debug)]
pub struct FileMatch {
    pub path: PathBuf,
    pub display: String,
    pub score: i64,
}

/// Persistent file-open history. `last_open` is Unix seconds.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub opens: u32,
    pub last_open: u64,
}

#[derive(Clone, Debug)]
pub struct WorkspaceIndex {
    root: PathBuf,
    files: Vec<IndexedFile>,
}

impl WorkspaceIndex {
    /// Scan a workspace off the UI thread. Honors .gitignore, .ignore,
    /// global git excludes and hidden-file rules. Common build/vendor trees
    /// are skipped even when they aren't covered by an ignore file.
    pub fn scan(root: &Path) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{} is not a directory", root.display()),
            ));
        }

        let mut files = Vec::new();
        let walker = WalkBuilder::new(&root)
            // Include dotfiles (e.g. .env/.config) and allow the ignore
            // walker to read .gitignore itself.
            .hidden(false)
            .git_ignore(true)
            .git_exclude(true)
            .require_git(false)
            .parents(true)
            .follow_links(false)
            .filter_entry(|entry| entry.depth() == 0 || !is_noisy_dir(entry))
            .build();

        for item in walker {
            let Ok(entry) = item else { continue };
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let path = entry.path().to_path_buf();
            let Ok(relative) = path.strip_prefix(&root) else {
                continue;
            };
            let display = normalize_path(relative);
            let lower: Vec<char> = display.chars().flat_map(char::to_lowercase).collect();
            files.push(IndexedFile {
                path,
                display,
                lower,
            });
        }
        files.sort_by(|a, b| a.display.cmp(&b.display));
        Ok(Self { root, files })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn files(&self) -> &[IndexedFile] {
        &self.files
    }

    /// Rank matching paths by fuzzy score, then persistent frecency.
    /// Recent entries are absolute paths; only entries under this workspace
    /// contribute a bonus.
    pub fn search(
        &self,
        query: &str,
        recent: &[RecentEntry],
        now: u64,
        limit: usize,
    ) -> Vec<FileMatch> {
        if limit == 0 {
            return Vec::new();
        }

        let q = query.trim();
        let q_lower: String = q.chars().flat_map(char::to_lowercase).collect();
        let mut matches = Vec::new();
        for file in &self.files {
            let fuzzy = match fuzzy_score_lower(&file.lower, &q_lower) {
                Some(score) => score,
                None => continue,
            };
            let basename = Path::new(&file.display)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or(&file.display);
            let basename_score = fuzzy_score(basename, q).unwrap_or(fuzzy);
            let text_score = fuzzy.max(basename_score + 36 - basename.chars().count() as i64);
            let frecency = recent
                .iter()
                .find(|entry| entry.path == file.path)
                .map(|entry| frecency_bonus(entry, now))
                .unwrap_or(0);
            matches.push(FileMatch {
                path: file.path.clone(),
                display: file.display.clone(),
                score: text_score + frecency,
            });
        }
        matches.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.display.cmp(&b.display))
        });
        matches.truncate(limit);
        matches
    }
}

/// A modest recency+frequency boost, intentionally subordinate to a strong
/// textual match. The age decay is measured in hours.
fn frecency_bonus(entry: &RecentEntry, now: u64) -> i64 {
    let age_hours = now.saturating_sub(entry.last_open) / 3600;
    let recent = (220 / (age_hours.saturating_add(1) as i64)).min(220);
    let frequent = (entry.opens.min(30) as i64) * 4;
    recent + frequent
}

fn normalize_path(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_noisy_dir(entry: &DirEntry) -> bool {
    if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
        return false;
    }
    entry.file_name().to_str().is_some_and(|name| {
        matches!(
            name,
            ".git"
                | "node_modules"
                | "target"
                | ".venv"
                | "venv"
                | "dist"
                | "build"
                | "out"
                | ".next"
                | "coverage"
                | "__pycache__"
        )
    })
}

/// Subsequence fuzzy score. Rewards word starts and consecutive matches,
/// penalizes gaps. Case-insensitive convenience wrapper for short strings
/// (command labels); hot paths use `fuzzy_score_lower` with precomputed
/// lowercase candidates.
pub fn fuzzy_score(candidate: &str, query: &str) -> Option<i64> {
    let candidate: Vec<char> = candidate.chars().flat_map(char::to_lowercase).collect();
    fuzzy_score_lower(&candidate, query)
}

/// Score against an ALREADY-LOWERCASED candidate — no per-file allocation.
pub fn fuzzy_score_lower(candidate_lower: &[char], query: &str) -> Option<i64> {
    let query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if query.is_empty() {
        return Some(0);
    }
    let mut score = 0i64;
    let mut search_from = 0usize;
    let mut previous = None;
    let mut first_match = None;

    for wanted in query {
        let found =
            (search_from..candidate_lower.len()).find(|&index| candidate_lower[index] == wanted)?;
        let boundary = found == 0
            || candidate_lower
                .get(found.wrapping_sub(1))
                .is_some_and(|c| matches!(c, '/' | '\\' | '_' | '-' | '.' | ' '));
        score += 10;
        if boundary {
            score += 14;
        }
        if previous == Some(found.saturating_sub(1)) {
            score += 12;
        } else if let Some(prev) = previous {
            score -= ((found - prev - 1) as i64).min(18);
        }
        first_match.get_or_insert(found);
        previous = Some(found);
        search_from = found + 1;
    }

    score -= first_match.unwrap_or(0) as i64;
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, name: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "test").unwrap();
    }

    #[test]
    fn scans_and_respects_gitignore_and_common_generated_dirs() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(temp.path().join(".gitignore"), "ignored.py\nsecret/\n").unwrap();
        put(temp.path(), "src/main.py");
        put(temp.path(), "src/lib.rs");
        put(temp.path(), "ignored.py");
        put(temp.path(), "secret/key.py");
        put(temp.path(), "target/debug/out.py");
        put(temp.path(), "node_modules/pkg/index.js");

        let index = WorkspaceIndex::scan(temp.path()).unwrap();
        let names: Vec<_> = index.files().iter().map(|f| f.display.as_str()).collect();
        assert_eq!(names, [".gitignore", "src/lib.rs", "src/main.py"]);
    }

    #[test]
    fn fuzzy_search_ranks_path_and_filename_matches() {
        let temp = tempfile::tempdir().unwrap();
        put(temp.path(), "src/components/button.rs");
        put(temp.path(), "src/buffer.rs");
        put(temp.path(), "tests/button_test.rs");
        let index = WorkspaceIndex::scan(temp.path()).unwrap();

        let found = index.search("btn", &[], 1_000_000, 10);
        assert_eq!(found.first().unwrap().display, "src/components/button.rs");
        assert!(found.iter().any(|f| f.display == "tests/button_test.rs"));
        assert!(index.search("not-a-file", &[], 1_000_000, 10).is_empty());
    }

    #[test]
    fn recent_and_frequent_files_get_a_ranking_boost() {
        let temp = tempfile::tempdir().unwrap();
        put(temp.path(), "src/alpha.rs");
        put(temp.path(), "src/alpine.rs");
        let index = WorkspaceIndex::scan(temp.path()).unwrap();
        let recent_path = temp.path().join("src/alpine.rs").canonicalize().unwrap();
        let history = [RecentEntry {
            path: recent_path,
            opens: 12,
            last_open: 1_000_000,
        }];

        let found = index.search("al", &history, 1_000_060, 10);
        assert_eq!(found.first().unwrap().display, "src/alpine.rs");
    }

    #[test]
    fn empty_query_is_safe_and_limited() {
        let temp = tempfile::tempdir().unwrap();
        put(temp.path(), "a.rs");
        put(temp.path(), "b.rs");
        let index = WorkspaceIndex::scan(temp.path()).unwrap();
        assert_eq!(index.search("", &[], 0, 1).len(), 1);
        assert!(index.search("", &[], 0, 0).is_empty());
    }

    #[test]
    fn fuzzy_scores_are_case_insensitive_and_prefer_contiguous() {
        assert!(fuzzy_score("src/Buffer.rs", "buf").is_some());
        assert!(fuzzy_score("src/abc___b_u_f.rs", "buf").is_some());
        assert!(fuzzy_score("src/buffer.rs", "buf") > fuzzy_score("src/abc___b_u_f.rs", "buf"));
    }

    #[test]
    fn root_must_be_a_directory() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("file.rs");
        fs::write(&file, "").unwrap();
        assert!(WorkspaceIndex::scan(&file).is_err());
    }
}
