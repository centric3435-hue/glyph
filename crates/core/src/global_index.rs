//! The drive-wide file and folder index behind Ctrl+O.
//!
//! Only names/paths are stored — no file contents. Search is name-first with
//! a path fallback, so hundreds of thousands of entries still filter within a
//! frame. Directories are indexed explicitly, not inferred from files, so
//! empty project containers are findable too.

use crate::workspace::{is_indexable_file, is_noisy_dir_name};
use ignore::WalkBuilder;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Cache schema. Version 2 added explicit directories and the broad code/text
/// extension set; older caches are still readable but trigger one rescan.
pub const CACHE_VERSION: u32 = 2;
pub const CACHE_HEADER: &str = "#glyph-index-v2";
pub const DIR_PREFIX: &str = "D|";

/// Hard cap so a pathological drive cannot exhaust memory.
pub const MAX_FILES: usize = 1_000_000;
/// Directories are tiny compared with files, but still bounded.
pub const MAX_DIRS: usize = 300_000;

#[derive(Clone, Debug)]
pub struct GlobalFile {
    pub path: PathBuf,
    /// Lowercase file name, for the fast first pass.
    pub name_lower: Box<str>,
    /// Lowercase full path, for "last part of the path" queries.
    pub path_lower: Box<str>,
}

impl GlobalFile {
    pub fn new(path: PathBuf) -> Self {
        let path = normalize_path(path);
        let name_lower = path
            .file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let path_lower = path
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        Self {
            path,
            name_lower: name_lower.into_boxed_str(),
            path_lower: path_lower.into_boxed_str(),
        }
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

/// Paths from a drive walk are plain (`C:\...`); canonical paths elsewhere in
/// the app are verbatim (`\\?\C:\...`). Normalise once so comparisons and
/// de-duplication agree.
fn normalize_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let original = path.to_string_lossy();
        // Verbatim paths reject `/` separators; normalise first.
        let text = original.replace('/', "\\");
        let bytes = text.as_bytes();
        let drive = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/');
        if drive && !text.starts_with(r"\\?\") {
            return PathBuf::from(format!(r"\\?\{}", text));
        }
        if text != original {
            return PathBuf::from(text);
        }
    }
    path
}

#[derive(Clone, Debug)]
pub struct GlobalDir {
    pub path: PathBuf,
    /// Lowercase full path, for path-fragment queries.
    pub lower: Box<str>,
    /// Lowercase final component, for fast name matching.
    pub name_lower: Box<str>,
}

impl GlobalDir {
    fn new(path: PathBuf) -> Self {
        let path = normalize_path(path);
        let name_lower = path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let lower = path
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        Self {
            path,
            lower: lower.into_boxed_str(),
            name_lower: name_lower.into_boxed_str(),
        }
    }
}

/// In-memory index of code/text files across all scanned roots, plus every
/// non-noisy directory encountered (including empty project containers).
#[derive(Clone, Debug, Default)]
pub struct GlobalIndex {
    files: Vec<GlobalFile>,
    dirs: Vec<GlobalDir>,
    seen_dirs: HashSet<PathBuf>,
    seen_files: HashSet<PathBuf>,
}

impl GlobalIndex {
    pub fn from_paths(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut index = Self::default();
        for path in paths {
            index.push(path);
        }
        index
    }

    pub fn push(&mut self, path: PathBuf) {
        let path = normalize_path(path);
        if !self.seen_files.insert(path.clone()) {
            return;
        }
        if let Some(parent) = path.parent() {
            self.push_dir(parent.to_path_buf());
        }
        self.files.push(GlobalFile::new(path));
    }

    /// Add a file if it is an indexable code/text type and not already present.
    pub fn ensure_file(&mut self, path: &Path) {
        if is_search_path(path) {
            self.push(path.to_path_buf());
        }
    }

    /// Add a directory explicitly. This is what makes empty folders findable.
    pub fn push_dir(&mut self, path: PathBuf) {
        let path = normalize_path(path);
        if !self.seen_dirs.insert(path.clone()) {
            return;
        }
        self.dirs.push(GlobalDir::new(path));
    }

    pub fn extend_dirs(&mut self, dirs: impl IntoIterator<Item = PathBuf>) {
        for dir in dirs {
            self.push_dir(dir);
        }
    }

    pub fn extend(&mut self, files: impl IntoIterator<Item = GlobalFile>) {
        for file in files {
            let path = normalize_path(file.path);
            if !self.seen_files.insert(path.clone()) {
                continue;
            }
            if let Some(parent) = path.parent() {
                self.push_dir(parent.to_path_buf());
            }
            self.files.push(GlobalFile::new(path));
        }
    }

