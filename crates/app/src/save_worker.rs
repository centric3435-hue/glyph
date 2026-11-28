//! Background saving: the UI thread never touches the disk mid-keystroke.
//!
//! Autosave hands the worker a rope snapshot plus the revision it belongs to.
//! Ropey clones share chunks, so taking the snapshot is free; turning it into
//! bytes and writing it atomically happen off the frame loop. When the write
//! finishes the app compares revisions — a save that raced a newer keystroke
//! must not mark the buffer clean.

use glyph_core::fs;
use ropey::Rope;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct SaveHandle {
    tx: Sender<(u64, PathBuf, Rope)>,
    rx: Receiver<(u64, PathBuf, io::Result<()>)>,
}

impl Default for SaveHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl SaveHandle {
    pub fn new() -> Self {
        let (tx, work_rx) = channel::<(u64, PathBuf, Rope)>();
        let (resp_tx, rx) = channel();

        std::thread::Builder::new()
            .name("glyph-save".into())
            .spawn(move || {
                while let Ok((rev, path, rope)) = work_rx.recv() {
                    // Drain to the latest request: an old snapshot for the
                    // same path is pointless once a newer one is queued.
                    let mut latest = (rev, path, rope);
                    while let Ok((r, p, t)) = work_rx.try_recv() {
                        latest = (r, p, t);
                    }
                    let (rev, path, rope) = latest;
                    let result = fs::save_atomic(&path, &rope.to_string());
                    if resp_tx.send((rev, path, result)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn save thread");

        Self { tx, rx }
    }

    /// Queue a write. `rev` is echoed back so stale results can be ignored.
    pub fn save(&self, path: PathBuf, rope: Rope, rev: u64) {
        let _ = self.tx.send((rev, path, rope));
    }

    /// Finished writes since the last call.
    pub fn poll(&self) -> Vec<(u64, PathBuf, io::Result<()>)> {
        self.rx.try_iter().collect()
    }

    /// Block until the write tagged `rev` reports. Used only for explicit
    /// saves (Ctrl+S, buffer switch, quit) where the write must be durable
    /// before the caller continues. Older results are discarded.
    pub fn wait_for(&self, rev: u64) -> Option<(PathBuf, io::Result<()>)> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            match self.rx.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok((r, path, result)) => {
                    if r == rev {
                        return Some((path, result));
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queued_save_writes_the_file() {
        let dir = std::env::temp_dir().join("glyph-save-worker-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("worker-{}.txt", std::process::id()));

        let worker = SaveHandle::new();
        worker.save(path.clone(), Rope::from_str("hello worker"), 7);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut done = None;
        while std::time::Instant::now() < deadline {
            if let Some(result) = worker.poll().into_iter().next() {
                done = Some(result);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let (rev, saved, result) = done.expect("worker should report a result");
        assert_eq!(rev, 7);
        assert_eq!(saved, path);
        result.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello worker");
        let _ = std::fs::remove_file(&path);
    }
}
