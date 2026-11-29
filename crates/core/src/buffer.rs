//! A text buffer backed by a rope. O(log n) edits, cheap access to lines,
//! reversible edits with coalescing undo/redo.

use ropey::Rope;
use std::path::{Path, PathBuf};

/// One reversible edit: at char offset `start`, `removed` text was replaced
/// by `inserted` text. Undo and redo are both pure inverses of this.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: usize,
    pub removed: String,
    pub inserted: String,
}

impl Edit {
    fn end(&self) -> usize {
        self.start + self.inserted.chars().count()
    }

    fn inverse(&self) -> Edit {
        Edit {
            start: self.start,
            removed: self.inserted.clone(),
            inserted: self.removed.clone(),
        }
    }

    fn mergeable_with(&self, removed: &str, inserted: &str, start: usize) -> bool {
        // Coalesce runs of plain typing (no newline involved).
        if self.removed.is_empty() && removed.is_empty() {
            if inserted.contains('\n') || self.inserted.contains('\n') {
                return false;
            }
            if self.end() != start {
                return false;
            }
            // Split undo groups on word boundaries: typing a space after a
            // word starts a new group, and vice versa.
            let prev_tail = self.inserted.chars().next_back();
            let new_head = inserted.chars().next();
            let wordy = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            return wordy(prev_tail) == wordy(new_head);
        }
        // Coalesce runs of pure deletion (backspace or delete key).
        if self.inserted.is_empty() && inserted.is_empty() {
            let removed_len = removed.chars().count();
            // delete-key continues after previous removal; backspace before it.
            return start == self.start || start + removed_len == self.start;
        }
        false
    }
}

pub struct Buffer {
    rope: Rope,
    path: Option<PathBuf>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    dirty: bool,
    /// Bumped on every change to the text. Autosave compares it with the
    /// revision its snapshot was taken from, so a write that raced an edit
    /// can never mark newer text as saved.
    revision: u64,
}

impl Buffer {
    pub fn from_text(text: &str) -> Self {
        Self {
            rope: Rope::from_str(text),
            path: None,
            undo: Vec::new(),
            redo: Vec::new(),
            dirty: false,
            revision: 0,
        }
    }

    pub fn open(path: &Path) -> std::io::Result<Self> {
        let rope = Rope::from_reader(std::fs::File::open(path)?)?;
        Ok(Self {
            rope,
            path: Some(path.to_path_buf()),
            undo: Vec::new(),
            redo: Vec::new(),
            dirty: false,
            revision: 0,
        })
    }

    // ---- reading -----------------------------------------------------------

    pub fn len_chars(&self) -> usize {
        self.rope.len_chars()
    }

