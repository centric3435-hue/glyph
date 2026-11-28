//! Background project discovery for the workspace picker.
//!
//! Walks a small set of project roots and records folders that look like
//! projects (a VCS folder, a build manifest, a solution). It never indexes
//! files: a marked folder is recorded and not descended into, so opening
//! Ctrl+O does not walk every `src/`, `target/` or `node_modules/` on disk.

use std::fs;
use std::path::{Path, PathBuf};

/// Files/folders whose presence means "this directory is a project root".
const MARKERS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "Cargo.toml",
    "package.json",
    "pnpm-workspace.yaml",
    "pyproject.toml",
    "setup.py",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "CMakeLists.txt",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "deno.json",
    "Package.swift",
    "pubspec.yaml",
    "project.godot",
    "flake.nix",
    "Makefile",
];

/// Solution/project files that mark a .NET/Unity/Xcode root.
const MARKER_EXTENSIONS: &[&str] = &[
    "sln",
    "csproj",
    "fsproj",
    "vbproj",
    "uproject",
    "xcodeproj",
    "xcworkspace",
];

/// Directories that are never worth descending into while looking for
/// projects. Matched case-insensitively.
fn is_skipped(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with('.') {
        return true; // .git, .venv, .cache, .gradle, .idea, ...
    }
    matches!(
        lower.as_str(),
        "node_modules"
            | "bower_components"
            | "target"
            | "dist"
            | "build"
            | "out"
            | "bin"
            | "obj"
            | "vendor"
            | "venv"
            | "env"
            | "__pycache__"
            | "site-packages"
            | "library"
            | "appdata"
            | "program files"
            | "program files (x86)"
            | "programdata"
            | "windows"
            | "$recycle.bin"
            | "system volume information"
    )
}

fn has_marker(dir: &Path) -> bool {
    for marker in MARKERS {
        if dir.join(marker).exists() {
            return true;
        }
    }
    let Ok(read) = fs::read_dir(dir) else {
        return false;
    };
    for entry in read.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some((_, extension)) = name.rsplit_once('.') {
            if MARKER_EXTENSIONS
                .iter()
                .any(|wanted| extension.eq_ignore_ascii_case(wanted))
            {
                return true;
            }
        }
    }
    false
}

/// Source-ish folder names. A manifest inside one of these nearly always
/// belongs to the project above it, so the picker should list the project
/// (`chaosmod`) rather than `chaosmod/src/ChaosMod`.
fn is_source_dir(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "src"
            | "lib"
            | "app"
            | "apps"
            | "server"
            | "resources"
            | "tools"
            | "tests"
            | "test"
            | "packages"
            | "modules"
            | "standalone"
    )
}

/// Climb out of `src/`-style folders to the project root that owns them.
fn project_root(dir: &Path, depth: usize) -> PathBuf {
    if depth < 2 {
        return dir.to_path_buf();
    }
    let mut current = dir.to_path_buf();
    loop {
        let name = current
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let parent_name = current
            .parent()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if is_source_dir(&name) || is_source_dir(&parent_name) {
            if let Some(parent) = current.parent() {
                current = parent.to_path_buf();
                continue;
            }
        }
        break;
    }
    current
}

fn walk(dir: &Path, depth: usize, max_depth: usize, budget: &mut usize, found: &mut Vec<PathBuf>) {
    if *budget == 0 || found.len() >= 500 {
        return;
    }
    *budget = budget.saturating_sub(1);

    if has_marker(dir) {
        found.push(project_root(dir, depth));
        // A project may contain vendored or generated trees; stop here.
        return;
    }
    if depth >= max_depth {
        return;
    }

    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = read
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|name| !is_skipped(name))
        })
        .collect();
    children.sort();

    for child in children {
        walk(&child, depth + 1, max_depth, budget, found);
    }
}

/// Find project roots under `roots`. Deterministic, bounded, and safe to run
/// on a background thread.
pub fn scan_projects(roots: &[PathBuf], max_depth: usize, max_dirs: usize) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut budget = max_dirs;
    for root in roots {
        if root.is_dir() {
            walk(root, 0, max_depth, &mut budget, &mut found);
        }
    }
    found.sort();
    found.dedup();
    found.sort_by(|a, b| {
        let name = |p: &PathBuf| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        };
        name(a).cmp(&name(b)).then_with(|| a.cmp(b))
    });
    found.truncate(500);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(root: &Path, rel: &str) -> PathBuf {
        let path = root.join(rel);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn finds_marked_projects_at_depth_and_stops_at_the_marker() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = dir(root, "uni/year/two/coursework");
        fs::create_dir_all(project.join(".git")).unwrap();
        // A nested folder inside the project must not be listed separately.
        dir(&project, "src/deep");

        let found = scan_projects(&[root.to_path_buf()], 6, 10_000);
        assert_eq!(found, vec![project]);
    }

    #[test]
    fn ignores_noisy_folders_and_respects_depth() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let inside = dir(root, "node_modules/pkg");
        fs::create_dir_all(inside.join(".git")).unwrap();
        let too_deep = dir(root, "a/b/c/d/e/marked");
        fs::create_dir_all(too_deep.join("Cargo.toml")).unwrap();

        let found = scan_projects(&[root.to_path_buf()], 3, 10_000);
        assert!(
            !found
                .iter()
                .any(|p| p.starts_with(root.join("node_modules"))),
            "noise skipped: {found:?}"
        );
        assert!(
            !found.iter().any(|p| p.ends_with("marked")),
            "depth respected: {found:?}"
        );
    }

    #[test]
    fn manifests_inside_src_resolve_to_the_project_above() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let project = dir(root, "game-mods/chaosmod");
        let src = dir(&project, "src");
        std::fs::write(src.join("Mod.csproj"), "").unwrap();

        let found = scan_projects(&[root.to_path_buf()], 6, 10_000);
        assert!(
            found.contains(&project),
            "project listed instead of src: {found:?}"
        );
        assert!(
            !found.iter().any(|p| p.ends_with("src")),
            "source folder is not a project: {found:?}"
        );
    }

    #[test]
    fn recognises_manifest_markers() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let rust = dir(root, "rust-app");
        fs::write(rust.join("Cargo.toml"), "[package]\n").unwrap();
        let web = dir(root, "web-app");
        fs::write(web.join("package.json"), "{}\n").unwrap();
        let dotnet = dir(root, "solution");
        fs::write(dotnet.join("App.sln"), "").unwrap();

        let found = scan_projects(&[root.to_path_buf()], 4, 10_000);
        for project in [&rust, &web, &dotnet] {
            assert!(
                found.contains(project),
                "missing {} in {found:?}",
                project.display()
            );
        }
    }
}
