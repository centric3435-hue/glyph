//! A text buffer backed by a rope. O(log n) edits, cheap access to lines.

use ropey::Rope;
use std::path::Path;

pub struct Buffer {
    rope: Rope,
}

impl Buffer {
    pub fn from_text(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
        }
    }

    pub fn open(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            rope: Rope::from_reader(std::fs::File::open(path)?)?,
        })
    }

    /// Number of renderable lines. A trailing newline produces an empty
    /// final line in the rope; we don't render it.
    pub fn line_count(&self) -> usize {
        let lc = self.rope.len_lines();
        if lc > 0 && self.rope.line(lc - 1).len_chars() == 0 {
            lc - 1
        } else {
            lc
        }
    }

    /// Contents of line `i` without the trailing newline.
    pub fn line(&self, i: usize) -> String {
        let mut s = self.rope.line(i).to_string();
        while s.ends_with('\n') || s.ends_with('\r') {
            s.pop();
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_counts_ignore_trailing_newline() {
        assert_eq!(Buffer::from_text("a\nb\nc\n").line_count(), 3);
        assert_eq!(Buffer::from_text("a\nb\nc").line_count(), 3);
        assert_eq!(Buffer::from_text("").line_count(), 0);
    }

    #[test]
    fn lines_strip_newlines() {
        let b = Buffer::from_text("alpha\r\nbeta\n");
        assert_eq!(b.line(0), "alpha");
        assert_eq!(b.line(1), "beta");
    }
}
