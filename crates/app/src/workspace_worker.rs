//! Background workspace indexing. New scans supersede older requests.

use glyph_core::workspace::WorkspaceIndex;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct WorkspaceWorker {
    tx: Sender<(u64, PathBuf)>,
    rx: Receiver<(u64, Result<WorkspaceIndex, String>)>,
    generation: u64,
    /// True while a scan is queued or running.
    pub scanning: bool,
}

impl WorkspaceWorker {
    pub fn new() -> Self {
        let (tx, requests) = channel::<(u64, PathBuf)>();
        let (results, rx) = channel();
        std::thread::Builder::new()
            .name("glyph-workspace-index".into())
            .spawn(move || {
                while let Ok((mut generation, mut root)) = requests.recv() {
                    while let Ok((next_generation, next_root)) = requests.try_recv() {
                        generation = next_generation;
                        root = next_root;
                    }
                    let result = WorkspaceIndex::scan(&root).map_err(|e| e.to_string());
                    if results.send((generation, result)).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn workspace index thread");

        Self {
            tx,
            rx,
            generation: 0,
            scanning: false,
        }
    }

    pub fn scan(&mut self, root: PathBuf) {
        self.generation = self.generation.wrapping_add(1);
        self.scanning = true;
        let _ = self.tx.send((self.generation, root));
    }

    pub fn poll(&mut self) -> Option<Result<WorkspaceIndex, String>> {
        let mut latest = None;
        while let Ok((generation, result)) = self.rx.try_recv() {
            if generation == self.generation {
                latest = Some(result);
            }
        }
        if latest.is_some() {
            self.scanning = false;
        }
        latest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn scans_are_asynchronous_and_return_index() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("main.rs"), "fn main() {}").unwrap();
        let mut worker = WorkspaceWorker::new();
        worker.scan(temp.path().to_path_buf());

        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(result) = worker.poll() {
                let index = result.unwrap();
                assert_eq!(index.files().len(), 1);
                assert_eq!(index.files()[0].display, "main.rs");
                break;
            }
            assert!(Instant::now() < deadline, "workspace scan timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
