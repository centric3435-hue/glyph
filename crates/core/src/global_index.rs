//! The drive-wide file index behind Ctrl+O.
//!
//! Only names/paths are stored — no file contents — and only four
//! extensions for now. Search is name-first with a path-segment fallback,
//! so hundreds of thousands of entries still filter within a frame.

use crate::workspace::is_noisy_dir_name;
use ignore::WalkBuilder;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Extensions the global index covers for now.
pub const SEARCH_EXTENSIONS: &[&str] = &["py", "java", "md", "txt"];

/// Hard cap so a pathological drive cannot exhaust memory.
pub const MAX_FILES: usize = 1_000_000;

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
    pub lower: Box<str>,
}

/// In-memory index of allowed files across all scanned roots, plus the
/// unique folders that contain them.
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
            if self.seen_dirs.insert(parent.to_path_buf()) {
                self.dirs.push(GlobalDir {
                    path: parent.to_path_buf(),
                    lower: parent
                        .to_string_lossy()
                        .replace('\\', "/")
                        .to_ascii_lowercase()
                        .into_boxed_str(),
                });
            }
        }
        self.files.push(GlobalFile::new(path));
    }

    /// Add a file if it is one of the indexed types and not already present.
    pub fn ensure_file(&mut self, path: &Path) {
        if is_search_path(path) {
            self.push(path.to_path_buf());
        }
    }

    pub fn extend(&mut self, files: impl IntoIterator<Item = GlobalFile>) {
        for file in files {
            let path = normalize_path(file.path);
            if !self.seen_files.insert(path.clone()) {
                continue;
            }
            if let Some(parent) = path.parent() {
                if self.seen_dirs.insert(parent.to_path_buf()) {
                    self.dirs.push(GlobalDir {
                        path: parent.to_path_buf(),
                        lower: parent
                            .to_string_lossy()
                            .replace('\\', "/")
                            .to_ascii_lowercase()
                            .into_boxed_str(),
                    });
                }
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
            let name = dir
                .path
                .file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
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
        ranked.truncate(limit);
        ranked.into_iter().map(|(_, index)| index).collect()
    }
}

fn is_search_file(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    SEARCH_EXTENSIONS
        .iter()
        .any(|wanted| extension.eq_ignore_ascii_case(wanted))
}

/// The four extensions Ctrl+P lists and Ctrl+O indexes.
pub fn is_search_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            SEARCH_EXTENSIONS
                .iter()
                .any(|wanted| extension.eq_ignore_ascii_case(wanted))
        })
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

/// Walk roots and report every allowed file. Errors are skipped; the scan is
/// bounded by `max_files`. Safe on a background thread.
pub fn scan_roots(roots: &[PathBuf], max_files: usize, mut on_file: impl FnMut(PathBuf)) -> usize {
    let mut count = 0usize;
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
            if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                continue;
            }
            let Some(name) = entry.file_name().to_str() else {
                continue;
            };
            if !is_search_file(name) {
                continue;
            }
            on_file(entry.path().to_path_buf());
            count += 1;
            if count >= max_files {
                return count;
            }
        }
    }
    count
}

/// Parse a `files.txt` cache: one absolute path per line.
pub fn parse_cache(bytes: &[u8]) -> Vec<PathBuf> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Serialise the index for `files.txt`.
pub fn cache_bytes(files: &[GlobalFile]) -> Vec<u8> {
    let mut out = String::with_capacity(files.len() * 96);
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
    fn scans_only_the_allowed_extensions_and_skips_noise() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        put(root, "a/main.py");
        put(root, "a/Main.java");
        put(root, "a/notes.md");
        put(root, "a/readme.txt");
        put(root, "a/main.rs");
        put(root, "node_modules/pkg/index.md");
        put(root, "Windows/system.md");

        let mut found = Vec::new();
        let count = scan_roots(&[root.to_path_buf()], 10_000, |path| found.push(path));
        assert_eq!(count, 4, "four allowed files: {found:?}");
        assert!(found.iter().any(|p| p.ends_with("main.py")));
        assert!(!found.iter().any(|p| p.ends_with("main.rs")));
        assert!(!found
            .iter()
            .any(|p| p.to_string_lossy().contains("node_modules")));
        assert!(!found
            .iter()
            .any(|p| p.to_string_lossy().contains("Windows")));
    }

    #[test]
    fn name_search_ranks_exact_then_prefix_then_contains() {
        let index = GlobalIndex::from_paths([
            PathBuf::from(r"C:\p\main.py"),
            PathBuf::from(r"C:\p\main_helper.py"),
            PathBuf::from(r"C:\p\domain.py"),
        ]);
        let hits = index.search_files("main", 10);
        assert_eq!(index.files()[hits[0]].name(), "main.py");
        assert_eq!(index.files()[hits[1]].name(), "main_helper.py");
        let names: Vec<_> = hits.iter().map(|i| index.files()[*i].name()).collect();
        assert!(names.contains(&"domain.py".to_string()));
    }

    #[test]
    fn path_fragments_find_files_in_a_folder() {
        let index = GlobalIndex::from_paths([
            PathBuf::from(r"C:\projects\learning_code\main.py"),
            PathBuf::from(r"C:\projects\other\main.py"),
        ]);
        let hits = index.search_files("learning_code", 10);
        assert_eq!(hits.len(), 1);
        assert!(index.files()[hits[0]]
            .path
            .to_string_lossy()
            .contains("learning_code"));

        // Windows users may type either separator.
        let hits = index.search_files("projects/learning_code", 10);
        assert_eq!(hits.len(), 1);
        let hits = index.search_files("projects\\learning_code", 10);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn dirs_are_unique_and_searchable() {
        let index = GlobalIndex::from_paths([
            PathBuf::from(r"C:\a\proj\one.txt"),
            PathBuf::from(r"C:\a\proj\two.md"),
            PathBuf::from(r"C:\a\other\three.py"),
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
    fn ensure_file_dedupes_and_filters() {
        let mut index = GlobalIndex::default();
        let py = PathBuf::from(r"C:\work\a.py");
        index.ensure_file(&py);
        index.ensure_file(&py);
        assert_eq!(index.len(), 1);
        index.ensure_file(&PathBuf::from(r"C:\work\a.rs"));
        assert_eq!(index.len(), 1, "only the four extensions are indexed");
    }

    #[test]
    fn cache_roundtrip() {
        let index = GlobalIndex::from_paths([
            PathBuf::from(r"C:\a\one.txt"),
            PathBuf::from(r"C:\b\two.md"),
        ]);
        let bytes = cache_bytes(index.files());
        let parsed = parse_cache(&bytes);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], index.files()[0].path);
        assert!(parsed[0].ends_with("one.txt"));
    }
}
