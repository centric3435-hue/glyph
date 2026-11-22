//! Cursor and selection model. Positions are char offsets into a `Buffer`.

use crate::buffer::Buffer;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Cursor {
    /// Where the selection started (== head when there's no selection).
    pub anchor: usize,
    /// Where the caret is.
    pub head: usize,
}

impl Cursor {
    pub fn collapsed(at: usize) -> Self {
        Self {
            anchor: at,
            head: at,
        }
    }

    pub fn is_selection(&self) -> bool {
        self.anchor != self.head
    }

    /// (min, max) char offsets of the selection.
    pub fn range(&self) -> (usize, usize) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub fn selected_text(&self, b: &Buffer) -> String {
        let (a, c) = self.range();
        b.slice(a, c)
    }

    /// The caret with any selection collapsed at `at`.
    pub fn collapse_at(at: usize) -> Self {
        Self::collapsed(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_orders_anchors() {
        let c = Cursor { anchor: 9, head: 2 };
        assert_eq!(c.range(), (2, 9));
        assert!(c.is_selection());

        let c = Cursor::collapsed(4);
        assert_eq!(c.range(), (4, 4));
        assert!(!c.is_selection());
    }

    #[test]
    fn selected_text() {
        let b = Buffer::from_text("hello world");
        let c = Cursor { anchor: 0, head: 5 };
        assert_eq!(c.selected_text(&b), "hello");
    }
}
