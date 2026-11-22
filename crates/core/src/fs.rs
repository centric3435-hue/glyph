//! Safe file writing: never leave the user's file in a broken state.
//!
//! The save is write-temp-then-rename: the temp file lands in the same
//! directory (same filesystem, so rename is atomic), is fully flushed to
//! disk, and only then replaces the original.

use std::fs::File;
use std::io::Write;
use std::path::Path;

pub fn save_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = dir.join(format!(
        ".{}.glyph-tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("untitled")
    ));

    {
        let mut f = File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    // On Windows, std::fs::rename replaces an existing destination.
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_save_roundtrip() {
        let dir = std::env::temp_dir().join("glyph-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("glyph_save_test.txt");
        save_atomic(&path, "line one\nline two\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "line one\nline two\n"
        );
        let _ = std::fs::remove_file(&path);
    }
}
