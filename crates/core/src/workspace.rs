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

/// A directory in the index (any ancestor of an indexed file).
#[derive(Clone, Debug)]
pub struct DirMatch {
    /// Workspace-relative display path with a trailing slash.
    pub display: String,
    pub path: PathBuf,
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
    /// Every unique directory that contains an indexed file, as
    /// workspace-relative slash paths. Built once at scan time; the finder
    /// matches folders without walking the file list per keystroke.
    dirs: Vec<String>,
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
        let mut dir_set: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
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
            if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                // Record every visited directory, even an empty one. Without
                // this, a new project container with no files yet is invisible
                // to Ctrl+P.
                if entry.depth() > 0 {
                    if let Ok(relative) = entry.path().strip_prefix(&root) {
                        let display = normalize_path(relative);
                        if !display.is_empty() {
                            dir_set.insert(display);
                        }
                    }
                }
                continue;
            }
            // The switcher is for code, not for every artefact in the tree:
            // skip binaries, caches, lock files, extensionless junk.
            let Some(name) = entry.file_name().to_str() else {
                continue;
            };
            if !is_indexable_file(name) {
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

        for file in &files {
            for (i, c) in file.display.char_indices() {
                if c == '/' {
                    dir_set.insert(file.display[..i].to_string());
                }
            }
        }

        Ok(Self {
            root,
            files,
            dirs: dir_set.into_iter().collect(),
        })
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
        self.search_filtered(query, recent, now, limit, |_| true)
    }

    /// Like [`WorkspaceIndex::search`], but only scores files accepted by
    /// `keep`. Useful when a caller needs a narrower view than the full
    /// workspace index.
    pub fn search_filtered(
        &self,
        query: &str,
        recent: &[RecentEntry],
        now: u64,
        limit: usize,
        keep: impl Fn(&IndexedFile) -> bool,
    ) -> Vec<FileMatch> {
        if limit == 0 {
            return Vec::new();
        }

        let q = query.trim();
        let q_lower: String = q.chars().flat_map(char::to_lowercase).collect();
        let mut matches = Vec::new();
        for file in &self.files {
            if !keep(file) {
                continue;
            }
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

    /// Directories (ancestors of indexed files) matching `query`, with a
    /// trailing slash so rows read as folders. An empty query lists every
    /// directory at depth 1 only — the workspace's top level.
    pub fn search_dirs(&self, query: &str, limit: usize) -> Vec<DirMatch> {
        let q = query.trim();
        let q_lower: String = q.chars().flat_map(char::to_lowercase).collect();
        let empty = q.is_empty();

        let root = self.root.clone();
        let mut out: Vec<DirMatch> = self
            .dirs
            .iter()
            .filter(|dir| !empty || !dir.contains('/'))
            .filter_map(|dir| {
                let lower: Vec<char> = dir.chars().flat_map(char::to_lowercase).collect();
                let score = if empty {
                    0
                } else {
                    fuzzy_score_lower(&lower, &q_lower)?
                };
                Some(DirMatch {
                    path: root.join(dir.replace('/', std::path::MAIN_SEPARATOR_STR)),
                    display: format!("{dir}/"),
                    score,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.display.cmp(&b.display))
        });
        // Keep the closest matching folder: a query for a container should
        // not also list every child whose full path contains the same text.
        let mut kept: Vec<DirMatch> = Vec::new();
        for dir in out {
            if kept
                .iter()
                .any(|known| dir.path != known.path && dir.path.starts_with(&known.path))
            {
                continue;
            }
            kept.push(dir);
            if kept.len() >= limit {
                break;
            }
        }
        kept
    }

    /// Add a newly created/opened file without rescanning the workspace, so
    /// Ctrl+P sees it immediately. Returns true when the index changed.
    pub fn add_file(&mut self, path: &Path) -> bool {
        let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let Ok(relative) = path.strip_prefix(&self.root) else {
            return false;
        };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        if !is_indexable_file(name) {
            return false;
        }
        let display = normalize_path(relative);
        if self.files.iter().any(|file| file.path == path) {
            return false;
        }
        let lower: Vec<char> = display.chars().flat_map(char::to_lowercase).collect();
        let position = self
            .files
            .binary_search_by(|file| file.display.cmp(&display))
            .unwrap_or_else(|index| index);
        self.files.insert(
            position,
            IndexedFile {
                path: path.clone(),
                display: display.clone(),
                lower,
            },
        );
        let mut index = 0;
        while let Some(found) = display[index..].find('/') {
            let end = index + found;
            let dir = &display[..end];
            if !self.dirs.iter().any(|known| known == dir) {
                self.dirs.push(dir.to_string());
                self.dirs.sort();
            }
            index = end + 1;
        }
        true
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
    let Some(name) = entry.file_name().to_str() else {
        return false;
    };
    is_noisy_dir_name(name)
}

/// Folders that never belong in an index: VCS/build/cache noise and the
/// Windows system trees. Matched case-insensitively so a global drive scan
/// does not walk `C:\Windows`, `Program Files`, or a browser cache.
pub fn is_noisy_dir_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".git"
            | "node_modules"
            | "bower_components"
            | "target"
            | ".venv"
            | "venv"
            | "env" // python virtualenvs are often just "env"
            | "dist"
            | "build"
            | "out"
            | ".next"
            | ".nuxt"
            | ".svelte-kit"
            | "coverage"
            | "__pycache__"
            | "pods"
            | "deriveddata"
            | ".build"
            | "site-packages"
            | ".gradle"
            | ".idea"
            | ".cache"
            | "caches"
            | "cache"
            | "cacheddata"
            | "code cache"
            | "gpucache"
            | "local storage"
            | "indexeddb"
            | "service worker"
            | "crashpad"
            | "leveldb"
            | "shadercache"
            // Never worth indexing on a whole-drive scan.
            | "windows"
            | "windows.old"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "appdata"
            | "$recycle.bin"
            | "system volume information"
            | "recovery"
            | "perflogs"
    )
}

/// What the workspace index should contain: source and text files a code
/// editor can actually open. Everything else (leveldb LOCK files, `_rels`
/// metadata, browser caches, binaries) is noise in the Ctrl+P list, and
/// skipping it during the scan also makes indexing much faster.
pub fn is_indexable_file(name: &str) -> bool {
    const EXTENSIONS: &[&str] = &[
        "rs",
        "py",
        "pyi",
        "ipynb",
        "js",
        "mjs",
        "cjs",
        "jsx",
        "ts",
        "tsx",
        "mts",
        "cts",
        "vue",
        "svelte",
        "json",
        "jsonc",
        "json5",
        "html",
        "htm",
        "css",
        "scss",
        "sass",
        "less",
        "md",
        "markdown",
        "txt",
        "rst",
        "java",
        "kt",
        "kts",
        "c",
        "h",
        "cc",
        "cpp",
        "cxx",
        "hpp",
        "cs",
        "fs",
        "go",
        "rb",
        "php",
        "pl",
        "pm",
        "lua",
        "ex",
        "exs",
        "erl",
        "hrl",
        "hs",
        "ml",
        "mli",
        "clj",
        "cljs",
        "sql",
        "sh",
        "bash",
        "zsh",
        "fish",
        "ps1",
        "psm1",
        "bat",
        "cmd",
        "toml",
        "yaml",
        "yml",
        "xml",
        "ini",
        "cfg",
        "conf",
        "properties",
        "gradle",
        "cmake",
        "make",
        "lock",
        "env",
        "gitignore",
        "gitattributes",
        "dockerignore",
        "editorconfig",
        "svg",
        "proto",
        "graphql",
        "gql",
        "tf",
        "tfvars",
        "hcl",
        "nix",
        "zig",
        "dart",
        "swift",
        "r",
        "jl",
        "asm",
        "s",
        "vb",
        "vbs",
        "pas",
        "d",
        "nim",
        "cr",
        "sol",
    ];
    const FILENAMES: &[&str] = &[
        "makefile",
        "gnumakefile",
        "dockerfile",
        "containerfile",
        "procfile",
        "rakefile",
        "gemfile",
        "cmakelists.txt",
        "justfile",
        "license",
        "licence",
        "notice",
        "readme",
        "changelog",
        "authors",
        "contributing",
    ];

    let lower = name.to_ascii_lowercase();
    if FILENAMES.contains(&lower.as_str()) {
        return true;
    }
    // Dotfiles: only the config kinds an editor might genuinely open.
    if lower.starts_with('.') {
        return matches!(
            lower.as_str(),
            ".env" | ".gitignore" | ".gitattributes" | ".dockerignore" | ".editorconfig"
        );
    }
    match lower.rsplit_once('.') {
        Some((_, ext)) => EXTENSIONS.contains(&ext),
        None => false,
    }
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

#[cfg(test)]
mod index_hygiene_tests {
    use super::*;

    #[test]
    fn allowlist_keeps_code_and_drops_artifacts() {
        for keep in [
            "main.rs",
            "app.py",
            "index.ts",
            "README.md",
            "Makefile",
            "Dockerfile",
            ".gitignore",
            "Cargo.toml",
            "notes.txt",
        ] {
            assert!(is_indexable_file(keep), "should index {keep}");
        }
        for drop in [
            "LOCK",
            "_rels",
            "._meta",
            "image.png",
            "song.mp3",
            ".DS_Store",
            "binary.exe",
            "data.db",
            "photo.jpeg",
        ] {
            assert!(!is_indexable_file(drop), "should skip {drop}");
        }
    }

    #[test]
    fn scan_skips_browser_storage_and_metadata_junk() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("app/src")).unwrap();
        fs::write(root.join("app/src/main.rs"), "fn main() {}").unwrap();
        fs::create_dir_all(root.join("app/Local Storage/leveldb")).unwrap();
        fs::write(root.join("app/Local Storage/leveldb/LOCK"), "x").unwrap();
        fs::create_dir_all(root.join("app/Cache/pycache")).unwrap();
        fs::write(root.join("app/Cache/pycache/index.py"), "x = 1").unwrap();
        fs::create_dir_all(root.join("app/docs")).unwrap();
        fs::write(root.join("app/docs/_rels"), "<xml/>").unwrap();
        fs::write(root.join("app/.DS_Store"), "junk").unwrap();

        let index = WorkspaceIndex::scan(root).unwrap();
        let names: Vec<_> = index.files().iter().map(|f| f.display.as_str()).collect();
        assert_eq!(
            names,
            ["app/src/main.rs"],
            "only real code is indexed: {names:?}"
        );
    }
}

