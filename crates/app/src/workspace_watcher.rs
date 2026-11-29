//! Debounced filesystem watcher for the open workspace.
//!
//! A finder should not need a manual reload when a file is created by a tool,
//! a terminal command, or Explorer. The watcher only reports that *something*
//! changed; the existing background index does the actual reading, so bursts
//! of events (git, formatters, builds) collapse into one rescan.

use eframe::egui;
use glyph_core::workspace::is_noisy_dir_name;
use notify::{Event, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_millis(450);

pub struct WorkspaceWatcher {
    watcher: Option<notify::RecommendedWatcher>,
    tx: Sender<()>,
    rx: Receiver<()>,
    root: Option<PathBuf>,
    last_event: Option<Instant>,
    wake: egui::Context,
}

impl WorkspaceWatcher {
    pub fn new(wake: egui::Context) -> Self {
        let (tx, rx) = channel();
        Self {
            watcher: None,
            tx,
            rx,
            root: None,
            last_event: None,
            wake,
        }
    }

    /// Point the watcher at a new workspace. Re-watching the same root is a
    /// no-op, so this is cheap to call on every workspace apply.
    pub fn watch(&mut self, root: &Path) {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        if self.root.as_ref() == Some(&root) && self.watcher.is_some() {
            return;
        }
        self.root = Some(root.clone());
        self.last_event = None;
        self.watcher = None;

        let tx = self.tx.clone();
        let watch_root = root.clone();
        let wake = self.wake.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let Ok(event) = event else {
                return;
            };
            // Autosave and formatters rewrite file contents constantly; the
            // file *list* only changes on create/remove/rename.
            let changes_names = matches!(
                event.kind,
                notify::EventKind::Create(_) | notify::EventKind::Remove(_)
            ) || matches!(
                event.kind,
                notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            );
            if !changes_names {
                return;
            }
            if event.paths.iter().any(|path| is_noise(&watch_root, path)) {
                return;
            }
            let _ = tx.send(());
            // Wake for the event itself and again when the debounce expires;
            // an idle window otherwise paints no frame to poll the channel.
            wake.request_repaint();
            wake.request_repaint_after(DEBOUNCE + Duration::from_millis(60));
        });
        let Ok(mut watcher) = watcher else {
            return;
        };
        if watcher.watch(&root, RecursiveMode::Recursive).is_ok() {
            self.watcher = Some(watcher);
        }
    }

    pub fn poll(&mut self) {
        loop {
            match self.rx.try_recv() {
                Ok(()) => self.last_event = Some(Instant::now()),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
    }

    /// True once a burst of filesystem events has gone quiet.
    pub fn take_due(&mut self) -> bool {
        let Some(last) = self.last_event else {
            return false;
        };
        if last.elapsed() >= DEBOUNCE {
            self.last_event = None;
            true
        } else {
            false
        }
    }
}

fn is_noise(root: &Path, path: &Path) -> bool {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative.components().any(|component| {
        component
            .as_os_str()
            .to_str()
            .is_some_and(is_noisy_dir_name)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_changes_become_one_debounced_rescan() {
        let temp = tempfile::tempdir().unwrap();
        let mut watcher = WorkspaceWatcher::new(egui::Context::default());
        watcher.watch(temp.path());
        assert!(watcher.watcher.is_some(), "watcher created");

        std::fs::write(temp.path().join("fresh.py"), "x = 1\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            watcher.poll();
            if watcher.last_event.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(watcher.last_event.is_some(), "change was observed");
        std::thread::sleep(DEBOUNCE + Duration::from_millis(50));
        watcher.poll();
        assert!(watcher.take_due(), "burst settled into one rescan");
        assert!(!watcher.take_due(), "the signal is one-shot");
    }
}
