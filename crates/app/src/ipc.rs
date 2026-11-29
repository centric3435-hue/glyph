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
const MAGIC: &str = "GLYPH1";

#[derive(Clone, Debug)]
pub enum IpcMessage {
    Open(Option<PathBuf>),
}

fn address() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], PORT))
}

/// Tell an existing glyph window to focus/open a path. Returns false when no
/// glyph instance is listening, in which case the caller becomes the first
/// instance. The server greets first, so another local program squatting on the
/// port is not mistaken for glyph.
pub fn send_to_existing(path: Option<&Path>) -> bool {
    let Some(pid) = forward_on(address(), path) else {
        return false;
    };
    focus_process_window(pid);
    true
}

/// Forward one command to a glyph server. The greeting carries the server's
/// PID so a second launch can restore and raise a minimized window even when
/// egui is not running frames.
fn forward_on(address: SocketAddr, path: Option<&Path>) -> Option<u32> {
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(180)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_nodelay(true);
    let reader_stream = stream.try_clone().ok()?;
    let mut reader = BufReader::new(reader_stream);
    let mut greeting = String::new();
    reader.read_line(&mut greeting).ok()?;
    let pid: u32 = greeting
        .trim_end()
        .strip_prefix(MAGIC)?
        .trim()
        .parse()
        .ok()?;
    let payload = serde_json::to_vec(&path.map(Path::to_path_buf)).ok()?;
    stream.write_all(&payload).ok()?;
    stream.write_all(b"\n").ok()?;
    let _ = stream.flush();
    Some(pid)
}

#[cfg(target_os = "windows")]
fn focus_process_window(pid: u32) {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, EnumWindows, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_RESTORE,
    };

    struct Target {
        pid: u32,
        window: HWND,
    }

    unsafe extern "system" fn find_window(hwnd: HWND, lparam: LPARAM) -> i32 {
        let target = &mut *(lparam as *mut Target);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != target.pid || IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut title = vec![0u16; len as usize + 1];
        let read = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        if read <= 0 || String::from_utf16_lossy(&title[..read as usize]) != "glyph" {
            return 1;
        }
        target.window = hwnd;
        0
    }

    let mut target = Target {
        pid,
        window: std::ptr::null_mut::<c_void>() as HWND,
    };
    unsafe {
        let _ = AllowSetForegroundWindow(pid);
        EnumWindows(Some(find_window), &mut target as *mut Target as LPARAM);
        if !target.window.is_null() {
            ShowWindow(target.window, SW_RESTORE);
            SetForegroundWindow(target.window);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn focus_process_window(_pid: u32) {}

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
            let mut stream = stream;
            let greeting = format!("{MAGIC} {}\n", std::process::id());
            if stream.write_all(greeting.as_bytes()).is_err() || stream.flush().is_err() {
                return;
            }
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
        let path = PathBuf::from(r"C:\work\main.py");
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        assert_eq!(
            forward_on(address, Some(&path)),
            Some(std::process::id()),
            "the greeting identifies the owning glyph process"
        );

        match rx.recv_timeout(Duration::from_secs(2)).expect("message") {
            IpcMessage::Open(Some(received)) => {
                assert_eq!(received, path);
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[test]
    fn handshake_rejects_a_non_glyph_server() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
            }
        });

        assert_eq!(
            forward_on(address, None),
            None,
            "an unrelated loopback service must not receive the path"
        );
    }
}