#[cfg(test)]
mod dir_tests {
    use super::*;

    fn put(root: &Path, name: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    #[test]
    fn dirs_are_unique_and_have_trailing_slash() {
        let temp = tempfile::tempdir().unwrap();
        put(temp.path(), "alpha/a.rs");
        put(temp.path(), "alpha/b.rs");
        put(temp.path(), "beta/deep/c.rs");
        let index = WorkspaceIndex::scan(temp.path()).unwrap();

        let top = index.search_dirs("", 10);
        let names: Vec<_> = top.iter().map(|d| d.display.as_str()).collect();
        assert_eq!(
            names,
            ["alpha/", "beta/"],
            "only depth-1 dirs for empty query"
        );

        let all = index.search_dirs("deep", 10);
        assert_eq!(all.len(), 1, "nested dir matches by name");
        assert_eq!(all[0].display, "beta/deep/");
        assert!(all[0].path.is_dir());
    }

    #[test]
    fn empty_directories_are_still_searchable() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join("empty")).unwrap();
        let index = WorkspaceIndex::scan(temp.path()).unwrap();
        let dirs = index.search_dirs("empty", 10);
        assert_eq!(dirs.len(), 1);
        assert_eq!(dirs[0].display, "empty/");
        assert!(dirs[0].path.is_dir());
        assert_eq!(
            index
                .search_dirs("", 10)
                .iter()
                .map(|dir| dir.display.as_str())
                .collect::<Vec<_>>(),
            ["empty/"],
            "an empty top-level folder is browsable"
        );
    }

    #[test]
    fn add_file_updates_search_and_dirs() {
        let temp = tempfile::tempdir().unwrap();
        let index_root = temp.path();
        let mut index = WorkspaceIndex::scan(index_root).unwrap();
        let file = index_root.join("src/fresh.py");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x = 1\n").unwrap();

        assert!(index.add_file(&file), "new file indexed");
        assert!(!index.add_file(&file), "the same file is not added twice");
        let hits = index.search_filtered("fresh", &[], 0, 5, |_| true);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].display.ends_with("src/fresh.py"));
        assert!(index
            .search_dirs("src", 5)
            .iter()
            .any(|d| d.display == "src/"));
    }

    #[test]
    fn filtered_search_only_ranks_allowed_files() {
        let temp = tempfile::tempdir().unwrap();
        for i in 0..20 {
            put(temp.path(), &format!("src/main{i}.rs"));
        }
        put(temp.path(), "src/main.py");
        let index = WorkspaceIndex::scan(temp.path()).unwrap();

        let hits = index.search_filtered("main", &[], 0, 5, |file| {
            file.path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("py"))
        });
        assert_eq!(hits.len(), 1);
        assert!(hits[0].display.ends_with("main.py"));
    }
}
