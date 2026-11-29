//! Background scan of every drive for the Ctrl+O global finder.
//!
//! The UI never walks the disk: this thread loads the cached list instantly,
//! then rescans in the background when the cache is stale. First runs stream
//! results in batches so search works while the drives are still being read.

use glyph_core::global_index::{
    drives, parse_cache, scan_roots_with_dirs, GlobalFile, GlobalIndex, CACHE_HEADER,
    CACHE_VERSION, DIR_PREFIX, MAX_DIRS, MAX_FILES,
};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, SystemTime};

pub enum IndexEvent {
    /// A complete index: cache load, or a finished refresh.
    Replaced(GlobalIndex),
    /// First-run stream, delivered while scanning.
    Batch(Vec<GlobalFile>),
    /// First-run directory stream, delivered while scanning.
    Dirs(Vec<PathBuf>),
    Progress {
        files: usize,
    },
    Done {
        files: usize,
    },
}

enum Command {
    Start { cache: PathBuf, max_age: Duration },
    Rescan { cache: PathBuf },
}

pub struct IndexWorker {
    tx: Sender<Command>,
    rx: Receiver<IndexEvent>,
    pub busy: bool,
    pub progress: usize,
}

impl Default for IndexWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl IndexWorker {
    pub fn new() -> Self {
        let (tx, cmd_rx) = channel::<Command>();
        let (event_tx, rx) = channel();

        std::thread::Builder::new()
            .name("glyph-index".into())
            .spawn(move || {
                while let Ok(command) = cmd_rx.recv() {
                    match command {
                        Command::Start { cache, max_age } => {
                            run(&event_tx, &cache, max_age, false);
                        }
                        Command::Rescan { cache } => {
                            run(&event_tx, &cache, Duration::ZERO, true);
                        }
                    }
                }
            })
            .expect("spawn file index thread");

        Self {
            tx,
            rx,
            busy: false,
            progress: 0,
        }
    }

    /// Load the cache, then refresh it if older than `max_age`.
    #[allow(dead_code)]
    pub fn start(&mut self, cache: PathBuf, max_age: Duration) {
        self.busy = true;
        self.progress = 0;
        let _ = self.tx.send(Command::Start { cache, max_age });
    }

    /// Force a full rescan, keeping the current results visible.
    pub fn rescan(&mut self, cache: PathBuf) {
        self.busy = true;
        self.progress = 0;
        let _ = self.tx.send(Command::Rescan { cache });
    }

    pub fn poll(&mut self) -> Option<IndexEvent> {
        let event = self.rx.try_recv().ok()?;
        match &event {
            IndexEvent::Progress { files } => self.progress = *files,
            IndexEvent::Done { files } => {
                self.progress = *files;
                self.busy = false;
            }
            _ => {}
        }
        Some(event)
    }
}

fn cache_is_fresh(cache: &Path, max_age: Duration) -> bool {
    if max_age.is_zero() {
        return false;
    }
    let Ok(metadata) = std::fs::metadata(cache) else {
        return false;
    };
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age < max_age)
}

