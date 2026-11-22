//! Background syntax highlighting: the UI thread never parses.
//!
//! The app sends (rev, lang, text) snapshots; the worker drains to the
//! latest, highlights it, and sends (rev, spans) back. Results for stale
//! revisions are dropped, so a burst of typing never queues work.

use hush_core::highlight::{self, Lang, Span};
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
            .name("hush-highlight".into())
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
        self.spans = None;
        if let Some(lang) = lang {
            let _ = self.tx.send((self.rev, Some(lang), text));
        }
    }

    /// Apply finished results. Returns true if fresh spans arrived.
    pub fn poll(&mut self) -> bool {
        let mut fresh = false;
        while let Ok((rev, spans)) = self.rx.try_recv() {
            if rev == self.rev {
                self.spans = spans;
                fresh = true;
            }
        }
        fresh
    }
}