    pub fn files(&self) -> &[GlobalFile] {
        &self.files
    }

    pub fn dirs(&self) -> &[GlobalDir] {
        &self.dirs
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// Rank files for a query. Name-first: exact, prefix, contains, then a
    /// full-path pass so `cmp5332/commands` and `learning_code` both work.
    pub fn search_files(&self, query: &str, limit: usize) -> Vec<usize> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let cap = limit.saturating_mul(20).max(limit);
        let q_path = q.replace('\\', "/");
        let mut ranked: Vec<(i64, usize)> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();

        // Exact and prefix hits always beat substring hits, so collect them
        // first and keep the candidate set bounded.
        for (index, file) in self.files.iter().enumerate() {
            let score = if file.name_lower.as_ref() == q.as_str() {
                1000
            } else if file.name_lower.starts_with(&q) {
                800
            } else {
                continue;
            };
            seen.insert(index);
            ranked.push((score, index));
            if ranked.len() >= cap {
                break;
            }
        }
        if ranked.len() < cap {
            for (index, file) in self.files.iter().enumerate() {
                if seen.contains(&index) || !file.name_lower.contains(&q) {
                    continue;
                }
                ranked.push((600, index));
                if ranked.len() >= cap {
                    break;
                }
            }
        }
        if ranked.len() < limit {
            // The query may be a folder/path fragment rather than a name.
            for (index, file) in self.files.iter().enumerate() {
                if seen.contains(&index) {
                    continue;
                }
                if file.path_lower.contains(&q_path) {
                    ranked.push((400, index));
                    if ranked.len() >= cap {
                        break;
                    }
                }
            }
        }

        ranked.sort_by(|(sa, a), (sb, b)| {
            sb.cmp(sa).then_with(|| {
                self.files[*a]
                    .path_lower
                    .len()
                    .cmp(&self.files[*b].path_lower.len())
            })
        });
        ranked.truncate(limit);
        ranked.into_iter().map(|(_, index)| index).collect()
    }

    /// Folders containing indexed files.
    pub fn search_dirs(&self, query: &str, limit: usize) -> Vec<usize> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut ranked: Vec<(i64, usize)> = Vec::new();
        let cap = limit.saturating_mul(20).max(limit);
        let q_path = q.replace('\\', "/");
        for (index, dir) in self.dirs.iter().enumerate() {
            let name = dir.name_lower.as_ref();
            let score = if name == q {
                1000
            } else if name.starts_with(&q) {
                800
            } else if name.contains(&q) {
                600
            } else if dir.lower.contains(&q_path) {
                400
            } else {
                continue;
            };
            ranked.push((score, index));
            if ranked.len() >= cap {
                break;
            }
        }
        ranked.sort_by(|(sa, a), (sb, b)| {
            sb.cmp(sa)
                .then_with(|| self.dirs[*a].lower.len().cmp(&self.dirs[*b].lower.len()))
        });
        // A query that names a folder should not also list every descendant
        // whose full path happens to contain the same text.
        let mut kept: Vec<usize> = Vec::new();
        for (_, index) in ranked {
            let path = &self.dirs[index].path;
            if kept.iter().any(|known| {
                let parent = &self.dirs[*known].path;
                path != parent && path.starts_with(parent)
            }) {
                continue;
            }
            kept.push(index);
            if kept.len() >= limit {
                break;
            }
        }
        kept
    }
}

/// Code/text types everywhere. Kept identical to the workspace index so a
/// file is never listed in one finder and missing from the other.
pub fn is_search_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_indexable_file)
}

/// True for fixed, removable and RAM disks. Network drives and empty CD
/// drives are skipped: they can block for seconds or never answer.
#[cfg(windows)]
fn is_local_drive(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::System::WindowsProgramming::{
        DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
    matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK)
}

#[cfg(not(windows))]
fn is_local_drive(path: &Path) -> bool {
    path.is_dir()
}

/// Every local/removable drive that currently answers.
pub fn drives() -> Vec<PathBuf> {
    let mut drives = Vec::new();
    for letter in b'A'..=b'Z' {
        let path = PathBuf::from(format!("{}:\\", letter as char));
        if is_local_drive(&path) && path.is_dir() {
            drives.push(path);
        }
    }
    drives
}

/// Walk roots and report every indexable file. Kept for callers that do not
/// need directories.
pub fn scan_roots(roots: &[PathBuf], max_files: usize, on_file: impl FnMut(PathBuf)) -> usize {
    scan_roots_with_dirs(roots, max_files, usize::MAX, on_file, |_| {}).0
}

