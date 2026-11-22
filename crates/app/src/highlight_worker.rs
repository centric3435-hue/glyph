//! Background syntax highlighting: the UI thread never parses.
//!
//! The app sends (rev, lang, text) snapshots; the worker drains to the
//! latest, highlights it, and sends (rev, spans) back. Results for stale
//! revisions are dropped, so a burst of typing never queues work.

use glyph_core::highlight::{self, Lang, Span};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub struct HighlightHandle {
    tx: Sender<(u64, Option<Lang>, String)>,
    rx: Receiver<(u64, Option<Arc<Vec<Span>>>)>,
    /// The revision of the latest *request*.
    rev: u64,
    /// Spans of the latest *applied* result (may lag `rev` briefly).
    pub spans: Option<Arc<Vec<Span>>>,
}

impl Default for HighlightHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl HighlightHandle {
    pub fn new() -> Self {
        let (tx, work_rx) = channel::<(u64, Option<Lang>, String)>();
        let (resp_tx, rx) = channel();

        std::thread::Builder::new()
            .name("glyph-highlight".into())
            .spawn(move || {
                let mut engine = highlight::HighlightEngine::new();
                while let Ok((rev, lang, text)) = work_rx.recv() {
                    // Drain to the latest request — skip stale work.
                    let mut latest = (rev, lang, text);
                    while let Ok((r, l, t)) = work_rx.try_recv() {
                        latest = (r, l, t);
                    }
                    let (rev, lang, text) = latest;
                    let spans = match lang {
                        Some(lang) => engine.highlight(lang, &text).map(Arc::new),
                        None => None,
                    };
                    if resp_tx.send((rev, spans)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn highlight thread");

        Self {
            tx,
            rx,
            rev: 0,
            spans: None,
        }
    }

    /// Queue a rehighlight. `None` lang means plain text: clears spans now
    /// and queues nothing.
    pub fn request(&mut self, lang: Option<Lang>, text: String) {
        self.rev += 1;
        if let Some(lang) = lang {
            let _ = self.tx.send((self.rev, Some(lang), text));
        }
    }

    /// Invalidate in-flight results after an edit while retaining the current
    /// spans. The editor transforms those spans synchronously; the background
    /// worker will replace them when the latest snapshot is ready.
    pub fn invalidate(&mut self) {
        self.rev += 1;
    }

    /// Apply finished results. Returns true if fresh spans arrived.
    pub fn poll(&mut self) -> bool {
        let mut fresh = false;
        while let Ok((rev, spans)) = self.rx.try_recv() {
            fresh |= self.apply_result(rev, spans);
        }
        fresh
    }

    fn apply_result(&mut self, rev: u64, spans: Option<Arc<Vec<Span>>>) -> bool {
        if rev != self.rev {
            return false;
        }
        self.spans = spans;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyph_core::highlight::Style;

    #[test]
    fn request_keeps_current_spans_visible() {
        let mut worker = HighlightHandle::new();
        let stable = Arc::new(vec![Span {
            start: 0,
            end: 3,
            style: Style::Number,
        }]);
        worker.spans = Some(stable.clone());

        worker.request(Some(Lang::Python), "x = 42\n".repeat(20_000));
        assert_eq!(worker.spans.as_deref(), Some(stable.as_ref()));
    }

    #[test]
    fn stale_result_cannot_replace_spans_after_edit() {
        let mut worker = HighlightHandle::new();
        let stable = Arc::new(vec![Span {
            start: 0,
            end: 3,
            style: Style::Comment,
        }]);
        worker.spans = Some(stable.clone());

        worker.request(Some(Lang::Python), "# old snapshot\n".repeat(10_000));
        worker.invalidate();

        // Wait for the queued snapshot to finish and prove it carries the
        // invalidated revision before checking it cannot be applied.
        let (stale_rev, _) = worker
            .rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("worker should finish the queued snapshot");
        assert_ne!(stale_rev, worker.rev);
        assert!(!worker.apply_result(stale_rev, Some(Arc::new(vec![]))));
        assert_eq!(worker.spans.as_deref(), Some(stable.as_ref()));
    }
}
