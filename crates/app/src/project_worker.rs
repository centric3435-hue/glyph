//! Background project discovery: the workspace picker stays instant because
//! the scan never runs on the UI thread.

use glyph_core::projects::scan_projects;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

pub struct ProjectWorker {
    tx: Sender<Vec<PathBuf>>,
    rx: Receiver<Vec<PathBuf>>,
    /// True while a scan is queued or running.
    pub scanning: bool,
}

impl Default for ProjectWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectWorker {
    pub fn new() -> Self {
        let (tx, work_rx) = channel::<Vec<PathBuf>>();
        let (resp_tx, rx) = channel();

        std::thread::Builder::new()
            .name("glyph-projects".into())
            .spawn(move || {
                while let Ok(roots) = work_rx.recv() {
                    // Only the newest roots matter.
                    let mut latest = roots;
                    while let Ok(newer) = work_rx.try_recv() {
                        latest = newer;
                    }
                    let projects = scan_projects(&latest, 6, 25_000);
                    if resp_tx.send(projects).is_err() {
                        break;
                    }
                }
            })
            .expect("spawn project scan thread");

        Self {
            tx,
            rx,
            scanning: false,
        }
    }

    pub fn scan(&mut self, roots: Vec<PathBuf>) {
        if roots.is_empty() {
            return;
        }
        self.scanning = true;
        let _ = self.tx.send(roots);
    }

    /// Finished scans since the last call.
    pub fn poll(&mut self) -> Option<Vec<PathBuf>> {
        match self.rx.try_recv() {
            Ok(projects) => {
                self.scanning = false;
                Some(projects)
            }
            Err(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_reports_projects() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("app");
        std::fs::create_dir_all(project.join(".git")).unwrap();

        let mut worker = ProjectWorker::new();
        worker.scan(vec![temp.path().to_path_buf()]);
        assert!(worker.scanning);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut result = None;
        while std::time::Instant::now() < deadline {
            if let Some(projects) = worker.poll() {
                result = Some(projects);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let projects = result.expect("scan should finish");
        assert!(!worker.scanning);
        assert!(projects.contains(&project), "found {projects:?}");
    }
}