/// Walk roots and report every indexable file and every non-noisy directory
/// (including empty folders). Errors are skipped; both counts are bounded.
/// Safe on a background thread.
pub fn scan_roots_with_dirs(
    roots: &[PathBuf],
    max_files: usize,
    max_dirs: usize,
    mut on_file: impl FnMut(PathBuf),
    mut on_dir: impl FnMut(PathBuf),
) -> (usize, usize) {
    let mut files = 0usize;
    let mut dirs = 0usize;
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let walker = WalkBuilder::new(root)
            .hidden(true)
            // "Everything" means everything: do not let ignore files hide it.
            .git_ignore(false)
            .git_global(false)
            .git_exclude(false)
            .ignore(false)
            .parents(false)
            .follow_links(false)
            .filter_entry(|entry| {
                entry.depth() == 0
                    || !entry.file_type().is_some_and(|kind| kind.is_dir())
                    || !is_noisy_dir_name(&entry.file_name().to_string_lossy())
            })
            .build();
        for item in walker {
            let Ok(entry) = item else { continue };
            if entry.file_type().is_some_and(|kind| kind.is_dir()) {
                if entry.depth() > 0 && dirs < max_dirs {
                    on_dir(entry.path().to_path_buf());
                    dirs += 1;
                }
                continue;
            }
            let Some(name) = entry.file_name().to_str() else {
                continue;
            };
            if !is_indexable_file(name) {
                continue;
            }
            on_file(entry.path().to_path_buf());
            files += 1;
            if files >= max_files {
                return (files, dirs);
            }
        }
    }
    (files, dirs)
}

/// Parse a `files.txt` cache. Version-2 files carry an explicit directory
/// section (`D|path`); older caches contain only file paths and are readable
/// but marked stale so the next scan can add directories and new types.
#[derive(Debug, Default)]
pub struct CachedIndex {
    pub version: u32,
    pub files: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
}

pub fn parse_cache(bytes: &[u8]) -> CachedIndex {
    let text = String::from_utf8_lossy(bytes);
    let mut cache = CachedIndex::default();
    for (index, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if index == 0 && line.starts_with("#glyph-index-v") {
            cache.version = line
                .trim_start_matches("#glyph-index-v")
                .parse()
                .unwrap_or(0);
            continue;
        }
        if let Some(dir) = line.strip_prefix(DIR_PREFIX) {
            cache.dirs.push(PathBuf::from(dir));
        } else {
            cache.files.push(PathBuf::from(line));
        }
    }
    cache
}