fn run(tx: &Sender<IndexEvent>, cache: &Path, max_age: Duration, force: bool) {
    // Cached entries first: searchable from the very first frame. Old caches
    // (before directory indexing and broad types) load their files but always
    // trigger the rescan below.
    let mut loaded_cache = false;
    if let Ok(bytes) = std::fs::read(cache) {
        let cached = parse_cache(&bytes);
        if !cached.files.is_empty() || !cached.dirs.is_empty() {
            let mut index = GlobalIndex::from_paths(cached.files);
            index.extend_dirs(cached.dirs);
            let count = index.files().len();
            if tx.send(IndexEvent::Replaced(index)).is_err() {
                return;
            }
            loaded_cache = true;
            if cached.version >= CACHE_VERSION && !force && cache_is_fresh(cache, max_age) {
                let _ = tx.send(IndexEvent::Done { files: count });
                return;
            }
        }
    }

    let writer = std::cell::RefCell::new(cache_writer(cache));
    if let Some(writer) = writer.borrow_mut().as_mut() {
        let _ = writeln!(writer, "{CACHE_HEADER}");
    }
    let mut all: Vec<GlobalFile> = Vec::new();
    let mut all_dirs: Vec<PathBuf> = Vec::new();
    let mut batch: Vec<GlobalFile> = Vec::new();
    let mut dir_batch: Vec<PathBuf> = Vec::new();
    let mut total = 0usize;

    let (count, _dirs) = scan_roots_with_dirs(
        &drives(),
        MAX_FILES,
        MAX_DIRS,
        |path| {
            if let Some(writer) = writer.borrow_mut().as_mut() {
                let _ = writeln!(writer, "{}", path.display());
            }
            let file = GlobalFile::new(path);
            if loaded_cache {
                // Refreshing under an existing index: swap at the end so the
                // current results are never cleared mid-scan.
                all.push(file);
            } else {
                batch.push(file);
                if batch.len() >= 2_000 {
                    let _ = tx.send(IndexEvent::Batch(std::mem::take(&mut batch)));
                }
            }
            total += 1;
            if total % 500 == 0 {
                let _ = tx.send(IndexEvent::Progress { files: total });
            }
        },
        |path| {
            if let Some(writer) = writer.borrow_mut().as_mut() {
                let _ = writeln!(writer, "{DIR_PREFIX}{}", path.display());
            }
            if loaded_cache {
                all_dirs.push(path);
            } else {
                dir_batch.push(path);
                if dir_batch.len() >= 2_000 {
                    let _ = tx.send(IndexEvent::Dirs(std::mem::take(&mut dir_batch)));
                }
            }
        },
    );

    if let Some(writer) = writer.borrow_mut().as_mut() {
        let _ = writer.flush();
    }
    // Flush whatever is left to the UI before announcing completion.
    if !batch.is_empty() {
        let _ = tx.send(IndexEvent::Batch(std::mem::take(&mut batch)));
    }
    if !dir_batch.is_empty() {
        let _ = tx.send(IndexEvent::Dirs(std::mem::take(&mut dir_batch)));
    }
    finish_cache(cache);

    if loaded_cache {
        let mut index = GlobalIndex::default();
        index.extend(all);
        index.extend_dirs(all_dirs);
        let _ = tx.send(IndexEvent::Replaced(index));
    }
    let _ = tx.send(IndexEvent::Progress { files: count });
    let _ = tx.send(IndexEvent::Done { files: count });
}

fn cache_writer(cache: &Path) -> Option<BufWriter<File>> {
    if let Some(parent) = cache.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let temp = cache.with_extension("tmp");
    File::create(&temp).ok().map(BufWriter::new)
}

fn finish_cache(cache: &Path) {
    let temp = cache.with_extension("tmp");
    let _ = std::fs::rename(&temp, cache);
}

#[cfg(test)]
mod tests {
    use super::*;
    use glyph_core::global_index::cache_bytes;

    #[test]
    fn a_fresh_cache_loads_without_scanning() {
        let temp = tempfile::tempdir().unwrap();
        let cache = temp.path().join("files.txt");
        let seed = GlobalIndex::from_paths([
            PathBuf::from(r"C:\work\app\main.py"),
            PathBuf::from(r"C:\work\notes.md"),
        ]);
        std::fs::write(&cache, cache_bytes(seed.files(), &[])).unwrap();

        let mut worker = IndexWorker::new();
        worker.start(cache, Duration::from_secs(3600));

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut loaded = None;
        let mut done = false;
        while std::time::Instant::now() < deadline && !done {
            while let Some(event) = worker.poll() {
                match event {
                    IndexEvent::Replaced(index) => loaded = Some(index),
                    IndexEvent::Done { .. } => done = true,
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done, "worker should finish loading a fresh cache");
        assert_eq!(loaded.expect("cache should be delivered").len(), 2);
        assert!(!worker.busy);
    }
}
