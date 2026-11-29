//! Tiny local IPC for one editor window.
//!
//! A second launch (Explorer "Open with glyph", a terminal, a shortcut) hands
//! its path to the already-running window and exits. No services, no files, no
//! background daemon: one loopback socket, bound only while glyph runs.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;
use std::time::Duration;

const PORT: u16 = 47_831;

#[derive(Clone, Debug)]
pub enum IpcMessage {
    Open(Option<PathBuf>),
}

fn address() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], PORT))
}

/// Tell an existing glyph window to focus/open a path. Returns false when no
/// instance is listening, in which case the caller becomes the first instance.
pub fn send_to_existing(path: Option<&Path>) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&address(), Duration::from_millis(140)) else {
        return false;
    };
    let Ok(payload) = serde_json::to_vec(&path.map(Path::to_path_buf)) else {
        return false;
    };
    if stream.write_all(&payload).is_err() || stream.write_all(b"\n").is_err() {
        return false;
    }
    let _ = stream.flush();
    true
}

/// Bind the single-instance endpoint. `None` means the port is already held by
/// something unrelated; glyph still runs, just without forwarding.
pub fn start_server() -> Option<Receiver<IpcMessage>> {
    let listener = TcpListener::bind(address()).ok()?;
    let (tx, rx) = channel();
    thread::Builder::new()
        .name("glyph-ipc".into())
        .spawn(move || serve(listener, tx))
        .ok()?;
    Some(rx)
}

fn serve(listener: TcpListener, tx: Sender<IpcMessage>) {
    for connection in listener.incoming() {
        let Ok(stream) = connection else {
            continue;
        };
        let tx = tx.clone();
        thread::spawn(move || {
            let mut line = String::new();
            let mut reader = BufReader::new(stream);
            if reader.read_line(&mut line).is_err() {
                return;
            }
            if let Ok(path) = serde_json::from_str::<Option<PathBuf>>(line.trim_end()) {
                let _ = tx.send(IpcMessage::Open(path));
            }
        });
    }
}

#[cfg(test)]
pub(crate) fn start_server_on(port: u16) -> Option<(u16, Receiver<IpcMessage>)> {
    let listener = TcpListener::bind(("127.0.0.1", port)).ok()?;
    let port = listener.local_addr().ok()?.port();
    let (tx, rx) = channel();
    thread::spawn(move || serve(listener, tx));
    Some((port, rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_instance_forwards_a_path() {
        let (port, rx) = start_server_on(0).expect("bind test server");
        let payload = serde_json::to_vec(&Some(PathBuf::from(r"C:\work\main.py"))).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(&payload).unwrap();
        stream.write_all(b"\n").unwrap();

        match rx.recv_timeout(Duration::from_secs(2)).expect("message") {
            IpcMessage::Open(Some(path)) => {
                assert_eq!(path, PathBuf::from(r"C:\work\main.py"));
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
}