/// Serialise the index for `files.txt` (versioned header, then dirs/files).
pub fn cache_bytes(files: &[GlobalFile], dirs: &[PathBuf]) -> Vec<u8> {
    let mut out = String::with_capacity((files.len() + dirs.len()) * 96 + 32);
    out.push_str(CACHE_HEADER);
    out.push('\n');
    for dir in dirs {
        out.push_str(DIR_PREFIX);
        out.push_str(&dir.to_string_lossy());
        out.push('\n');
    }
    for file in files {
        out.push_str(&file.path.to_string_lossy());
        out.push('\n');
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;

    fn put(root: &Path, rel: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }

    #[test]
    fn scans_broad_code_text_types_and_skips_noise() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        put(root, "a/main.py");
        put(root, "a/Main.java");
        put(root, "a/notes.md");
        put(root, "a/readme.txt");
        put(root, "a/main.rs");
        put(root, "a/app.ts");
        put(root, "node_modules/pkg/index.md");
        put(root, "Windows/system.md");

        let mut found = Vec::new();
        let count = scan_roots(&[root.to_path_buf()], 10_000, |path| found.push(path));
        assert_eq!(count, 6, "all code/text files: {found:?}");
        assert!(found.iter().any(|p| p.ends_with("main.py")));
        assert!(found.iter().any(|p| p.ends_with("main.rs")));
        assert!(found.iter().any(|p| p.ends_with("app.ts")));
        assert!(!found
            .iter()
            .any(|p| p.to_string_lossy().contains("node_modules")));
        assert!(!found
            .iter()
            .any(|p| p.to_string_lossy().contains("Windows")));
    }

    #[test]
    fn empty_directories_are_indexed_and_searchable() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let empty = root.join("projects/my_projects/ML");
        fs::create_dir_all(&empty).unwrap();

        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let (file_count, dir_count) = scan_roots_with_dirs(
            &[root.to_path_buf()],
            10_000,
            10_000,
            |path| files.push(path),
            |path| dirs.push(path),
        );
        assert_eq!(file_count, 0);
        assert_eq!(dir_count, 3, "projects, my_projects, ML: {dirs:?}");
        assert!(dirs.iter().any(|path| path.ends_with("my_projects")));

        let mut index = GlobalIndex::default();
        index.extend_dirs(dirs);
        assert_eq!(index.search_dirs("my_projects", 10).len(), 1);
        assert_eq!(index.search_dirs("my", 10).len(), 1);
        assert_eq!(index.search_dirs("ML", 10).len(), 1);
    }

    #[test]
    fn name_search_ranks_exact_then_prefix_then_contains() {
        // Built with join so the separators match the platform being tested.
        let root = PathBuf::from("root").join("p");
        let index = GlobalIndex::from_paths([
            root.join("main.py"),
            root.join("main_helper.py"),
            root.join("domain.py"),
        ]);
        let hits = index.search_files("main", 10);
        assert_eq!(index.files()[hits[0]].name(), "main.py");
        assert_eq!(index.files()[hits[1]].name(), "main_helper.py");
        let names: Vec<_> = hits.iter().map(|i| index.files()[*i].name()).collect();
        assert!(names.contains(&"domain.py".to_string()));
    }

    #[test]
    fn path_fragments_find_files_in_a_folder() {
        let projects = PathBuf::from("root").join("projects");
        let index = GlobalIndex::from_paths([
            projects.join("learning_code").join("main.py"),
            projects.join("other").join("main.py"),
        ]);
        let hits = index.search_files("learning_code", 10);
        assert_eq!(hits.len(), 1);
        assert!(index.files()[hits[0]]
            .path
            .to_string_lossy()
            .contains("learning_code"));

        // Either separator in the query finds the same folder.
        let hits = index.search_files("projects/learning_code", 10);
        assert_eq!(hits.len(), 1);
        let hits = index.search_files(r"projects\learning_code", 10);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn dirs_are_unique_and_searchable() {
        let a = PathBuf::from("root").join("a");
        let index = GlobalIndex::from_paths([
            a.join("proj").join("one.txt"),
            a.join("proj").join("two.md"),
            a.join("other").join("three.py"),
        ]);
        assert_eq!(index.dirs().len(), 2);
        let hits = index.search_dirs("proj", 10);
        assert_eq!(hits.len(), 1);
        assert!(index.dirs()[hits[0]].path.ends_with("proj"));
    }

    #[test]
    fn large_index_search_stays_fast() {
        let paths = (0..40_000)
            .map(|i| PathBuf::from(format!(r"C:\projects\app{}\src\file{}.py", i % 300, i)));
        let index = GlobalIndex::from_paths(paths);
        let start = std::time::Instant::now();
        let hits = index.search_files("file1234", 30);
        let elapsed = start.elapsed();
        assert!(!hits.is_empty());
        assert!(
            elapsed < std::time::Duration::from_secs(1),
            "40k-file search took {elapsed:?}"
        );
    }

    #[test]
    fn ensure_file_dedupes_and_accepts_code_types() {
        let mut index = GlobalIndex::default();
        let py = PathBuf::from(r"C:\work\a.py");
        index.ensure_file(&py);
        index.ensure_file(&py);
        assert_eq!(index.len(), 1);
        index.ensure_file(&PathBuf::from(r"C:\work\a.rs"));
        assert_eq!(index.len(), 2, "Rust files are indexed too");
    }

    #[test]
    #[ignore = "walks every local drive"]
    fn real_drive_scan_benchmark() {
        let started = std::time::Instant::now();
        let (files, dirs) = scan_roots_with_dirs(&drives(), MAX_FILES, MAX_DIRS, |_| {}, |_| {});
        eprintln!(
            "global scan: {files} files, {dirs} dirs in {:?}",
            started.elapsed()
        );
        assert!(files > 0, "found files on this machine");
    }

    #[test]
    fn cache_roundtrip_includes_dirs_and_version() {
        let index = GlobalIndex::from_paths([
            PathBuf::from("root").join("a").join("one.txt"),
            PathBuf::from("root").join("b").join("two.md"),
        ]);
        let dirs = vec![PathBuf::from("root")
            .join("a")
            .join("project")
            .join("empty")];
        let bytes = cache_bytes(index.files(), &dirs);
        let parsed = parse_cache(&bytes);
        assert_eq!(parsed.version, CACHE_VERSION);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0], index.files()[0].path);
        assert!(parsed.files[0].ends_with("one.txt"));
        assert_eq!(parsed.dirs, dirs);
    }

    #[test]
    fn old_cache_is_still_readable_but_has_no_dirs() {
        let parsed = parse_cache(b"C:\\a\\one.txt\nC:\\b\\two.md\n");
        assert_eq!(parsed.version, 0);
        assert_eq!(parsed.files.len(), 2);
        assert!(parsed.dirs.is_empty());
    }
}