    /// Number of renderable lines. A trailing newline produces an empty
    /// final line in the rope; we don't count it. An empty buffer is 0;
    /// the editor renders that as one empty line.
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
        // Rendering asks for one virtual empty row in an empty document.
        // Also guard against stale viewport row indices during edits that
        // remove the final newline/line between layout and paint.
        if i >= self.line_count() {
            return String::new();
        }
        let mut s = self.rope.line(i).to_string();
        while s.ends_with('\n') || s.ends_with('\r') {
            s.pop();
        }
        s
    }

    /// Length of line `i` in chars, excluding the newline.
    pub fn line_len(&self, i: usize) -> usize {
        let lc = self.rope.len_lines();
        if lc == 0 {
            return 0;
        }
        let i = i.min(lc - 1);
        let l = self.rope.line(i).len_chars();
        if l == 0 {
            0
        } else {
            l - newline_suffix_len(&self.rope.line(i).to_string())
        }
    }

    pub fn line_start_char(&self, i: usize) -> usize {
        self.rope.line_to_char(i.min(self.rope.len_lines() - 1))
    }

    /// Char offset of the end of line `i` (exclusive of the newline).
    pub fn line_end_char(&self, i: usize) -> usize {
        self.line_start_char(i) + self.line_len(i)
    }

    /// Longest logical line in characters, excluding newline characters.
    /// Computed in one rope pass; used for the horizontal scroll range.
    pub fn max_line_len(&self) -> usize {
        let mut max = 0usize;
        for line in self.rope.lines() {
            let len = line.len_chars();
            let tail = line.slice(len.saturating_sub(2)..len).to_string();
            let trim = if tail.ends_with("\r\n") {
                2
            } else if tail.ends_with('\n') {
                1
            } else {
                0
            };
            max = max.max(len.saturating_sub(trim));
        }
        max
    }

    /// (line, col-in-chars) for a char offset. Clamp out-of-range offsets.
    /// A caret sitting on a trailing newline reports the last content line.
    pub fn line_col(&self, char_idx: usize) -> (usize, usize) {
        let len = self.len_chars();
        let idx = char_idx.min(len);
        let mut line = self.rope.char_to_line(idx);
        let mut col = idx - self.rope.line_to_char(line);
        if col == 0 && idx > 0 && idx == len && self.rope.char(idx - 1) == '\n' {
            line -= 1;
            col = self.line_len(line);
        }
        (line, col)
    }

    /// Char offset of (line, col). `col` may point one past the last char
    /// (the caret before the newline). Lines are renderable lines: clicking
    /// past the end of the file lands at the end of the last content line.
    pub fn char_of(&self, line: usize, col: usize) -> usize {
        let count = self.line_count();
        if count == 0 {
            return 0;
        }
        if line > count - 1 {
            return self.line_end_char(count - 1);
        }
        self.line_start_char(line) + col.min(self.line_len(line))
    }

    pub fn char_at(&self, idx: usize) -> Option<char> {
        self.rope.get_char(idx)
    }

    /// Text in char range [a, b), clamped.
    pub fn slice(&self, a: usize, b: usize) -> String {
        let a = a.min(self.len_chars());
        let b = b.min(self.len_chars()).max(a);
        self.rope.slice(a..b).to_string()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// A cheap snapshot for background saving. Ropey clones share their
    /// immutable chunks, so this is O(1) and the UI never materialises the
    /// whole document as a String.
    pub fn rope_snapshot(&self) -> Rope {
        self.rope.clone()
    }

    // ---- editing -----------------------------------------------------------

    /// Replace char range [start, end) with `inserted`. Records one
    /// (possibly coalesced) undo step; clears the redo stack.
    /// Returns true when this edit started a NEW undo group.
    pub fn edit(&mut self, start: usize, end: usize, inserted: &str) -> bool {
        self.revision = self.revision.wrapping_add(1);
        let len = self.len_chars();
        let start = start.min(len);
        let end = end.min(len).max(start);

        let removed = self.slice(start, end);
        let can_merge = self
            .undo
            .last()
            .is_some_and(|e| e.mergeable_with(&removed, inserted, start));

        self.rope.remove(start..end);
        self.rope.insert(start, inserted);

        if can_merge {
            let last = self.undo.last_mut().unwrap();
            if last.removed.is_empty() {
                // typing run: append to the inserted text
                last.inserted.push_str(inserted);
            } else {
                // deletion run: extend the removed text
                if start < last.start {
                    last.removed.insert_str(0, &removed);
                    last.start = start;
                } else {
                    last.removed.push_str(&removed);
                }
            }
            self.dirty = true;
            false
        } else {
            self.undo.push(Edit {
                start,
                removed,
                inserted: inserted.to_string(),
            });
            self.redo.clear();
            self.dirty = true;
            true
        }
    }

    /// Undo one edit group. Returns the *applied* change: at `start`,
    /// `removed` (what was there) became `inserted` (what is there now).
    pub fn undo(&mut self) -> Option<Edit> {
        let e = self.undo.pop()?;
        self.revision = self.revision.wrapping_add(1);
        self.redo.push(e.clone());
        let applied = e.inverse();
        self.apply_edit(&applied);
        Some(applied)
    }

    /// Redo one edit group. Returns the *applied* change, same contract.
    pub fn redo(&mut self) -> Option<Edit> {
        let e = self.redo.pop()?;
        self.revision = self.revision.wrapping_add(1);
        self.undo.push(e.clone());
        self.apply_edit(&e);
        Some(e)
    }

    /// Apply an edit *directly*, without touching the undo stacks.
    /// Returns the end offset of the inserted text.
    fn apply_edit(&mut self, e: &Edit) {
        let end = e.start + e.removed.chars().count();
        self.rope.remove(e.start..end.min(self.len_chars()));
        self.rope.insert(e.start, &e.inserted);
    }

    // ---- state -------------------------------------------------------------

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn set_clean(&mut self) {
        self.dirty = false;
    }

    /// Monotonic text revision, bumped by every edit, undo and redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn set_path(&mut self, path: Option<PathBuf>) {
        self.path = path;
    }
}

fn newline_suffix_len(line: &str) -> usize {
    if line.ends_with("\r\n") {
        2
    } else if line.ends_with('\n') {
        1
    } else {
        0
    }
}

// ---- cursor-friendly word/line movement primitives ---------------------------

pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Char offset of the start of the word before `i`.
pub fn word_prev(b: &Buffer, i: usize) -> usize {
    let mut i = i.min(b.len_chars());
    // skip non-word chars immediately before the caret
    while i > 0 && !b.char_at(i - 1).is_some_and(is_word_char) {
        i -= 1;
    }
    // consume the word
    while i > 0 && b.char_at(i - 1).is_some_and(is_word_char) {
        i -= 1;
    }
    i
}

/// Char offset of the end of the word after `i`.
pub fn word_next(b: &Buffer, i: usize) -> usize {
    let len = b.len_chars();
    let mut i = i.min(len);
    while i < len && !b.char_at(i).is_some_and(is_word_char) {
        i += 1;
    }
    while i < len && b.char_at(i).is_some_and(is_word_char) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(s: &str) -> Buffer {
        Buffer::from_text(s)
    }

    #[test]
    fn line_counts_ignore_trailing_newline() {
        assert_eq!(buf("a\nb\nc\n").line_count(), 3);
        assert_eq!(buf("a\nb\nc").line_count(), 3);
        assert_eq!(buf("").line_count(), 0);
        assert_eq!(buf("").line(0), "");
        assert_eq!(buf("").line(1), "");
        assert_eq!(buf("only line").line(1), "");
        assert_eq!(buf("only line\n").line(1), "");
    }

    #[test]
    fn max_line_len_ignores_crlf_and_counts_unicode() {
        let b = buf("alpha\r\nβββ\nlongest line\n");
        assert_eq!(b.max_line_len(), "longest line".chars().count());
        assert_eq!(buf("").max_line_len(), 0);
        assert_eq!(buf("αβ\nx").max_line_len(), 2);
    }

    #[test]
    fn lines_strip_newlines() {
        let b = buf("alpha\r\nbeta\n");
        assert_eq!(b.line(0), "alpha");
        assert_eq!(b.line(1), "beta");
        assert_eq!(b.line_len(0), 5);
        assert_eq!(b.line_len(1), 4);
    }

    #[test]
    fn line_col_roundtrip() {
        let b = buf("hello\nworld\n");
        assert_eq!(b.line_col(0), (0, 0));
        assert_eq!(b.line_col(5), (0, 5)); // caret before \n
        assert_eq!(b.line_col(6), (1, 0));
        assert_eq!(b.line_col(11), (1, 5));
        assert_eq!(b.char_of(1, 3), 9);
        assert_eq!(b.char_of(0, 99), 5); // clamped to line end
        assert_eq!(b.char_of(99, 0), 11); // clamped to last line
    }

    #[test]
    fn line_col_at_eof_with_trailing_newline_is_safe() {
        let b = buf("\n");
        assert_eq!(b.line_col(b.len_chars()), (0, 0));

        let b = buf("hello\n");
        assert_eq!(b.line_col(b.len_chars()), (0, 5));
    }

    #[test]
    fn edit_and_undo() {
        let mut b = buf("hello world");
        b.edit(5, 5, ",");
        assert_eq!(b.text(), "hello, world");
        assert!(b.dirty());

        assert!(b.undo().is_some());
        assert_eq!(b.text(), "hello world");
        assert!(b.redo().is_some());
        assert_eq!(b.text(), "hello, world");
        assert!(b.undo().is_some()); // can keep bouncing between undo and redo
        assert_eq!(b.text(), "hello world");
    }

    #[test]
    fn delete_range_and_undo() {
        let mut b = buf("hello world");
        b.edit(5, 11, "");
        assert_eq!(b.text(), "hello");
        b.undo();
        assert_eq!(b.text(), "hello world");
    }

    #[test]
    fn typing_run_coalesces() {
        let mut b = buf("");
        for c in ['a', 'b', 'c'] {
            let at = b.len_chars();
            b.edit(at, at, &c.to_string());
        }
        b.edit(b.len_chars(), b.len_chars(), " "); // word boundary -> new group
        let at = b.len_chars();
        b.edit(at, at, "d");
        // 3 groups: "abc", " ", "d"
        b.undo();
        assert_eq!(b.text(), "abc ");
        b.undo();
        assert_eq!(b.text(), "abc");
        b.undo();
        assert_eq!(b.text(), "");
        assert!(b.undo().is_none());
    }

    #[test]
    fn newline_starts_new_group() {
        let mut b = buf("");
        for c in ['a', 'b'] {
            let at = b.len_chars();
            b.edit(at, at, &c.to_string());
        }
        b.edit(b.len_chars(), b.len_chars(), "\n");
        let at = b.len_chars();
        b.edit(at, at, "c");
        b.undo(); // undoes "c" only
        assert_eq!(b.text(), "ab\n");
        b.undo(); // undoes "\n"
        assert_eq!(b.text(), "ab");
    }

    #[test]
    fn backspace_run_coalesces() {
        let mut b = buf("abc");
        for _ in 0..3 {
            b.edit(b.len_chars() - 1, b.len_chars(), "");
        }
        assert_eq!(b.text(), "");
        b.undo();
        assert_eq!(b.text(), "abc"); // whole run comes back at once
    }

    #[test]
    fn replace_edit_roundtrips() {
        let mut b = buf("hello world");
        b.edit(0, 5, "goodbye");
        assert_eq!(b.text(), "goodbye world");
        b.undo();
        assert_eq!(b.text(), "hello world");
    }

    #[test]
    fn redo_cleared_by_new_edit() {
        let mut b = buf("abc");
        b.edit(3, 3, "d");
        b.undo();
        b.edit(3, 3, "e");
        assert!(b.redo().is_none());
        assert_eq!(b.text(), "abce");
    }

    #[test]
    fn word_movement() {
        let b = buf("foo bar_baz  qux");
        assert_eq!(word_next(&b, 0), 3);
        assert_eq!(word_next(&b, 3), 11);
        assert_eq!(word_prev(&b, 16), 13);
        assert_eq!(word_prev(&b, 4), 0);
    }

    #[test]
    fn clamped_edits_never_panic() {
        let mut b = buf("abc");
        b.edit(99, 999, "x"); // clamps to append
        assert_eq!(b.text(), "abcx");
        b.edit(2, 1, "y"); // inverted range: inserts at 2
        assert_eq!(b.text(), "abycx");
    }

    #[test]
    fn crlf_files_roundtrip_byte_identical() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("crlf.py");
        std::fs::write(&path, "def a():\r\n    return 1\r\n").unwrap();
        let mut buffer = Buffer::open(&path).unwrap();
        assert_eq!(buffer.line(0), "def a():");
        buffer.edit(buffer.len_chars(), buffer.len_chars(), "\r\n# tail");
        crate::fs::save_atomic(&path, &buffer.text()).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            "def a():\r\n    return 1\r\n\r\n# tail".as_bytes(),
            "CRLF line endings survive open → edit → save"
        );
    }

    #[test]
    fn utf8_bom_survives_open_edit_save() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("bom.py");
        let original = "\u{FEFF}x = 1\n";
        std::fs::write(&path, original).unwrap();
        let mut buffer = Buffer::open(&path).unwrap();
        let at = buffer.len_chars();
        buffer.edit(at, at, "y = 2\n");
        crate::fs::save_atomic(&path, &buffer.text()).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            "\u{FEFF}x = 1\ny = 2\n".as_bytes(),
            "BOM must never be eaten or duplicated"
        );
    }

    #[test]
    fn invalid_utf8_is_a_clean_error_not_a_panic() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("binary.bin");
        std::fs::write(&path, [0xFF, 0xFE, 0x00, 0x81]).unwrap();
        assert!(Buffer::open(&path).is_err());
    }
}
